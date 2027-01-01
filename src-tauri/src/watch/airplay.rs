mod protocol;
#[cfg(test)]
mod tests;

use super::{Command, Watch, controls};
use crate::{
    i18n::{tf, tr},
    player::{PlayState, PlaybackStatus},
    stream::lan::LocalRelay,
};
use anyhow::{Context, Result, ensure};
use eframe::egui;
use std::{
    net::{IpAddr, SocketAddrV4},
    sync::mpsc,
    time::Duration,
};
use tokio::sync::mpsc as async_channel;
use tokio_util::sync::CancellationToken;

enum Control {
    Pause(bool),
    Seek(i64),
}
enum Notice {
    Reading,
    Status(PlaybackStatus),
    Ended,
    Failed(String),
}

#[derive(Default)]
pub(super) struct AirPlay {
    address: String,
    session: Option<Session>,
}

fn receiver_fragment(text: &str) -> bool {
    let address = match text.split_once(':') {
        Some((address, port)) if crate::field_input::digits(port) && port.len() <= 5
            && (port.is_empty() || port.parse::<u16>().is_ok()) => address,
        Some(_) => return false,
        None => text,
    };
    address.split('.').enumerate().all(|(i, octet)| {
        i < 4 && octet.len() <= 3 && crate::field_input::digits(octet)
            && (octet.is_empty() || octet.parse::<u8>().is_ok())
    })
}

struct Session {
    receiver: SocketAddrV4,
    cancel: CancellationToken,
    commands: async_channel::UnboundedSender<Control>,
    updates: mpsc::Receiver<Notice>,
    status: Option<PlaybackStatus>,
    reading: bool,
    was_playing: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

// An older session must finish its /stop before a replacement sends /play.
static SESSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn finish_remote_playback() {
    // At application exit the window has already released its cancellation token.
    // Let an active sender finish /stop before the Tokio runtime is shut down.
    let _ = tokio::time::timeout(Duration::from_secs(4), SESSION.lock()).await;
}

async fn transmit(
    source: String,
    receiver: SocketAddrV4,
    start: f64,
    cancel: CancellationToken,
    mut commands: async_channel::UnboundedReceiver<Control>,
    report: impl Fn(Notice),
) -> Result<()> {
    let _slot = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        slot = SESSION.lock() => slot,
    };
    let remote = protocol::Remote::new(receiver)?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        result = remote.probe() => result?,
    }
    let relay = LocalRelay::start(source, IpAddr::V4(*receiver.ip())).await?;
    if cancel.is_cancelled() {
        return Ok(());
    }
    // Keep serving while /play is being processed. Receivers may open the URL
    // before responding to the request that delivered it.
    let url = relay.url().to_owned();
    let play = remote.play(&url, start);
    tokio::pin!(play);
    let accepted = tokio::select! {
        biased;
        result = &mut play => Some(result),
        _ = cancel.cancelled() => None,
    };
    match accepted {
        Some(result) => result?,
        None => {
            // Revoke the URL immediately. Stop only our accepted session, and
            // let its reply arrive before a replacement can contact the receiver.
            drop(relay);
            if play.await.is_ok() {
                remote.stop().await;
            }
            return Ok(());
        }
    }
    let monitor = async {
        let started = tokio::time::timeout(Duration::from_secs(30), relay.read_started())
            .await.context("El receptor AirPlay no ha leído el archivo. Comprueba el formato y la conexión de red.")?;
        ensure!(started, "La conexión de envío se ha cerrado.");
        report(Notice::Reading);
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut paused = false;
        let mut latest: Option<PlaybackStatus> = None;
        let mut missing = 0;
        loop {
            tokio::select! {
                action = commands.recv() => match action {
                    Some(Control::Pause(value)) => {
                        remote.post(if value { "/rate?value=0" } else { "/rate?value=1" }).await?;
                        paused = value;
                    }
                    Some(Control::Seek(ms)) => {
                        remote.post(&format!("/scrub?position={:.3}", ms.max(0) as f64 / 1000.)).await?;
                    }
                    None => break,
                },
                _ = tick.tick() => match remote.status(paused).await? {
                    Some(status) => {
                        missing = 0;
                        if status.time_ms == status.length_ms && status.state == PlayState::Paused {
                            report(Notice::Status(status));
                            report(Notice::Ended);
                            break;
                        }
                        paused = status.state == PlayState::Paused;
                        report(Notice::Status(status));
                        latest = Some(status);
                    }
                    None => {
                        missing += 1;
                        if latest.is_some_and(|s| s.length_ms - s.time_ms <= 2_500) && missing >= 2 {
                            report(Notice::Ended);
                            break;
                        }
                        ensure!(missing < 16, "El receptor AirPlay ha dejado de indicar su posición.");
                    }
                }
            }
        }
        Ok(())
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = monitor => result,
    };
    drop(relay);
    remote.stop().await;
    result
}

impl Watch {
    pub(super) fn airplay_menu(&mut self, ui: &mut egui::Ui) -> bool {
        let mut start = None;
        ui.menu_button(tr("AirPlay por IP…"), |ui| {
            let caption = ui.label(tr("Dirección del receptor AirPlay"));
            let id = ui.make_persistent_id("airplay-receiver");
            let edit = crate::field_input::structured(ui, id, &mut self.airplay.address, 21, receiver_fragment, |ui, edit| {
                ui.add(edit.hint_text("192.168.1.20").desired_width(200.)).labelled_by(caption.id)
            });
            ui.ctx().accesskit_node_builder(edit.id, |node| {
                node.set_label(tr("Dirección del receptor AirPlay"))
            });
            let address = protocol::receiver(&self.airplay.address);
            if !self.airplay.address.trim().is_empty() && address.is_none() {
                ui.label(tr("Introduce la dirección IPv4 local del televisor."));
            }
            let enabled = address.is_some() && self.resume_at.is_none() && self.failure.is_none();
            if ui
                .add_enabled(enabled, egui::Button::new(tr("Enviar por AirPlay")))
                .clicked()
            {
                start = address;
                ui.close();
            }
        });
        if let Some(address) = start {
            self.start_airplay(address);
            return true;
        }
        false
    }

