use super::*;
use crate::bandwidth::{EffectiveLimit, LimitSource, ProfileChoice, ProfileDuration};
use std::num::NonZeroU32;

pub(super) fn limit_label(rate: u32) -> String {
    if rate == 0 {
        tr("Sin límite").to_owned()
    } else {
        format!("{rate}{}", tr(" KiB/s"))
    }
}

pub(crate) fn byte_limit_label(rate: Option<NonZeroU32>) -> String {
    match rate.map(NonZeroU32::get) {
        None => tr("Sin límite").to_owned(),
        Some(bps) if bps % 1024 == 0 => limit_label(bps / 1024),
        Some(bps) => format!("{bps}{}", tr(" B/s")),
    }
}

pub(super) fn limit_source_label(limit: EffectiveLimit, alternative: bool) -> Option<&'static str> {
    match limit.source {
        LimitSource::Unlimited => None,
        LimitSource::Transfer => Some(tr("Esta transferencia")),
        LimitSource::Profile => Some(tr(if alternative { "Perfil alternativo" } else { "Perfil normal" })),
        LimitSource::Both => Some(tr("Ambos límites")),
    }
}

pub(super) fn effective_limit_label(limit: EffectiveLimit, alternative: bool) -> String {
    let rate = byte_limit_label(limit.rate);
    match limit_source_label(limit, alternative) {
        Some(source) => format!("{rate} · {source}"),
        None => rate,
    }
}

#[cfg(test)]
#[test]
fn effective_labels_preserve_byte_precision_and_the_active_profile() {
    let tiny = NonZeroU32::new(700);
    let one_kib = NonZeroU32::new(1024);
    let inherited = EffectiveLimit::new(None, one_kib);
    assert_eq!(byte_limit_label(tiny), format!("700{}", tr(" B/s")));
    assert_eq!(byte_limit_label(NonZeroU32::new(1025)), format!("1025{}", tr(" B/s")));
    assert_eq!(byte_limit_label(one_kib), limit_label(1));
    for (alternative, profile) in [(true, "Perfil alternativo"), (false, "Perfil normal")] {
        assert_eq!(effective_limit_label(inherited, alternative), format!("{} · {}", limit_label(1), tr(profile)));
    }
    assert_eq!(limit_source_label(EffectiveLimit::new(tiny, one_kib), true), Some(tr("Esta transferencia")));
    assert_eq!(limit_source_label(EffectiveLimit::new(one_kib, one_kib), false), Some(tr("Ambos límites")));
    assert_eq!(effective_limit_label(EffectiveLimit::new(None, None), false), tr("Sin límite"));
}

impl LibraryUi {
    pub(super) fn bandwidth_menu(&mut self, ui: &mut Ui, ctx: &Context, desktop: &Arc<Desktop>) {
        let status = desktop.engine.bandwidth_status();
        let limits = status.settings;
        let active = status.alternative;
        let scheduled = limits.schedule.enabled;
        let saved_caption = tr(match (scheduled, active) {
            (true, true) => "Horario · Alternativo",
            (true, false) => "Horario · Normal",
            (false, true) => "Perfil alternativo",
            (false, false) => "Perfil normal",
        });
        let temporary_caption = status.temporary.map(|timer| {
            let name = tr(if timer.alternative { "Alternativo" } else { "Normal" });
            format!("{name} · {}", timer.time())
        });
        let caption = temporary_caption.as_deref().unwrap_or(saved_caption);
        let current = if scheduled { None } else { Some(limits.alternative) };
        let mut choice = None;
        let response = ui.menu_button(caption, |ui| {
            if let Some(timer) = status.temporary {
                ui.strong(timer.label());
                if ui.button(status.temporary_command()).clicked() {
                    choice = Some(ProfileChoice::Finish(timer));
                    ui.close();
                }
            } else {
                ui.menu_button(status.temporary_command(), |ui| {
                    for duration in ProfileDuration::ALL {
                        if ui.button(duration.label()).clicked() {
                            choice = Some(ProfileChoice::For { alternative: !active, duration });
                            ui.close();
                        }
                    }
                });
            }
            ui.separator();
            for (mode, label) in [
                (Some(false), "Normal"),
                (Some(true), "Alternativo"),
                (None, "Seguir horario"),
            ] {
                if ui.selectable_label(current == mode, tr(label)).clicked() {
                    ui.close();
                    if mode != current || status.temporary.is_some() {
                        choice = Some(ProfileChoice::Saved(mode));
                    }
                }
            }
            ui.separator();
            if ui.button(tr("Configurar horario…")).clicked() {
                ui.close();
                self.open_bandwidth_schedule(ctx, desktop);
            }
            if let Some(change) = &status.next {
                ui.separator();
                ui.weak(crate::bandwidth::next_change_label(change));
            }
        }).response;
        if let Some(choice) = choice {
            let worker = desktop.clone();
            self.run(ctx, desktop, async move {
                worker.engine.choose_profile(choice).await.1.map_err(crate::message)?;
                Ok(Change::Refresh)
            });
        }
        response.on_hover_ui(|ui| {
            if let Some(timer) = status.temporary {
                ui.strong(timer.label());
            }
            let rates = status.rates();
            for (label, limit) in [("Bajada", rates.download_bps), ("Subida", rates.upload_bps)] {
                ui.horizontal(|ui| {
                    ui.label(tr(label));
                    ui.strong(byte_limit_label(limit));
                });
            }
            if let Some(change) = &status.next {
                ui.weak(crate::bandwidth::next_change_label(change));
            }
        });
    }
}
