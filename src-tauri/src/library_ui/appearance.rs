use crate::i18n::tr;
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2,
    vec2,
};

mod theme;
mod fields;
pub(crate) use fields::{ListFocus, down_from_search, file_search_hint, list_key_target, primary_button, search_field, select_search_text};
pub(super) use fields::{CONTROL_HEIGHT, align_choice_contents, choice_field, configured_menu_control, fit_choice_popup, inline_menu_anchor, menu_anchor, menu_control, primary_button_with_labels};
pub(super) use fields::search_field_with_bottom_inset;
pub(super) use theme::{Palette, ThemeChoice};
pub(super) const TEXT_BUTTON_INSET: f32 = 12.;

/// Fit a single line while keeping both the beginning and the distinguishing
/// end of a category or folder name. Measure glyphs in the caller's font.
pub(super) fn middle_ellipsis(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    if text.is_empty() || width <= 0. { return String::new(); }
    let measure = |s: &str| ui.painter().layout_no_wrap(s.to_owned(), font.clone(), ui.visuals().text_color());
    let full = measure(text);
    if full.size().x <= width { return text.to_owned(); }
    let ellipsis = measure("…").size().x;
    if ellipsis > width { return String::new(); }
    let row = &full.rows[0];
    let room = (width - ellipsis - 1.).max(0.);
    let left = row.glyphs.partition_point(|glyph| glyph.logical_rect().right() <= room * 0.5);
    let suffix_width = room - row.x_offset(left);
    let right = row.glyphs.partition_point(|glyph| glyph.pos.x < row.size.x - suffix_width);
    row.glyphs[..left].iter().map(|glyph| glyph.chr).chain(std::iter::once('…'))
        .chain(row.glyphs[right..].iter().map(|glyph| glyph.chr)).collect()
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Appearance,
    Connection,
    Library,
    Drive,
    Download,
    Check,
    Warning,
    Tag,
    Plus,
    Open,
    Magnet,
    Create,
    Pause,
    Queue,
    Reorder,
    Resume,
    Retry,
    Undo,
    Redo,
    Remove,
    Settings,
    Folder,
    Document,
    Edit,
    Primary,
    Files,
    Details,
    Verify,
    Pieces,
    Peers,
    Copy,
    Hash,
    Speed,
    MoveFolder,
    First,
    Last,
    Video,
    Audio,
    Image,
    Archive,
    Up,
    Down,
    Detach,
    Dock,
    Chevron,
    ChevronBack,
    Close,
    Share,
    Bookmark,
    Bell,
    Search,
    FindFiles,
    Play,
}

pub(super) fn file_icon(path: &str) -> Icon {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "7z" | "bz2" | "gz" | "rar" | "tar" | "tgz" | "xz" | "zip" | "zst" => Icon::Archive,
        "hevc" | "265" | "h265" | "avc" | "264" => Icon::Video,
        "ape" => Icon::Audio,
        _ => match mime_guess::from_ext(&extension).first_raw() {
            Some(mime) if mime.starts_with("video/") => Icon::Video,
            Some(mime) if mime.starts_with("audio/") => Icon::Audio,
            Some(mime) if mime.starts_with("image/") => Icon::Image,
            _ => Icon::Document,
        },
    }
}

