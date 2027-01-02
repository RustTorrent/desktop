use super::{CONTROL_HEIGHT, LogAction, Palette, Ui, egui, focus_match, rows::switch_with_hint, tf, tr, vec2};
use std::path::Path;

pub(in crate::library_ui::dialogs) const USAGE: &str = "Compartir estadísticas de uso";

pub(in crate::library_ui::dialogs) fn page(
    ui: &mut Ui,
    profile: &Path,
    action: &mut LogAction,
    usage: &mut bool,
    target: Option<&str>,
) {
    let origin = crate::usage::origin();
    let description = if crate::usage::enabled_for_new_profiles() {
        tr("Activo por defecto en perfiles nuevos. Cuenta aperturas y actividad por día e intervalos de 15 min UTC, incluso en la bandeja.")
    } else if origin.is_some() {
        tr("Cuenta las aperturas y la actividad de este perfil por día y por intervalo de 15 minutos UTC, incluso en la bandeja del sistema.")
    } else {
        tr("Esta compilación no tiene un servidor de estadísticas configurado.")
    };
    let toggle = ui
        .add_enabled_ui(origin.is_some() || *usage, |ui| {
            switch_with_hint(ui, usage, tr(USAGE), Some(description))
        })
        .inner;
    focus_match(&toggle, target == Some(USAGE));
    super::rows::content(ui, |ui| private_log(ui, profile, action, target, origin));
}

fn private_log(
    ui: &mut Ui,
    profile: &Path,
    action: &mut LogAction,
    target: Option<&str>,
    origin: Option<&url::Url>,
) {
    if let Some(origin) = origin {
        ui.weak(tf("El servidor {0} recibe el tipo de evento y ve la IP de conexión. Las solicitudes no incluyen identificadores, torrents ni rutas de archivos.", &[&origin.origin().ascii_serialization()]));
    }
    ui.separator();
    ui.strong(tr("Registro privado"));
    if !crate::diagnostics::session_active() {
        ui.label(tr("No se pudo abrir el registro privado. Comprueba los permisos y el espacio disponible del perfil y vuelve a abrir RustTorrent."));
        return;
    }

    ui.label(tr("RustTorrent guarda en este equipo la hora UTC, la versión y un código por incidencia. El registro no se envía."));
    ui.weak(tr("Los nombres de archivo, las carpetas, los enlaces y las direcciones IP quedan fuera del registro."));
    ui.add_space(6.);
    ui.monospace("debug.log");
    ui.weak(tr(
        "Al llegar a 256 KiB, se conserva la copia anterior en debug.1.log.",
    ));
    ui.add_space(8.);
    let button = |label| egui::Button::new(tr(label)).min_size(vec2(0., CONTROL_HEIGHT));
    if target.is_some() {
        *action = LogAction::Idle;
    }
    if let LogAction::Confirm { first_frame } = *action {
        ui.strong(tr("¿Borrar el historial de este equipo?"));
        ui.label(tr("Se vaciará debug.log y se borrarán su copia anterior y cualquier informe de fallo pendiente de revisión. Los fallos futuros seguirán registrándose."));
        *action = LogAction::Confirm { first_frame: false };
        ui.horizontal_wrapped(|ui| {
            let keep = ui.add(button("Conservar registros"));
            focus_match(&keep, first_frame);
            if keep.clicked() {
                *action = LogAction::Idle;
            }
            if ui.add(button("Borrar registros")).clicked() {
                *action = match crate::diagnostics::clear_history() {
                    Ok(()) => LogAction::Cleared,
                    Err(_) => LogAction::ClearFailed,
                };
            }
        });
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let open = ui.add(button("Abrir carpeta de registros"));
        focus_match(&open, target == Some("Abrir carpeta de registros"));
        if open.clicked() {
            *action = match crate::diagnostics::open_folder(profile) {
                Ok(()) => LogAction::Idle,
                Err(_) => LogAction::OpenFailed,
            };
        }
        let clear = ui.add(button("Borrar registros…"));
        focus_match(&clear, target == Some("Borrar registros…"));
        if clear.clicked() {
            *action = LogAction::Confirm { first_frame: true };
        }
    });
    match action {
        LogAction::Cleared => {
            ui.label(tr("Historial borrado."));
        }
        LogAction::OpenFailed | LogAction::ClearFailed => {
            let message = if *action == LogAction::OpenFailed {
                tr(
                    "No se pudo abrir la carpeta. Comprueba los permisos del perfil y vuelve a intentarlo.",
                )
            } else {
                tr(
                    "No se pudo borrar el historial completo. Cierra los archivos de registro abiertos y comprueba los permisos del perfil.",
                )
            };
            ui.colored_label(Palette::of(ui).oxide, message);
        }
        _ => {}
    }
}
