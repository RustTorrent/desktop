//! Look up clipboard identities locally. The search editor, its undo history
//! and accessibility clients should receive only the hash part of a magnet.
use super::*;
use crate::imports::{MAX_LINK_PASTE_BYTES, parse_magnet};
use egui::accesskit::{Action, ActionData, NodeId};
use egui::{Event, Id, ImeEvent, Modifiers};

fn lookup_text(text: &str) -> Result<Option<String>, String> {
    if text.len() > MAX_LINK_PASTE_BYTES {
        return Err(tf("Pega bloques de hasta {0} KiB.", &[&(MAX_LINK_PASTE_BYTES / 1024)]));
    }
    let links = text.as_bytes().windows(7).any(|s| s.eq_ignore_ascii_case(b"magnet:"));
    if !links && !(text.split_whitespace().take(2).count() == 2 && text.split_whitespace().all(full_hash)) {
        return Ok(None);
    }
    let mut seen = HashSet::new();
    let mut output = String::new();
    let lines = text.replace("\r\n", "\n");
    for (i, line) in lines.split(['\n', '\r']).enumerate() {
        let line = line.trim();
        if line.is_empty() { continue; }
        let mut add = |hash: String| {
            if seen.insert(hash.clone()) {
                if !output.is_empty() { output.push(' '); }
                output.push_str(&hash);
            }
        };
        if line.split_whitespace().all(full_hash) {
            for id in line.split_whitespace() { add(id.to_ascii_lowercase()); }
        } else {
            let (_, id) = parse_magnet(line).map_err(|issue| issue.line_message(i + 1))?;
            add(id.as_string());
        }
    }
    Ok(Some(output))
}

fn setter(event: &Event, id: Id) -> Option<&str> {
    if let Event::AccessKitActionRequest(request) = event
        && request.target == NodeId(id.value()) && request.action == Action::SetValue
        && let Some(ActionData::Value(text)) = &request.data
    {
        return Some(text);
    }
    None
}

pub(in crate::library_ui) fn field(ui: &mut Ui, id: Id, text: &mut String, width: f32) -> bool {
    let focused = ui.memory(|m| m.has_focus(id));
    let enabled = ui.is_enabled();
    let mut rejected = None;
    let mut changed = false;
    // Intercept only this editor's events, before single-line TextEdit merges
    // separate links. Never read the system clipboard or another pane's paste.
    let restore = ui.input_mut(|input| {
        let mut replacements = Vec::new();
        let mut position = 0;
        input.events.retain_mut(|event| {
            if let Some(value) = setter(event, id) {
                if enabled {
                    match lookup_text(value) {
                        Ok(clean) => {
                            let value = clean.unwrap_or_else(|| value.replace(['\r', '\n'], " "));
                            if focused {
                                replacements.push((position, value));
                            } else {
                                changed |= *text != value;
                                *text = value;
                            }
                            rejected = None;
                        }
                        Err(error) => rejected = Some(error),
                    }
                }
                return false;
            }
            if focused && enabled
                && let Event::Paste(data) | Event::Text(data) | Event::Ime(ImeEvent::Commit(data)) = event
            {
                match lookup_text(data) {
                    Ok(Some(clean)) => *data = clean,
                    Ok(None) => {}
                    Err(error) => {
                        rejected = Some(error);
                        return false;
                    }
                }
                rejected = None;
            }
            position += 1;
            true
        });
        if replacements.is_empty() { return None; }
        // Keep SetValue in order with typing and paste, without exposing the
        // select-all command to the table's own multi-selection shortcuts.
        let original = input.events.clone();
        for (index, value) in replacements.into_iter().rev() {
            let key = |key, modifiers| Event::Key {
                key, physical_key: None, pressed: true, modifiers, repeat: false,
            };
            let edit = if value.is_empty() { key(Key::Backspace, Modifiers::NONE) } else { Event::Paste(value) };
            input.events.splice(index..index, [key(Key::A, Modifiers::COMMAND), edit]);
        }
        Some(original)
    });
    let edit = search_field(ui, id, text, width, tr("Buscar transferencia"));
    if let Some(events) = restore { ui.input_mut(|i| i.events = events); }
    ui.ctx().accesskit_node_builder(id, |node| {
        if enabled { node.add_action(Action::SetValue); }
    });
    changed |= edit.changed();
    let notice = id.with("rejected-paste");
    let now = Instant::now();
    let clear = changed || !edit.has_focus();
    let error = ui.data_mut(|data| {
        if let Some(error) = rejected {
            data.insert_temp(notice, (now + Duration::from_secs(4), error));
        } else if clear {
            data.remove::<(Instant, String)>(notice);
        }
        data.get_temp::<(Instant, String)>(notice).filter(|(until, _)| *until > now)
    });
    if let Some((until, error)) = error {
        ui.ctx().request_repaint_after(until - now);
        ui.ctx().accesskit_node_builder(id, |node| node.set_description(error.as_str()));
        edit.show_tooltip_text(error);
    } else {
        let hint = [
            tr("Buscar transferencia (F3)"),
            tr("Pega hashes o enlaces magnet para buscar sin añadir transferencias."),
            tr("Flecha abajo para ir al primer resultado"),
        ].join("\n");
        let _ = file_search_hint(edit, &hint);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incompatible_editions_explain_the_line_without_returning_partial_search_terms() {
        let v2 = format!("magnet:?xt=urn:btmh:1220{}&dn=private", "ab".repeat(32));
        let id = "1".repeat(40);
        let error = lookup_text(&format!("{id}\r\n\r\n{v2}")).unwrap_err();
        assert_eq!(error, crate::imports::MagnetIssue::V2Only.line_message(3));
        let hybrid = format!("{v2}&xt=urn:btih:{id}");
        assert_eq!(lookup_text(&format!("{id}\n{hybrid}")).unwrap(), Some(id));
    }

    #[test]
    fn a_magnet_batch_contains_only_distinct_canonical_ids() {
        let a = "ab".repeat(20);
        let b = "0".repeat(40);
        let link = format!("MAGNET:?xt=urn:btih:{}&tr=https://private.test/secret&dn=Test name", a.to_uppercase());
        let base32 = format!("magnet:?xt=urn:btih:{}", "A".repeat(32));
        let data = format!("\r\n{link}\r\n{base32}\n{a}\n{b}\n");
        assert_eq!(lookup_text(&data).unwrap(), Some(format!("{a} {b}")));
        assert_eq!(lookup_text(&format!("{b}\t{a}\r\n{b}")).unwrap(), Some(format!("{b} {a}")));
        for input in [format!("{link}&xt=urn:btih:{b}"), format!("{a}\n{link}\nnot a link"),
                      format!("{link} {base32}"), format!("prefix {link}"), "magnet:?xt=invalid".into(),
                      "x".repeat(MAX_LINK_PASTE_BYTES + 1)] {
            let error = lookup_text(&input).unwrap_err();
            assert!(!error.contains("secret") && !error.contains("magnet:?"));
        }
        for input in ["", "大海 Épisode", "abc12345 costa", &a] {
            assert_eq!(lookup_text(input), Ok(None));
        }
    }
}