pub(super) fn icon(ui: &Ui, rect: Rect, kind: Icon, color: Color32) {
    let c = rect.center();
    let p = |x: f32, y: f32| pos2(c.x + x, c.y + y);
    let s = Stroke::new(1.55, color);
    let painter = ui.painter();
    let path = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|(x, y)| p(*x, *y)).collect(),
            s,
        ));
    };
    match kind {
        Icon::Copy => {
            path(&[(-3., 3.), (-6., 3.), (-6., -6.), (2., -6.), (2., -3.)]);
            painter.rect_stroke(Rect::from_two_pos(p(-2., -2.), p(6., 6.)), 1.5, s, egui::StrokeKind::Middle);
        }
        Icon::Hash => {
            for n in [-2.6, 2.6] {
                path(&[(-6., n), (6., n)]);
                path(&[(n + 1., -6.), (n - 1., 6.)]);
            }
        }
        Icon::Files => {
            for y in [-4., 3.] {
                path(&[(-7., y), (-5.5, y + 1.5), (-2., y - 2.)]);
                path(&[(0., y), (7., y)]);
            }
        }
        Icon::Details => {
            painter.rect_stroke(Rect::from_two_pos(p(-7., -6.), p(7., 6.)), 1.5, s, egui::StrokeKind::Middle);
            path(&[(-7., 1.), (7., 1.)]);
            path(&[(-2., 1.), (-2., 6.)]);
        }
        Icon::Verify => {
            painter.circle_stroke(c, 6.5, s);
            path(&[(-3.5, 0.), (-1., 2.5), (3.5, -2.5)]);
        }
        Icon::Peers => {
            painter.circle_stroke(p(-2., -3.), 2.6, s);
            path(&[(-7., 6.), (-7., 4.), (-5., 2.), (1., 2.), (3., 4.), (3., 6.)]);
            path(&[(3., -5.), (5., -4.), (5., -2.), (3., -1.)]);
            path(&[(5., 2.), (7., 4.), (7., 6.)]);
        }
        Icon::Pieces => {
            for x in [-4., 3.5] {
                for y in [-4., 3.5] {
                    let tile = Rect::from_center_size(p(x, y), Vec2::splat(5.));
                    if x < 0. && y < 0. {
                        painter.rect_filled(tile, 1., color);
                    } else {
                        painter.rect_stroke(tile, 1., s, egui::StrokeKind::Middle);
                    }
                }
            }
        }
        Icon::Speed => {
            path(&[(-6., 4.), (-7., 1.), (-6., -2.), (-4., -4.), (0., -5.), (4., -4.), (6., -2.), (7., 1.), (6., 4.)]);
            path(&[(0., 2.), (3.5, -2.)]);
            painter.circle_filled(p(0., 2.), 1.6, color);
        }
        Icon::MoveFolder => {
            path(&[(0., 5.), (-7., 5.), (-7., -6.), (-2., -6.), (0., -4.), (6., -4.), (6., -2.)]);
            path(&[(-2., 2.), (7., 2.)]);
            path(&[(3.5, -1.5), (7., 2.), (3.5, 5.5)]);
        }
        Icon::First | Icon::Last => {
            let d = if matches!(kind, Icon::First) { 1. } else { -1. };
            path(&[(-6., -6. * d), (6., -6. * d)]);
            path(&[(-4., 1. * d), (0., -3. * d), (4., 1. * d)]);
            path(&[(0., -3. * d), (0., 6. * d)]);
        }
        Icon::Bookmark => {
            path(&[(-4.5, -6.), (4.5, -6.), (4.5, 6.), (0., 3.), (-4.5, 6.), (-4.5, -6.)]);
        }
        Icon::Appearance => {
            painter.circle_stroke(c, 6., s);
            path(&[(0., -5.), (0., 5.)]);
            for y in [-3.5, 0., 3.5] {
                path(&[(1., y), (if y == 0. { 5. } else { 4. }, y)]);
            }
        }
        Icon::Connection => {
            path(&[(-5., 3.), (-5., -4.), (5., -4.), (5., 3.)]);
            for x in [-5., 5.] {
                painter.rect_stroke(
                    Rect::from_center_size(p(x, 4.5), vec2(5., 3.5)),
                    1.,
                    s,
                    egui::StrokeKind::Middle,
                );
            }
        }
        Icon::Bell => {
            path(&[(-6., 4.), (-4.5, 1.5), (-4.5, -2.), (-3.5, -4.5), (0., -6.), (3.5, -4.5), (4.5, -2.), (4.5, 1.5), (6., 4.), (-6., 4.)]);
            path(&[(-2., 6.), (0., 7.), (2., 6.)]);
        }
        Icon::Library => {
            for y in [-4.5, 0., 4.5] {
                painter.circle_filled(p(-5.5, y), 1.1, color);
                path(&[(-2.5, y), (6., y)]);
            }
        }
        Icon::Download => {
            path(&[(0., -6.), (0., 3.5)]);
            path(&[(-4., 0.), (0., 4.), (4., 0.)]);
            path(&[(-6., 4.), (-6., 6.), (6., 6.), (6., 4.)]);
        }
        Icon::Queue => {
            painter.circle_stroke(c, 6., s);
            path(&[(0., -3.5), (0., 0.), (3., 1.5)]);
        }
        Icon::Reorder => {
            for y in [-4.5, 0., 4.5] {
                path(&[(-7., y), (-0.5, y)]);
            }
            path(&[(4., -6.), (4., 6.)]);
            for sign in [-1., 1.] {
                path(&[(1., 3. * sign), (4., 6. * sign), (7., 3. * sign)]);
            }
        }
        Icon::Check => path(&[(-6., 0.), (-2., 4.), (6., -5.)]),
        Icon::Drive => {
            path(&[(-7., 0.), (-4.5, -5.5), (4.5, -5.5), (7., 0.)]);
            painter.rect_stroke(Rect::from_two_pos(p(-7., 0.), p(7., 5.5)), 1.5, s, egui::StrokeKind::Middle);
            painter.circle_filled(p(4., 2.8), 0.9, color);
        }
        Icon::Warning => {
            path(&[(0., -6.5), (6.5, 5.5), (-6.5, 5.5), (0., -6.5)]);
            path(&[(0., -2.5), (0., 1.)]);
            painter.circle_filled(p(0., 3.2), 0.9, color);
        }
        Icon::Tag => {
            path(&[
                (-6., -5.),
                (0., -5.),
                (6.5, 1.5),
                (1.5, 6.5),
                (-6., -1.),
                (-6., -5.),
            ]);
            painter.circle_filled(p(-2.7, -2.1), 1., color);
        }
        Icon::Plus => {
            path(&[(-5., 0.), (5., 0.)]);
            path(&[(0., -5.), (0., 5.)]);
        }
        Icon::Open => {
            path(&[
                (-7., 5.),
                (-7., -5.),
                (-2., -5.),
                (0., -3.),
                (6., -3.),
                (6., 0.),
            ]);
            path(&[(-7., 5.), (-4., -1.), (8., -1.), (5., 5.), (-7., 5.)]);
        }
        Icon::Folder => {
            path(&[
                (-7., -1.5),
                (-7., -5.),
                (-2., -5.),
                (0., -3.),
                (6., -3.),
                (6., -1.5),
            ]);
            let front = Rect::from_two_pos(p(-7., -1.5), p(7., 5.5));
            painter.rect_filled(front, 1.5, color.gamma_multiply(0.2));
            painter.rect_stroke(front, 1.5, s, egui::StrokeKind::Middle);
        }
        Icon::Document | Icon::Archive => {
            path(&[
                (-5., -7.),
                (1.5, -7.),
                (5., -3.5),
                (5., 7.),
                (-5., 7.),
                (-5., -7.),
            ]);
            path(&[(1., -6.5), (1., -3.), (4.5, -3.)]);
            if matches!(kind, Icon::Archive) {
                for y in [-4., -1., 2.] {
                    path(&[(-2.5, y), (-1., y)]);
                }
            } else {
                path(&[(-2.5, 1.), (2.5, 1.)]);
                path(&[(-2.5, 4.), (1., 4.)]);
            }
        }
        Icon::Video | Icon::Image => {
            let frame = Rect::from_two_pos(p(-7., -5.5), p(7., 5.5));
            painter.rect_stroke(frame, 1.5, s, egui::StrokeKind::Middle);
            if matches!(kind, Icon::Video) {
                painter.add(egui::Shape::convex_polygon(
                    vec![p(-1.5, -3.), p(3., 0.), p(-1.5, 3.)],
                    color,
                    Stroke::NONE,
                ));
            } else {
                painter.circle_filled(p(2.5, -2.), 1.2, color);
                path(&[(-6.5, 3.5), (-2.5, -0.5), (2., 4.), (4., 2.), (6.5, 4.5)]);
            }
        }
        Icon::Audio => {
            path(&[(-3., 4.), (-3., -4.), (5.5, -6.), (5.5, 2.)]);
            path(&[(-3., -1.), (5.5, -3.)]);
            painter.circle_filled(p(-4.5, 4.), 2.45, color);
            painter.circle_filled(p(4., 2.), 2.45, color);
        }
        Icon::Edit => {
            path(&[(-6., 6.), (-5., 2.), (3.5, -6.5), (6.5, -3.5), (-2., 5.), (-6., 6.)]);
            path(&[(1., -4.), (4., -1.)]);
        }
        Icon::Primary => {
            path(&[(0., -7.), (2.2, -2.4), (7., -1.8), (3.5, 1.8), (4.4, 6.5),
                (0., 4.), (-4.4, 6.5), (-3.5, 1.8), (-7., -1.8), (-2.2, -2.4), (0., -7.)]);
        }
        Icon::Up | Icon::Down => {
            let y = if matches!(kind, Icon::Up) { 1. } else { -1. };
            path(&[(-5., -0.5 * y), (0., -5.5 * y), (5., -0.5 * y)]);
            path(&[(0., -5.5 * y), (0., 6. * y)]);
        }
        Icon::Undo | Icon::Redo => {
            let side = if matches!(kind, Icon::Undo) { 1. } else { -1. };
            path(&[(-2.5 * side, -6.), (-6. * side, -2.5), (-2.5 * side, 1.)]);
            path(&[(-5.5 * side, -2.5), (2.5 * side, -2.5), (4.5 * side, -2.),
                   (5.8 * side, -0.5), (6. * side, 1.5), (5.5 * side, 3.2),
                   (4. * side, 4.5), (2. * side, 5.), (-1.5 * side, 5.)]);
        }
        Icon::Retry => {
            path(&[(5., -2.), (3., -4.5), (0., -5.5), (-3.5, -4.5), (-5.5, -1.5), (-5.5, 2.), (-3., 5.), (0., 6.), (3.5, 5.), (5., 3.)]);
            path(&[(1., -2.), (5.5, -2.), (5.5, -6.5)]);
        }
        Icon::Detach => {
            path(&[(-1., -4.), (-5.5, -4.), (-5.5, 5.), (4.5, 5.), (4.5, 1.)]);
            path(&[(-0.5, 0.5), (5.5, -5.5), (0.7, -5.5)]);
            path(&[(5.5, -5.5), (5.5, -0.8)]);
        }
        Icon::Dock => {
            path(&[(-1., -4.), (-5.5, -4.), (-5.5, 5.), (4.5, 5.), (4.5, 1.)]);
            path(&[(5.8, -5.8), (-0.8, 0.8), (-0.8, -3.2)]);
            path(&[(-0.8, 0.8), (3.2, 0.8)]);
        }
        Icon::Chevron => path(&[(-2., -4.), (2., 0.), (-2., 4.)]),
        Icon::ChevronBack => path(&[(2., -4.), (-2., 0.), (2., 4.)]),
        Icon::Close => {
            path(&[(-4.5, -4.5), (4.5, 4.5)]);
            path(&[(4.5, -4.5), (-4.5, 4.5)]);
        }
        Icon::Create => {
            path(&[(0., 7.), (-6., 7.), (-6., -7.), (1., -7.), (5., -3.), (5., 0.)]);
            path(&[(0., -7.), (0., -2.), (5., -2.)]);
            path(&[(4., 1.), (4., 7.)]);
            path(&[(1., 4.), (7., 4.)]);
        }
        Icon::Magnet => {
            path(&[
                (-6., -6.),
                (-6., 0.),
                (-5., 3.5),
                (-2.5, 6.),
                (2.5, 6.),
                (5., 3.5),
                (6., 0.),
                (6., -6.),
                (2.5, -6.),
                (2.5, 0.),
                (1., 2.),
                (-1., 2.),
                (-2.5, 0.),
                (-2.5, -6.),
                (-6., -6.),
            ]);
            path(&[(-6., -3.5), (-2.5, -3.5)]);
            path(&[(2.5, -3.5), (6., -3.5)]);
        }
        Icon::Pause => {
            for x in [-3.5, 2.] {
                painter.rect_filled(Rect::from_min_size(p(x, -6.), vec2(2.5, 12.)), 0., color);
            }
        }
        Icon::Resume | Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(-4., -6.), p(6., 0.), p(-4., 6.)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Remove => {
            path(&[(-5., -3.), (-4., 6.), (4., 6.), (5., -3.)]);
            path(&[(-7., -4.), (7., -4.)]);
            path(&[(-2.5, -5.), (-2., -6.), (2., -6.), (2.5, -5.)]);
        }
        Icon::Settings => {
            for (y, x) in [(-4., -2.), (4., 3.)] {
                path(&[(-7., y), (x - 2., y)]);
                path(&[(x + 2., y), (7., y)]);
                painter.circle_stroke(p(x, y), 2.2, s);
            }
        }
        Icon::Share => {
            path(&[(-3., -1.), (3., -4.)]);
            path(&[(-3., 1.), (3., 4.)]);
            for (x, y) in [(-5., 0.), (5., -5.), (5., 5.)] {
                painter.circle_stroke(p(x, y), 2.25, s);
            }
        }
        Icon::FindFiles => {
            path(&[(-2., 6.), (-6., 6.), (-6., -7.), (1., -7.), (5., -3.), (5., -2.)]);
            path(&[(0., -7.), (0., -3.), (5., -3.)]);
            painter.circle_stroke(p(1.5, 2.), 3., s);
            path(&[(3.7, 4.2), (6.5, 7.)]);
        }
        Icon::Search => {
            painter.circle_stroke(p(-1.5, -1.5), 4.5, s);
            path(&[(2., 2.), (6.5, 6.5)]);
        }
    }
}