    fn start_airplay(&mut self, receiver: SocketAddrV4) {
        self.preparation.clear();
        self.scrub.cancel(&self.ctx);
        let length = self.length();
        let fraction = if length > 0 {
            self.at() as f64 / length as f64
        } else {
            0.
        };
        let was_playing = matches!(
            self.state(),
            Some(PlayState::Playing | PlayState::Buffering)
        );
        self.airplay.session.take();
        let _ = self.decoder.commands.send(Command::Pause(true));
        let cancel = CancellationToken::new();
        let (commands, inbox) = async_channel::unbounded_channel();
        let (output, updates) = mpsc::channel();
        self.airplay.session = Some(Session {
            receiver,
            cancel: cancel.clone(),
            commands,
            updates,
            status: None,
            reading: false,
            was_playing,
        });
        self.pending_seek = None;
        self.local_timeline.restore(false);
        self.message = None;
        let desktop = self.desktop.clone();
        let file = self.file.clone();
        let ui = self.ctx.clone();
        self.desktop.runtime.spawn(async move {
            let report = |event| {
                let _ = output.send(event);
                ui.request_repaint();
            };
            let result = async {
                ensure!(
                    desktop.engine.handle(file.id)?.info_hash().as_string() == file.hash,
                    "Esta transferencia ha cambiado."
                );
                let source = desktop.engine.media_url(file.id, file.index).await?;
                ensure!(
                    desktop.engine.handle(file.id)?.info_hash().as_string() == file.hash,
                    "Esta transferencia ha cambiado."
                );
                transmit(source, receiver, fraction, cancel, inbox, &report).await
            }
            .await;
            if let Err(error) = result {
                report(Notice::Failed(error.to_string()));
            }
        });
    }

    pub(super) fn airplay_running(&self) -> bool {
        self.airplay.session.is_some()
    }

    pub(super) fn close_airplay(&mut self, ended: bool) {
        if let Some(session) = self.airplay.session.take()
            && let Some(status) = session.status
        {
            self.decoder.finish_at(status, ended);
        }
    }

    pub(super) fn airplay_return_button(&mut self, ui: &mut egui::Ui) {
        let ready = self.airplay.session.as_ref().is_some_and(|s| s.reading);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if ready {
                tr("Volver a este equipo")
            } else {
                tr("Cancelar envío")
            };
            if ui.button(label).clicked() {
                self.stop_airplay();
            }
        });
    }

    pub(super) fn stop_airplay(&mut self) {
        if let Some(session) = self.airplay.session.take() {
            self.scrub.cancel(&self.ctx);
            session.cancel.cancel();
            if let Some(status) = session.status {
                let _ = self.decoder.commands.send(Command::Seek { at: status.time_ms, stalled_origin: None });
            }
            let paused = session
                .status
                .map_or(!session.was_playing, |s| s.state == PlayState::Paused);
            self.set_paused(paused);
            self.pending_seek = None;
        }
    }

    pub(super) fn poll_airplay(&mut self) {
        let Some(session) = self.airplay.session.as_mut() else {
            return;
        };
        while let Ok(event) = session.updates.try_recv() {
            match event {
                Notice::Reading => session.reading = true,
                Notice::Status(value) => {
                    if self.pending_seek.is_some_and(|(at, since)| {
                        (value.time_ms - at).abs() < 1_000
                            || since.elapsed() > Duration::from_secs(3)
                    }) {
                        self.pending_seek = None;
                    }
                    session.status = Some(value);
                }
                Notice::Ended => {
                    self.scrub.cancel(&self.ctx);
                    self.close_airplay(true);
                    if self.options.autoplay
                        && let Some(next) = self.queue.next()
                    {
                        self.switch_to(next, &self.ctx.clone());
                    } else {
                        self.message = Some(tr("Reproducción finalizada").to_owned());
                    }
                    break;
                }
                Notice::Failed(message) => {
                    self.stop_airplay();
                    self.message = Some(crate::i18n::message(&message));
                    break;
                }
            }
        }
    }

    pub(super) fn playback_status(&self) -> Option<&PlaybackStatus> {
        match &self.airplay.session {
            Some(remote) => remote.status.as_ref(),
            None => self.status.as_ref(),
        }
    }

    pub(super) fn route_airplay(&self, command: &Command) -> bool {
        let Some(session) = &self.airplay.session else {
            return false;
        };
        let cmd = match command {
            Command::Seek { at, .. } => Control::Seek(*at),
            Command::Pause(pause) => Control::Pause(*pause),
            _ => return false,
        };
        let _ = session.commands.send(cmd);
        true
    }

    pub(super) fn airplay_picture(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(s) = &self.airplay.session else {
            return false;
        };
        let text = if s.reading {
            tf("Enviando el archivo a {0}", &[&s.receiver.ip()])
        } else {
            tf("Conectando con {0}…", &[&s.receiver.ip()])
        };
        ui.allocate_ui_with_layout(
            ui.available_size(),
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.label(egui::RichText::new(text).color(controls::TEXT).size(18.));
            },
        );
        true
    }
}
