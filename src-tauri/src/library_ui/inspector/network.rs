use super::*;
use crate::{
    swarm::{Announce, Peer},
    trackers::safe_endpoint,
};
use std::{cmp::Ordering, collections::HashMap, net::SocketAddr, time::Instant};

mod activity;
mod coverage;
mod follow;
mod playback;
mod table;
mod tracker_view;
#[cfg(test)]
mod tests;
use table::{Column, GridRow, RowAction, Sheet, TableView};
use activity::{ActivityFilter, Traffic};
use follow::FollowedPeer;

fn empty_filter_row(ui: &mut Ui, message: &str, action: Option<&str>) -> bool {
    let Some(label) = action else {
        ui.weak(message);
        return false;
    };
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(message).text_style(egui::TextStyle::Button).weak());
            ui.button(label).clicked()
        }).inner
    }).inner
}

#[derive(Default)]
pub(in crate::library_ui) struct NetworkDetail {
    hash: String,
    source: std::sync::Weak<librqbit::ManagedTorrent>,
    loaded: Option<Tab>,
    measured: Option<Instant>,
    peers: Vec<Connection>,
    peer_roles: [usize; 3],
    role_filter: Option<PeerRole>,
    useful_only: bool,
    traffic: ActivityFilter,
    trackers: Vec<Endpoint>,
    tracker_errors: usize,
    errors_only: bool,
    peer_sheet: Sheet,
    followed: Option<FollowedPeer>,
    opening_follow: bool,
    playback: playback::PlaybackPeers,
    tracker_sheet: Sheet,
}

#[derive(Clone)]
struct Connection {
    connection_id: Option<u64>,
    address: String,
    socket: Option<SocketAddr>,
    client: String,
    client_folded: String,
    role: PeerRole,
    received: u64,
    sent: u64,
    rates: Option<(u64, u64)>,
    activity: Option<(bool, bool)>,
    available_pieces: Option<u32>,
    total_pieces: u32,
    // Announced pieces this connection can supply, and the total still wanted.
    useful: Option<(u32, u32)>,
    announces_read_piece: Option<bool>,
}

struct Endpoint {
    key: egui::Id,
    origin: String,
    host: String,
    occurrence: Option<usize>,
    protocol: String,
    status: String,
    failed: bool,
    manual_retry: Option<std::time::Instant>,
    retrying: bool,
    retry_in: Option<u64>,
    age: Option<u64>,
    seeds: Option<u64>,
    leeches: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerRole {
    Seeder,
    Leecher,
    Unknown,
}

impl PeerRole {
    fn label(self) -> &'static str {
        tr(match self {
            Self::Seeder => "Seeder",
            Self::Leecher => "Leecher",
            Self::Unknown => "Sin identificar",
        })
    }
}

fn age(seconds: u64) -> String {
    match seconds {
        0..10 => tr("Ahora").into(),
        10..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h", seconds / 3600),
    }
}

impl Connection {
    fn new(peer: &Peer, previous: Option<(u64, u64)>, elapsed: Option<Duration>) -> Self {
        let measured = previous.zip(elapsed).and_then(|((received, sent), dt)| {
            // Detail normally refreshes once a second. Re-establish the baseline after sleep.
            if !(Duration::from_millis(250)..=Duration::from_secs(5)).contains(&dt) {
                return None;
            }
            // A counter reset can indicate a reconnection at the same address.
            let down = peer.downloaded_bytes.checked_sub(received)?;
            let up = peer.uploaded_bytes.checked_sub(sent)?;
            let per_second = |delta: u64| (delta as f64 / dt.as_secs_f64()).round() as u64;
            Some(((per_second(down), per_second(up)), (down > 0, up > 0)))
        });
        let (rates, activity) = measured.unzip();
        Self {
            connection_id: peer.connection_id,
            address: peer.address.clone(),
            socket: peer.address.parse().ok(),
            client: peer.client.clone().unwrap_or_default(),
            client_folded: peer.client.as_deref().unwrap_or_default().to_lowercase(),
            role: match peer.role {
                "seed" => PeerRole::Seeder,
                "leech" => PeerRole::Leecher,
                _ => PeerRole::Unknown,
            },
            received: peer.downloaded_bytes,
            sent: peer.uploaded_bytes,
            rates,
            activity,
            available_pieces: peer
                .available_pieces
                .filter(|&n| peer.total_pieces > 0 && n <= peer.total_pieces),
            total_pieces: peer.total_pieces,
            useful: peer.useful_pieces.zip(peer.missing_selected_pieces),
            announces_read_piece: peer.announces_read_piece,
        }
    }