pub(super) fn tool_width(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(14.), ui.visuals().text_color()).size().x + 40.
}

pub(super) fn tool(ui: &mut Ui, kind: Icon, label: &str, primary: bool, enabled: bool) -> Response {
    toolbar_button(ui, kind, label, primary, enabled, ToolLabel::Action)
}

const MENU_ARROW_WIDTH: f32 = 16.;

pub(super) fn order_width(ui: &Ui) -> f32 {
    tool_width(ui, tr("Orden de descarga")) + MENU_ARROW_WIDTH
}

pub(super) fn order_button(ui: &mut Ui, expanded_label: bool) -> Response {
    let style = if expanded_label { ToolLabel::Menu } else { ToolLabel::Icon };
    toolbar_button(ui, Icon::Reorder, tr("Orden de descarga"), false, true, style)
}

enum ToolLabel { Action, Menu, Icon }

fn toolbar_button(ui: &mut Ui, kind: Icon, label: &str, primary: bool, enabled: bool, style: ToolLabel) -> Response {
    let colors = Palette::of(ui);
    let enabled = enabled && ui.is_enabled();
    let font = FontId::proportional(14.);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let width = match style {
        ToolLabel::Action => tool_width(ui, label),
        ToolLabel::Menu => tool_width(ui, label) + MENU_ARROW_WIDTH,
        ToolLabel::Icon => CONTROL_HEIGHT,
    };
    let (rect, r) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let color = if !enabled {
        colors.secondary
    } else if primary {
        colors.on_accent
    } else {
        colors.ink
    };
    let fill = if primary && !enabled {
        colors.toolbar
    } else if primary {
        if r.hovered() {
            colors.accent_hover
        } else {
            colors.action
        }
    } else if enabled && (r.hovered() || r.has_focus()
        || (!matches!(style, ToolLabel::Action) && egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&r)))) {
        colors.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3., fill);
    if r.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.),
            3.,
            Stroke::new(
                1.2,
                if primary {
                    colors.on_accent
                } else {
                    colors.oxide
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    if matches!(style, ToolLabel::Icon) {
        icon(ui, rect, kind, color);
    } else {
        let y = rect.center().y;
        icon(ui, Rect::from_center_size(pos2(rect.left() + 15., y), Vec2::splat(18.)), kind, color);
        ui.painter().text(pos2(rect.left() + 29., y), Align2::LEFT_CENTER, label, font, color);
        if matches!(style, ToolLabel::Menu) {
            let x = rect.right() - 12.;
            ui.painter().add(egui::Shape::line(
                vec![pos2(x - 3.5, y - 1.5), pos2(x, y + 2.), pos2(x + 3.5, y - 1.5)],
                Stroke::new(1.4, color),
            ));
        }
    }
    if enabled {
        r.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        r
    }
}

pub(super) fn tab_label(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let colors = Palette::of(ui);
    let font = FontId::proportional(13.);
    let color = if selected {
        colors.oxide
    } else {
        colors.secondary
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 18., 27.), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    if response.hovered() {
        ui.painter()
            .rect_filled(rect.shrink2(vec2(0., 2.)), 3., colors.toolbar);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.),
            3.,
            Stroke::new(1., colors.oxide),
            egui::StrokeKind::Inside,
        );
    }
    if selected {
        let line = Rect::from_min_max(
            pos2(rect.left() + 6., rect.bottom() - 2.),
            pos2(rect.right() - 6., rect.bottom()),
        );
        ui.painter().rect_filled(line, 1., colors.oxide);
    }
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, color);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub(super) fn cell(
    ui: &Ui,
    rect: Rect,
    text: &str,
    color: Color32,
    size: f32,
    right: bool,
) -> Rect {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(size),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 16.).max(0.));
    let galley = painter.layout_job(job);
    let x = if right {
        rect.right() - galley.size().x - 8.
    } else {
        rect.left() + 8.
    };
    let origin = Pos2::new(x, rect.center().y - galley.size().y * 0.5);
    let bounds = Rect::from_min_size(origin, galley.size());
    painter.galley(origin, galley, color);
    bounds
}

