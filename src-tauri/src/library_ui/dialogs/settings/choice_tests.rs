use super::{choice_row, egui, setting_option};
use egui::{CentralPanel, Context, Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Response, vec2};

fn frame(ctx: &Context, draft: &mut u8, events: Vec<Event>) -> (Response, Response) {
    let mut controls = None;
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 460.))),
            events,
            ..Default::default()
        },
        |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let search = ui.text_edit_singleline(&mut String::new());
                let field = choice_row(ui, "Seek", &draft.to_string(), false, |ui| {
                    for step in [10, 15, 30] {
                        setting_option(ui, draft, step, step.to_string());
                    }
                });
                controls = Some((search, field));
            });
        },
    );
    controls.unwrap()
}

fn press(key: Key) -> Vec<Event> {
    [true, false].map(|pressed| Event::Key {
        key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE,
    }).into()
}

fn open(ctx: &Context, draft: &mut u8, field: Id) {
    frame(ctx, draft, press(Key::Enter));
    assert!(egui::ComboBox::is_open(ctx, field));
    frame(ctx, draft, vec![]);
}

#[test]
fn escape_restores_the_selector_for_enter_and_clicking_another_field_leaves_it_focused() {
    let ctx = Context::default();
    let mut draft = 15;
    let (search, selector) = frame(&ctx, &mut draft, vec![]);
    selector.request_focus();
    open(&ctx, &mut draft, selector.id);
    frame(&ctx, &mut draft, press(Key::Escape));
    assert!(!egui::ComboBox::is_open(&ctx, selector.id));
    assert!(selector.has_focus());
    assert_eq!(draft, 15);
    open(&ctx, &mut draft, selector.id);

    let pos = search.rect.center();
    for pressed in [true, false] {
        frame(&ctx, &mut draft, vec![
            Event::PointerMoved(pos),
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
        ]);
    }
    assert!(!egui::ComboBox::is_open(&ctx, selector.id));
    assert!(search.has_focus());
    assert_eq!(draft, 15);
}

#[test]
fn speed_fields_keep_the_selected_profiles_values_when_the_window_reflows() {
    use crate::bandwidth::{Bandwidth, BandwidthStatus};
    use crate::i18n::tr;
    use egui::accesskit::{Action, ActionData, ActionRequest};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut limits = Bandwidth { alternative: true, download_kib: 99, alternative_download_kib: 512, ..Default::default() };
    let live = BandwidthStatus { settings: limits, alternative: true, next: None, temporary: None };
    let mut times = super::schedule::TimeFields::new(limits);
    let mut incoming = false;
    let mut render = |width, events| {
        let out = ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 640.))),
            events, ..Default::default()
        }, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                super::connection(ui, &mut limits, &mut times, live, &mut incoming, false, None);
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        let field = |key| tree.nodes.iter().find(|(_, n)| n.label() == Some(tr(key))).unwrap();
        let (id, down) = field("Bajada");
        (*id, down.numeric_value(), down.bounds().unwrap(), field("Perfil de velocidad").1.bounds().unwrap())
    };
    let (id, value, download, profile) = render(520., vec![]);
    assert_eq!(value, Some(512.));
    assert_eq!(download.y0, profile.y0);
    assert!(profile.x1 + 8. <= download.x0);
    render(520., vec![Event::AccessKitActionRequest(ActionRequest {
        target: id, action: Action::SetValue, data: Some(ActionData::NumericValue(768.)),
    })]);
    let (_, value, download, profile) = render(280., vec![]);
    assert_eq!(value, Some(768.));
    assert!(profile.y1 < download.y0);
    assert_eq!(limits.download_kib, 99);
}