    fn availability(&self) -> String {
        self.available_pieces.map_or_else(
            || tr("Sin anunciar").to_owned(),
            |available| progress_label(u64::from(available), u64::from(self.total_pieces), false),
        )
    }

    fn useful_count(&self) -> Option<String> {
        self.useful.map(|(n, _)| if n == 1 { tr("1 útil").into() } else { tf("{0} útiles", &[&n]) })
    }

    fn rate(&self, col: Column) -> Option<(u64, bool)> {
        let (down, up) = self.rates?;
        let (receiving, sending) = self.activity?;
        Some(match col {
            Column::Download => (down, receiving),
            Column::Upload => (up, sending),
            Column::Activity => (down.saturating_add(up), receiving || sending),
            _ => unreachable!(),
        })
    }
}

impl Endpoint {
    fn new(raw: &str, report: Option<&Announce>, inactive_private: bool) -> Self {
        let url = url::Url::parse(raw).ok();
        let supported = url.as_ref().is_some_and(crate::engine::supported_tracker);
        let origin = safe_endpoint(raw);
        let protocol = url
            .as_ref()
            .map_or_else(|| "—".into(), |u| u.scheme().to_ascii_uppercase());
        let host = origin
            .split_once("://")
            .map_or("—", |(_, host)| host)
            .to_owned();
        let report = report.filter(|_| supported && !inactive_private);
        let status = match (report, report.and_then(|r| r.failure)) {
            (_, Some(reason)) => tracker_failure(reason),
            (Some(r), _) if r.stale => tr("Anuncio anterior").into(),
            (Some(_), _) => tr("Anuncio recibido").into(),
            _ if !supported => tr("Protocolo no compatible").into(),
            _ if inactive_private => tr("Inactivo en torrent privado").into(),
            _ => tr("Sin anuncio recibido").into(),
        };
        Self {
            key: egui::Id::new(raw),
            origin,
            host,
            occurrence: None,
            protocol,
            status,
            failed: report.is_some_and(|r| r.failure.is_some()),
            manual_retry: report.and_then(|r| r.manual_retry),
            retrying: report.is_some_and(|r| r.retrying),
            retry_in: report.and_then(|r| r.retry_in_seconds),
            age: report.map(|a| a.age_seconds),
            seeds: report.and_then(|a| a.seeders),
            leeches: report.and_then(|a| a.leechers),
        }
    }

    fn timing(&self) -> Option<String> {
        if self.retrying { return Some(tr("Reintentando anuncio…").into()); }
        match self.retry_in {
            Some(0) => Some(tr("Reintento pendiente").into()),
            Some(seconds) => Some(tf("Reintento en {0} s", &[&seconds])),
            None if self.failed => Some(tr("Sin reintento programado").into()),
            None => self.age.map(age),
        }
    }
}

pub(in crate::library_ui) fn tracker_failure(reason: librqbit::TrackerFailure) -> String {
    use librqbit::TrackerFailure::*;
    match reason {
        Http(code @ (401 | 403)) => tf("Acceso denegado (HTTP {0})", &[&code]),
        Http(code) => tf("Error HTTP {0}", &[&code]),
        Connection => tr("Falló la conexión").into(),
        Timeout => tr("Tiempo de espera agotado").into(),
        Resolve => tr("No se pudo resolver el nombre").into(),
        Rejected => tr("El tracker rechazó el anuncio").into(),
        InvalidResponse => tr("Respuesta no válida").into(),
    }
}

impl GridRow for Connection {
    const DEFAULT_SORT: Option<(Column, bool)> = Some((Column::Download, true));

