use eframe::egui::{self, Color32, Context, Stroke, Ui};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::library_ui) enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub(in crate::library_ui) fn apply(self, ctx: &Context) {
        if ctx.options(|options| options.fallback_theme != egui::Theme::Light) {
            ctx.options_mut(|options| options.fallback_theme = egui::Theme::Light);
        }
        let (preference, window) = match self {
            Self::System => (
                egui::ThemePreference::System,
                egui::SystemTheme::SystemDefault,
            ),
            Self::Light => (egui::ThemePreference::Light, egui::SystemTheme::Light),
            Self::Dark => (egui::ThemePreference::Dark, egui::SystemTheme::Dark),
        };
        if ctx.options(|options| options.theme_preference != preference) {
            ctx.set_theme(preference);
            ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(window));
        }
        let theme = ctx.theme();
        let colors = Palette::for_theme(theme);
        if ctx.style().visuals.panel_fill == colors.paper {
            return;
        }
        let mut visuals = match theme {
            egui::Theme::Light => egui::Visuals::light(),
            egui::Theme::Dark => egui::Visuals::dark(),
        };
        visuals.panel_fill = colors.paper;
        visuals.window_fill = colors.paper;
        visuals.faint_bg_color = colors.toolbar;
        visuals.extreme_bg_color = colors.field;
        visuals.code_bg_color = colors.field;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., colors.line);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1., colors.ink);
        visuals.widgets.inactive.weak_bg_fill = colors.toolbar;
        visuals.widgets.inactive.fg_stroke.color = colors.ink;
        visuals.widgets.hovered.weak_bg_fill = colors.hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1., colors.oxide);
        visuals.widgets.hovered.fg_stroke.color = colors.ink;
        visuals.widgets.active.weak_bg_fill = colors.selected;
        visuals.widgets.active.fg_stroke.color = colors.ink;
        visuals.selection.bg_fill = colors.selected;
        visuals.selection.stroke = Stroke::new(1., colors.oxide);
        visuals.hyperlink_color = colors.oxide;
        visuals.override_text_color = Some(colors.ink);
        visuals.weak_text_color = Some(colors.secondary);
        ctx.set_visuals_of(theme, visuals);
    }
}

pub(in crate::library_ui) struct Palette {
    pub(in crate::library_ui) paper: Color32,
    pub(in crate::library_ui) toolbar: Color32,
    pub(in crate::library_ui) ink: Color32,
    pub(in crate::library_ui) secondary: Color32,
    pub(in crate::library_ui) line: Color32,
    pub(in crate::library_ui) oxide: Color32,
    pub(in crate::library_ui) selected: Color32,
    pub(in crate::library_ui) field: Color32,
    pub(in crate::library_ui) hover: Color32,
    pub(in crate::library_ui) action: Color32,
    pub(in crate::library_ui) accent_hover: Color32,
    pub(in crate::library_ui) on_accent: Color32,
    pub(in crate::library_ui) complete: Color32,
}

impl Palette {
    pub(in crate::library_ui) fn of(ui: &Ui) -> &'static Self {
        if ui.visuals().dark_mode {
            &DARK
        } else {
            &LIGHT
        }
    }

    pub(in crate::library_ui) fn for_theme(theme: egui::Theme) -> &'static Self {
        match theme {
            egui::Theme::Dark => &DARK,
            egui::Theme::Light => &LIGHT,
        }
    }
}

const LIGHT: Palette = Palette {
    paper: Color32::from_rgb(250, 249, 246),
    toolbar: Color32::from_rgb(240, 238, 233),
    ink: Color32::from_rgb(40, 41, 38),
    secondary: Color32::from_rgb(93, 93, 86),
    line: Color32::from_rgb(207, 204, 194),
    oxide: Color32::from_rgb(166, 62, 33),
    selected: Color32::from_rgb(247, 228, 213),
    field: Color32::WHITE,
    hover: Color32::from_rgb(225, 222, 214),
    action: Color32::from_rgb(174, 63, 29),
    accent_hover: Color32::from_rgb(143, 52, 27),
    on_accent: Color32::WHITE,
    complete: Color32::from_rgb(83, 106, 84),
};

const DARK: Palette = Palette {
    paper: Color32::from_rgb(29, 31, 30),
    toolbar: Color32::from_rgb(39, 42, 39),
    ink: Color32::from_rgb(240, 239, 232),
    secondary: Color32::from_rgb(184, 187, 177),
    line: Color32::from_rgb(75, 78, 71),
    oxide: Color32::from_rgb(251, 154, 112),
    selected: Color32::from_rgb(70, 46, 36),
    field: Color32::from_rgb(24, 26, 24),
    hover: Color32::from_rgb(57, 59, 53),
    action: Color32::from_rgb(184, 66, 27),
    accent_hover: Color32::from_rgb(188, 72, 35),
    on_accent: Color32::WHITE,
    complete: Color32::from_rgb(151, 188, 154),
};

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        let linear = |byte: u8| {
            let v = f64::from(byte) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_keeps_contrast_on_tools_files_and_selected_rows_in_both_themes() {
        for colors in [&LIGHT, &DARK] {
            for background in [colors.paper, colors.toolbar, colors.field, colors.selected] {
                for text in [colors.ink, colors.secondary, colors.oxide] {
                    assert!(
                        contrast(text, background) >= 4.5,
                        "{text:?} on {background:?}"
                    );
                }
            }
            assert_eq!(colors.on_accent, Color32::WHITE);
            for button in [colors.action, colors.accent_hover] {
                assert!(contrast(colors.on_accent, button) >= 4.5);
            }
            assert!(contrast(colors.complete, colors.line) >= 3.);
        }
    }

    #[test]
    fn system_changes_live_and_manual_choice_survives_system_events() {
        let ctx = Context::default();
        for (system, choice, expected) in [
            (None, ThemeChoice::System, egui::Theme::Light),
            (
                Some(egui::Theme::Dark),
                ThemeChoice::System,
                egui::Theme::Dark,
            ),
            (
                Some(egui::Theme::Light),
                ThemeChoice::System,
                egui::Theme::Light,
            ),
            (
                Some(egui::Theme::Dark),
                ThemeChoice::Light,
                egui::Theme::Light,
            ),
            (
                Some(egui::Theme::Light),
                ThemeChoice::Dark,
                egui::Theme::Dark,
            ),
            (
                Some(egui::Theme::Light),
                ThemeChoice::System,
                egui::Theme::Light,
            ),
        ] {
            let input = egui::RawInput {
                system_theme: system,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                choice.apply(ctx);
                assert_eq!(ctx.theme(), expected);
                assert_eq!(
                    ctx.style().visuals.panel_fill,
                    Palette::for_theme(expected).paper
                );
                assert_eq!(ctx.style().visuals.dark_mode, expected == egui::Theme::Dark);
                assert_eq!(ctx.style().visuals.weak_text_color(), Palette::for_theme(expected).secondary);
            });
        }
    }
}