#[test]
fn temporary_profile_expiry_does_not_retarget_an_open_rate_field() {
    use crate::bandwidth::{Bandwidth, BandwidthStatus, TemporaryProfile};
    use egui::accesskit::{Action, ActionData, ActionRequest};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut limits = Bandwidth { download_kib: 96, alternative_download_kib: 12, ..Default::default() };
    let saved = limits;
    let mut times = super::schedule::TimeFields::new(saved);
    times.edit_limits_only = true;
    times.edit_alternative = true;
    let mut render = |temporary: Option<TemporaryProfile>, events| {
        let live = BandwidthStatus { settings: saved, alternative: temporary.is_some(), next: None, temporary };
        let out = ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 640.))),
            events, ..Default::default()
        }, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                super::connection(ui, &mut limits, &mut times, live, &mut false, false, None);
            });
        });
        let tree = out.platform_output.accesskit_update.unwrap();
        let (id, down) = tree.nodes.iter().find(|(_, n)| n.label() == Some(crate::i18n::tr("Bajada"))).unwrap();
        (*id, down.numeric_value())
    };
    let timer = TemporaryProfile { alternative: true, until: chrono::Utc::now() + chrono::TimeDelta::hours(1) };
    let (id, value) = render(Some(timer), vec![]);
    assert_eq!(value, Some(12.));
    render(None, vec![Event::AccessKitActionRequest(ActionRequest {
        target: id, action: Action::SetValue, data: Some(ActionData::NumericValue(64.)),
    })]);
    assert_eq!(render(None, vec![]), (id, Some(64.)));
    assert_eq!(limits.download_kib, saved.download_kib);
    assert_eq!(limits.alternative_download_kib, 64);
    assert!(!limits.alternative);
}

#[test]
fn incoming_change_reveals_the_full_reflowed_row_at_the_bottom_of_a_compact_view() {
    use crate::bandwidth::{Bandwidth, BandwidthStatus};
    use egui::accesskit::{Action, ActionRequest};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut limits = Bandwidth::default();
    let live = BandwidthStatus { settings: limits, alternative: false, next: None, temporary: None };
    let mut times = super::schedule::TimeFields::new(limits);
    let mut incoming = false;
    let label = crate::i18n::tr("Aceptar conexiones entrantes y usar DHT");
    let mut render = |time, width, height, events| {
        let mut viewport = Rect::NOTHING;
        let mut offset = 0.;
        let output = ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 580.))),
            time: Some(time), events, ..Default::default()
        }, |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let panel = egui::ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show(ui, |ui| {
                    super::connection(ui, &mut limits, &mut times, live, &mut incoming, false, None);
                });
                viewport = panel.inner_rect;
                offset = panel.state.offset.y;
            });
        });
        let tree = output.platform_output.accesskit_update.unwrap();
        let (id, node) = tree.nodes.iter().find(|(_, n)| n.label() == Some(label)).unwrap();
        (*id, node.bounds().unwrap(), viewport, offset)
    };
    let (id, original, viewport, _) = render(0., 520., 500., vec![]);
    let height = original.y1 as f32 - viewport.top() + 2.;
    render(0.10, 520., height, vec![]);
    let click = |id| Event::AccessKitActionRequest(ActionRequest { target: id, action: Action::Click, data: None });
    render(0.20, 520., height, vec![click(id)]);
    // The next layout measures the new caption and starts the scroll animation.
    render(0.22, 305., height, vec![]);
    render(0.24, 305., height, vec![]);
    // ScrollArea commits the final offset before the next frame paints it.
    render(1.00, 305., height, vec![]);
    let (id, row, viewport, offset) = render(1.02, 305., height, vec![]);
    assert!(offset > 0. && row.height() > original.height());
    assert!(row.y0 >= f64::from(viewport.top()) && row.y1 <= f64::from(viewport.bottom() + 1.),
        "row {row:?}, viewport {viewport:?}, scroll offset {offset}");
    render(1.10, 520., 500., vec![click(id)]);
    render(1.12, 520., 500., vec![]);
    assert_eq!(render(2.00, 520., 500., vec![]).3, 0.);
}