    fn id(&self) -> egui::Id {
        egui::Id::new((self.connection_id, &self.address))
    }
    fn can_follow(&self) -> bool {
        self.connection_id.is_some()
    }
    fn address(&self) -> &str {
        &self.address
    }
    fn matches(&self, query: &str) -> bool {
        self.address.contains(query)
            || self.client_folded.contains(query)
            || self.role.label().to_lowercase().contains(query)
    }
    fn compare(&self, other: &Self, col: Column) -> Ordering {
        match col {
            Column::Client => self.client_folded.cmp(&other.client_folded),
            Column::Role => self.role.label().cmp(other.role.label()),
            Column::Received => self.received.cmp(&other.received),
            Column::Sent => self.sent.cmp(&other.sent),
            Column::Useful => self.useful.map(|(n, _)| n).cmp(&other.useful.map(|(n, _)| n)),
            Column::ReadPiece => self.announces_read_piece.cmp(&other.announces_read_piece),
            Column::Download | Column::Upload => {
                let secondary = if col == Column::Download { Column::Upload } else { Column::Download };
                self.rate(col).cmp(&other.rate(col)).then_with(|| self.rate(secondary).cmp(&other.rate(secondary)))
            }
            Column::Activity => self.rate(col).cmp(&other.rate(col)),
            Column::Availability => {
                let a = self.available_pieces.map(|n| u64::from(n) * u64::from(other.total_pieces));
                let b = other.available_pieces.map(|n| u64::from(n) * u64::from(self.total_pieces));
                a.cmp(&b)
            }
            Column::Address => self
                .socket
                .cmp(&other.socket)
                .then_with(|| self.address.cmp(&other.address)),
            _ => unreachable!(),
        }
    }
    fn known(&self, col: Column) -> bool {
        match col {
            Column::Download | Column::Upload | Column::Activity => self.rate(col).is_some(),
            Column::Availability => self.available_pieces.is_some(),
            Column::Useful => self.useful.is_some(),
            Column::ReadPiece => self.announces_read_piece.is_some(),
            _ => true,
        }
    }
    fn availability_fraction(&self) -> Option<f64> {
        self.available_pieces.map(|n| f64::from(n) / f64::from(self.total_pieces))
    }
    fn text(&self, col: Column, columns: &[(Column, f32)]) -> (String, Option<String>) {
        let client = if self.client.is_empty() {
            "—"
        } else {
            &self.client
        };
        match col {
            Column::Address => {
                let second = if columns.is_empty() || columns.iter().any(|(c, _)| *c == Column::Client) {
                    None
                } else if columns.iter().any(|(c, _)| matches!(c, Column::Availability | Column::ReadPiece)) {
                    Some(client.to_owned())
                } else {
                    let availability = self.availability();
                    match self.useful_count() {
                        Some(useful) if !columns.iter().any(|(c, _)| *c == Column::Useful) => Some(format!("{availability} · {useful}")),
                        _ => Some(tf("Disponibilidad {0}", &[&availability])),
                    }
                };
                (self.address.clone(), second)
            }
            Column::Client => (client.into(), None),
            Column::Role => (self.role.label().into(), None),
            Column::Received => (bytes(self.received), None),
            Column::Sent => (bytes(self.sent), None),
            Column::Useful => (self.useful.map_or_else(|| "—".into(), |(n, _)| n.to_string()), None),
            Column::ReadPiece => (tr(match self.announces_read_piece {
                Some(true) => "Anunciada",
                Some(false) => "No anunciada",
                None => "Sin datos",
            }).into(), None),
            Column::Download | Column::Upload | Column::Activity => {
                let text = match self.rate(col) {
                    None => "—".into(),
                    Some((0, true)) => format!("< {}/s", bytes(1)),
                    Some((value, _)) => format!("{}/s", bytes(value)),
                };
                (text, None)
            }
            Column::Availability => (
                self.availability(),
                (!columns.is_empty() && !columns.iter().any(|(c, _)| *c == Column::Role))
                    .then(|| match self.useful_count() {
                        Some(useful) if !columns.iter().any(|(c, _)| *c == Column::Useful) => format!("{} · {useful}", self.role.label()),
                        _ => self.role.label().to_owned(),
                    }),
            ),
            _ => unreachable!(),
        }
    }
    fn detail(&self, view: TableView) -> Vec<(Column, String)> {
        let mut fields: Vec<_> = [
            Column::Address,
            Column::Client,
            Column::Role,
            Column::Availability,
            Column::Useful,
            Column::Download,
            Column::Upload,
            Column::Activity,
            Column::Received,
            Column::Sent,
        ]
        .map(|c| {
            let (mut value, _) = self.text(c, &[]);
            if c == Column::Availability && let Some(available) = self.available_pieces {
                value.push_str(" · ");
                value.push_str(&tf("{0} de {1} piezas", &[&available, &self.total_pieces]));
            }
            if c == Column::Useful {
                value = match self.useful {
                    Some((n, 1)) => tf("{0} de 1 pendiente", &[&n]),
                    Some((n, missing)) => tf("{0} de {1} pendientes", &[&n, &missing]),
                    None if self.available_pieces.is_none() => tr("Sin anunciar").into(),
                    None => "—".into(),
                };
            }
            (c, value)
        })
        .into();
        if matches!(view, TableView::Playback) {
            fields.insert(1, (Column::ReadPiece, self.text(Column::ReadPiece, &[]).0));
        }
        fields
    }
}

