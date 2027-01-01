use crate::egui::{self, Id, Ui, text::{CCursor, CCursorRange}};

/// Split spare pixels between the two insets, outside the scroll clip.
/// The editor inside must have zero vertical text and clipping margins.
pub(super) fn viewport(available: f32, row: f32, max_rows: f32) -> (f32, egui::Margin) {
    let rows = ((available - 10.) / row).floor().clamp(2., max_rows.max(2.));
    let height = rows * row;
    let inset = ((available - height) * 0.5).clamp(5., 10.).floor() as i8;
    (height, egui::Margin::symmetric(7, inset))
}

// Parsers count physical lines (including blank ones). TextEdit counts Unicode
// characters, independently of soft wrapping and the platform's line endings.
pub(super) fn line_selection(text: &str, number: usize) -> Option<CCursorRange> {
    let mut start = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index + 1 == number {
            let content = line.strip_suffix("\r\n").or_else(|| line.strip_suffix('\n')).unwrap_or(line);
            return Some(CCursorRange::two(
                CCursor::new(start),
                CCursor::new(start + content.chars().count()),
            ));
        }
        start += line.chars().count();
    }
    None
}

pub(super) fn select(ui: &Ui, id: Id, range: CCursorRange) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(range));
    state.store(ui.ctx(), id);
}

pub(super) fn reveal(ui: &Ui, output: &egui::text_edit::TextEditOutput, range: CCursorRange) {
    // A wrap boundary can describe either the end of a blank row or the
    // beginning of the first selected glyph. Measure the selected side.
    let [mut first, mut last] = range.sorted_cursors();
    first.prefer_next_row = true;
    last.prefer_next_row = false;
    let start = output.galley.pos_from_cursor(first);
    let mut target = start.union(output.galley.pos_from_cursor(last));
    let viewport = ui.clip_rect().height();
    // Put whole neighbouring rows above a short selection. A selection
    // taller than the viewport should start at its first visible character.
    let rows_before = ((viewport - target.height()).max(0.) * 0.5 / start.height()).floor();
    target.min.y -= rows_before * start.height();
    target.max.y = target.min.y + viewport;
    ui.scroll_to_rect_animation(
        target.translate(output.galley_pos.to_vec2()),
        Some(egui::Align::Center),
        egui::style::ScrollAnimation::none(),
    );
}
