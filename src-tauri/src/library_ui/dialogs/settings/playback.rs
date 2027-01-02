use crate::{
    i18n::tr,
    watch::{Reopen, ViewingOptions, autoplay_help},
};
use eframe::egui::Ui;

use super::{rows, choice_row, choice_row_with_hint, focus_match, rows::switch_with_hint, setting_option};

pub(super) const FIELDS: &[&str] = &[
    "Salto corto",
    "Al reabrir un archivo",
    "Encuadre",
    "Reproducir el siguiente",
    #[cfg(windows)]
    "Mantener la pantalla encendida",
];

pub(in crate::library_ui::dialogs) fn page(
    ui: &mut Ui,
    options: &mut ViewingOptions,
    target: Option<&str>,
) {
    let seconds = format!("{} s", options.short_seek_seconds);
    choice_row_with_hint(
        ui,
        tr("Salto corto"),
        Some(tr("Se aplica a las flechas, a J y L y a los botones del reproductor.")),
        &seconds,
        target == Some("Salto corto"),
        |ui| {
            for seconds in ViewingOptions::STEPS {
                setting_option(
                    ui,
                    &mut options.short_seek_seconds,
                    seconds,
                    format!("{seconds} s"),
                );
            }
        },
    );
    rows::divider(ui);
    choice_row(
        ui,
        tr("Al reabrir un archivo"),
        options.reopen.label(),
        target == Some("Al reabrir un archivo"),
        |ui| {
            for choice in Reopen::ALL {
                setting_option(ui, &mut options.reopen, choice, choice.label());
            }
        },
    );
    rows::divider(ui);
    let framing = if options.fill {
        tr("Llenar y recortar")
    } else {
        tr("Ajustar a la ventana")
    };
    choice_row(
        ui,
        tr("Encuadre"),
        framing,
        target == Some("Encuadre"),
        |ui| {
            setting_option(ui, &mut options.fill, false, tr("Ajustar a la ventana"));
            setting_option(ui, &mut options.fill, true, tr("Llenar y recortar"));
        },
    );
    rows::divider(ui);
    let autoplay = switch_with_hint(
        ui,
        &mut options.autoplay,
        tr("Reproducir el siguiente"),
        Some(autoplay_help()),
    );
    focus_match(&autoplay, target == Some("Reproducir el siguiente"));
    #[cfg(windows)]
    {
        rows::divider(ui);
        let screen = switch_with_hint(
            ui,
            &mut options.keep_screen_on,
            tr("Mantener la pantalla encendida"),
            Some(tr("Solo mientras ves un vídeo en este equipo.")),
        );
        focus_match(&screen, target == Some("Mantener la pantalla encendida"));
    }
}