impl GridRow for Endpoint {
    fn manual_retry(&self) -> Option<std::time::Instant> { self.manual_retry }
    fn id(&self) -> egui::Id {
        self.key
    }
    fn address(&self) -> &str {
        &self.origin
    }
    fn matches(&self, query: &str) -> bool {
        [self.host.as_str(), self.origin.as_str(), self.status.as_str()]
            .into_iter()
            .any(|s| s.to_lowercase().contains(query))
    }
    fn compare(&self, other: &Self, col: Column) -> Ordering {
        match col {
            Column::Protocol => self.protocol.cmp(&other.protocol),
            Column::Report => self.age.cmp(&other.age),
            Column::Seeds => self.seeds.cmp(&other.seeds),
            Column::Leeches => self.leeches.cmp(&other.leeches),
            _ => self.origin.cmp(&other.origin),
        }
    }
    fn known(&self, col: Column) -> bool {
        match col {
            Column::Report => self.age.is_some(),
            Column::Seeds => self.seeds.is_some(),
            Column::Leeches => self.leeches.is_some(),
            _ => true,
        }
    }
    fn text(&self, col: Column, columns: &[(Column, f32)]) -> (String, Option<String>) {
        let count = |v: Option<u64>| v.map_or_else(|| "—".into(), |v| v.to_string());
        match col {
            Column::Tracker => (
                self.host.clone(),
                (!columns.iter().any(|(c, _)| *c == Column::Protocol))
                    .then(|| self.protocol.clone()),
            ),
            Column::Protocol => (self.protocol.clone(), None),
            Column::Report => (self.status.clone(), self.timing()),
            Column::Seeds => (count(self.seeds), None),
            Column::Leeches => (count(self.leeches), None),
            Column::Counts => (
                format!("{} / {}", count(self.seeds), count(self.leeches)),
                None,
            ),
            _ => unreachable!(),
        }
    }
    fn detail(&self, _view: TableView) -> Vec<(Column, String)> {
        let report = self.timing().map_or_else(
            || self.status.clone(),
            |when| match (self.failed, self.age) {
                (true, Some(elapsed)) => format!("{} · {} · {when}", self.status, age(elapsed)),
                _ => format!("{} · {when}", self.status),
            },
        );
        vec![
            (
                Column::Tracker,
                self.occurrence
                    .map_or_else(|| self.origin.clone(), |i| format!("{} ({i})", self.origin)),
            ),
            (Column::Protocol, self.protocol.clone()),
            (Column::Report, report),
            (Column::Seeds, self.text(Column::Seeds, &[]).0),
            (Column::Leeches, self.text(Column::Leeches, &[]).0),
        ]
    }
}

impl NetworkDetail {
    fn matches_transfer(&self, detail: &Detail) -> bool {
        self.hash == detail.hash && self.source.ptr_eq(&detail.source)
    }