pub(crate) fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for (i, u) in ["B", "KiB", "MiB", "GiB", "TiB"].iter().enumerate() {
        if value < 1024. || i == 4 {
            return if i == 0 {
                format!("{n} {}", tr(u))
            } else {
                format!(
                    "{} {}",
                    crate::i18n::decimal(format_args!("{value:.1}")),
                    tr(u)
                )
            };
        }
        value /= 1024.;
    }
    unreachable!()
}

pub(super) fn disk_usage(count: usize, size: u64) -> String {
    crate::i18n::tf(
        if count == 1 { "{0} archivo en disco · {1}" } else { "{0} archivos en disco · {1}" },
        &[&count, &bytes(size)],
    )
}

pub(super) fn status(r: &crate::engine::TorrentRow) -> &'static str {
    match r.state {
        "queued" => tr("En cola"),
        "paused" if r.needs_space_review => tr("En pausa por espacio"),
        "paused" => tr("En pausa"),
        "checking" => tr("Verificando"),
        "error" => tr("Error"),
        "complete" if r.upload_bps > 0 => tr("Compartiendo"),
        "complete" => tr("Completada"),
        "downloading" if r.download_bps > 0 => tr("Descargando"),
        "downloading" if r.peers > 0 => tr("Esperando datos"),
        "downloading" => tr("Esperando pares"),
        _ => tr("Preparando"),
    }
}

pub(super) fn playable(file: &crate::engine::FileRow) -> bool {
    file.available_for_playback()
}

pub(super) fn progress_label(done: u64, total: u64, empty_complete: bool) -> String {
    let value = if total == 0 {
        if empty_complete { 100 } else { 0 }
    } else {
        (u128::from(done.min(total)) * 100 / u128::from(total)) as u64
    };
    if done > 0 && value == 0 && total > 0 {
        crate::i18n::percent("<1")
    } else {
        crate::i18n::percent(value)
    }
}

pub(super) fn remaining(row: &crate::engine::TorrentRow) -> Option<u64> {
    if row.state != "downloading" || row.download_bps == 0 || !row.progress_available {
        return None;
    }
    Some(
        row.total_bytes
            .saturating_sub(row.progress_bytes)
            .div_ceil(row.download_bps),
    )
}