    pub(in crate::library_ui) fn update(&mut self, detail: &Detail, tab: Tab) {
        if !self.matches_transfer(detail) {
            *self = Self {
                hash: detail.hash.clone(),
                source: detail.source.clone(),
                ..Default::default()
            };
        }
        let prev_tab = self.loaded;
        self.loaded = Some(tab);
        let same_playing_file = matches!((prev_tab, tab),
            (Some(Tab::PeersAt { file: previous, .. }), Tab::PeersAt { file, .. }) if previous == file);
        if prev_tab != Some(tab) && !same_playing_file {
            self.followed = None;
            self.opening_follow = false;
            self.peer_sheet.return_focus = None;
            self.playback = Default::default();
        }
        match tab {
            Tab::Peers | Tab::PeersAt { .. } => {
                let Some(swarm) = &detail.swarm else { return };
                let previous_time = std::mem::replace(&mut self.measured, swarm.sampled_at);
                let elapsed = previous_time.zip(swarm.sampled_at)
                    .filter(|_| matches!(prev_tab, Some(Tab::Peers | Tab::PeersAt { .. })))
                    .and_then(|(previous, sampled)| sampled.checked_duration_since(previous));
                let previous: HashMap<_, _> = self
                    .peers
                    .drain(..)
                    .filter_map(|p| Some((p.connection_id?, (p.received, p.sent))))
                    .collect();
                self.peers.extend(
                    swarm
                        .peers
                        .iter()
                        .map(|p| Connection::new(p, p.connection_id.and_then(|id| previous.get(&id).copied()), elapsed)),
                );
                if let Some(peer) = &mut self.followed {
                    peer.refresh(&self.peers);
                }
                self.peer_roles = [0; 3];
                for p in &self.peers {
                    self.peer_roles[p.role as usize] += 1;
                }
                if tab == Tab::Peers {
                    self.filter_peers();
                } else {
                    self.playback.filter(&self.peers);
                }
            }
            Tab::Trackers => {
                let reports: HashMap<_, _> = detail.swarm.iter()
                    .flat_map(|swarm| &swarm.trackers)
                    .map(|r| (r.url.as_str(), r))
                    .collect();
                self.trackers = detail
                    .trackers
                    .urls
                    .iter()
                    .enumerate()
                    .map(|(i, raw)| {
                        Endpoint::new(
                            raw,
                            reports.get(raw.as_str()).copied(),
                            detail.trackers.private && i > 0,
                        )
                    })
                    .collect();
                // Multiple announce URLs can share an origin. Keep each identifiable
                // without exposing URL paths or query strings.
                let mut duplicates = HashMap::<String, usize>::new();
                for t in &self.trackers {
                    *duplicates.entry(t.host.clone()).or_default() += 1;
                }
                let mut seen = HashMap::<String, usize>::new();
                for t in &mut self.trackers {
                    if duplicates[&t.host] > 1 {
                        let number = seen.entry(t.host.clone()).or_default();
                        *number += 1;
                        t.occurrence = Some(*number);
                        t.host = format!("{} ({number})", t.host);
                    }
                }
                self.tracker_errors = self.trackers.iter().filter(|tracker| tracker.failed).count();
                self.filter_trackers();
            }
            Tab::Files | Tab::Pieces(_) => {}
        }
    }

    fn filter_peers(&mut self) {
        let role = self.role_filter;
        let useful_only = self.useful_only;
        self.traffic.rebuild(&mut self.peer_sheet, &self.peers, |peer| role.is_none_or(|r| peer.role == r)
            && (!useful_only || peer.useful.is_some_and(|(n, _)| n > 0)));
    }

    fn follow(&mut self, index: usize, ctx: &Context) {
        self.followed = FollowedPeer::new(&self.peers[index]);
        self.opening_follow = self.followed.is_some();
        ctx.request_repaint();
    }

    pub(super) fn is_following(&self) -> bool {
        self.followed.is_some()
    }

    pub(super) fn has_peer_filters(&self) -> bool {
        self.role_filter.is_some() || self.useful_only || self.traffic.choice != Traffic::All ||
            !self.peer_sheet.query.trim().is_empty()
    }

    pub(super) fn returning_to_empty_list(&mut self) -> bool {
        self.peer_sheet.return_focus.take().is_some()
    }

    fn show_followed(&mut self, ui: &mut Ui, view: TableView) -> bool {
        let Some(peer) = &self.followed else { return false };
        if peer.show(ui, view, std::mem::take(&mut self.opening_follow)) {
            let sheet = if matches!(self.loaded, Some(Tab::PeersAt { .. })) {
                &mut self.playback.sheet
            } else {
                &mut self.peer_sheet
            };
            sheet.return_focus = Some(peer.row_id());
            self.followed = None;
            ui.ctx().request_repaint();
        }
        true
    }

    pub(super) fn peers(&mut self, ui: &mut Ui, detail: &Detail, state: &str, find: &mut bool) {
        if !self.matches_transfer(detail) || self.loaded != Some(Tab::Peers) {
            return;
        }
        let view = TableView::Peers { useful_only: self.useful_only };
        if self.show_followed(ui, view) { return; }
        let empty = if self.peers.is_empty() {
            match state {
                "paused" => tr("Transferencia en pausa."),
                "queued" => tr("La descarga está en cola"),
                _ => tr("Aún no hay pares conectados."),
            }
        } else {
            tr("Ningún par coincide con los filtros.")
        };
        if self.peers.is_empty() && matches!(state, "paused" | "queued")
            && !self.has_peer_filters()
        {
            ui.weak(empty);
            return;
        }
        let total = match self.peers.len() {
            1 => tr("1 par conectado").into(),
            n => tf("{0} pares conectados", &[&n]),
        };
        let [seeds, leeches, unknown] = self.peer_roles;
        let available = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
            for (role, label, count, hint) in [
                (None, tr("Todos"), self.peers.len(), total.as_str()),
                (Some(PeerRole::Seeder), tr("Seeders"), seeds, tr("Pares conectados que han anunciado todas las piezas.")),
                (Some(PeerRole::Leecher), tr("Leechers"), leeches, tr("Pares conectados que han anunciado una copia incompleta.")),
                (Some(PeerRole::Unknown), tr("Sin identificar"), unknown, tr("Pares conectados que aún no han anunciado qué piezas tienen.")),
            ] {
                let label = format!("{label} {count}");
                let selected = self.role_filter == role;
                let button = ui.add(egui::Button::selectable(selected, label.as_str()).min_size(vec2(0., CONTROL_HEIGHT)));
                ui.ctx().accesskit_node_builder(button.id, |node| {
                    use egui::accesskit::{Role, Toggled};
                    node.set_role(Role::RadioButton);
                    node.set_toggled(if selected { Toggled::True } else { Toggled::False });
                    node.set_selected(selected);
                    node.set_label(label.as_str());
                    node.set_description(hint);
                });
                if button.on_hover_text(hint).clicked() && !selected {
                    self.role_filter = role;
                    self.filter_peers();
                    ui.ctx().request_repaint();
                }
            }
            let check = ui.checkbox(&mut self.useful_only, tr("Con piezas útiles"));
            let hint = tr("Mostrar los pares que han anunciado piezas pendientes de los archivos seleccionados.");
            ui.ctx().accesskit_node_builder(check.id, |node| node.set_description(hint));
            if check.on_hover_text(hint).changed() {
                self.filter_peers();
            }
            let remaining = ui.available_size_before_wrap().x;
            let gap = ui.spacing().item_spacing.x;
            let picker = ActivityFilter::width(ui);
            let pair = if remaining >= picker + gap + 140. {
                remaining.min(picker + gap + 195.)
            } else { available };
            if remaining > pair {
                ui.add_space(remaining - pair);
            }
            let changed = ui.allocate_ui_with_layout(vec2(pair, CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                let changed = self.traffic.show(ui, picker);
                let width = ui.available_width();
                self.peer_sheet.search(ui, tr("Buscar un par"), width, find) || changed
            }).inner;
            if changed {
                self.filter_peers();
            }
        });
        coverage::show(ui, detail.swarm.as_ref());
        let filtered = self.has_peer_filters();
        let empty = if let Some(message) = self.traffic.empty_message() {
            message
        } else if self.useful_only && self.role_filter.is_none() && self.peer_sheet.query.trim().is_empty() && !self.peers.is_empty() {
            match detail.swarm.as_ref().and_then(|swarm| swarm.coverage) {
                Some(c) if c.missing == 0 => tr("La selección ya está completa."),
                Some(c) if c.announced == 0 => tr("Los pares conectados aún no han anunciado ninguna de las piezas pendientes."),
                _ => empty,
            }
        } else { empty };
        let mut clear = false;
        let follow = self.peer_sheet.show(ui, &self.peers, view, |ui| {
            clear = empty_filter_row(ui, empty, filtered.then(|| tr("Quitar filtros")));
        });
        if let Some(RowAction::FollowPeer(index)) = follow { self.follow(index, ui.ctx()); }
        if clear {
            self.role_filter = None;
            self.useful_only = false;
            self.traffic.choice = Traffic::All;
            self.peer_sheet.query.clear();
            self.filter_peers();
            ui.ctx().request_repaint();
        }
    }

}

