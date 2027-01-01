use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    ops::Range,
};

use super::{MAX_TRACKERS, comparison_key, normalize, safe_endpoint};

#[derive(Debug)]
pub(crate) struct DraftIssue {
    pub line: Option<usize>,
    pub message: String,
    pub duplicate: bool,
}

#[derive(Debug)]
pub(crate) struct DraftError {
    pub issues: Vec<DraftIssue>,
}

impl DraftError {
    fn form(message: &str) -> Self {
        Self { issues: vec![DraftIssue { line: None, message: message.to_owned(), duplicate: false }] }
    }
}

impl fmt::Display for DraftError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, issue) in self.issues.iter().enumerate() {
            if index != 0 { writeln!(formatter)?; }
            formatter.write_str(&issue.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for DraftError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftEdit {
    Add,
    One(usize),
    All,
}

pub(crate) struct TrackerEntry {
    pub id: usize,
    pub endpoint: String,
    folded_endpoint: String,
    url: String,
}

impl TrackerEntry {
    fn new(id: usize, url: String) -> Self {
        let endpoint = safe_endpoint(&url);
        Self {
            id,
            folded_endpoint: endpoint.to_lowercase(),
            endpoint,
            url,
        }
    }

    pub fn matches(&self, filter: &str) -> bool {
        let filter = filter.trim();
        filter.is_empty() || self.matches_normalized(&filter.to_lowercase())
    }

    pub fn matches_normalized(&self, filter: &str) -> bool {
        filter.is_empty() || self.folded_endpoint.contains(filter)
    }
}

const MAX_EDITS: usize = 50;
const HISTORY_BYTES: usize = 8 * 1024 * 1024;

// A move or promotion needs only its positions. Other commands exchange
// complete rows so undo preserves IDs and the exact spelling of private URLs.
enum Change {
    Move { from: usize, to: usize },
    Splice { range: Range<usize>, rows: Box<[TrackerEntry]> },
}

impl Change {
    fn heap_bytes(&self) -> usize {
        let Self::Splice { rows, .. } = self else { return 0 };
        rows.iter().map(|row| {
            size_of::<TrackerEntry>() + row.url.capacity()
                + row.endpoint.capacity() + row.folded_endpoint.capacity()
        }).sum::<usize>()
    }

    // After applying a change it describes the inverse operation. The rows
    // themselves belong to either the live list or the history, never both.
    fn apply(&mut self, entries: &mut Vec<TrackerEntry>) {
        match self {
            Self::Move { from, to } => {
                let row = entries.remove(*from);
                entries.insert(*to, row);
                std::mem::swap(from, to);
            }
            Self::Splice { range, rows } => {
                let inserted = rows.len();
                let replacement = std::mem::take(rows);
                *rows = entries.splice(range.clone(), replacement).collect();
                range.end = range.start + inserted;
            }
        }
    }
}

struct Step {
    change: Change,
    selection: Option<usize>,
    bytes: usize,
}

pub(crate) struct TrackerDraft {
    original: Vec<String>,
    entries: Vec<TrackerEntry>,
    next_id: usize,
    changed: bool,
    selection: Option<usize>,
    history: VecDeque<Step>,
    applied: usize,
    revision: u64,
}

impl TrackerDraft {
    pub fn new(original: &[String]) -> Self {
        Self {
            original: original.to_vec(),
            entries: original
                .iter()
                .cloned()
                .enumerate()
                .map(|(id, url)| TrackerEntry::new(id, url))
                .collect(),
            next_id: original.len(),
            changed: false,
            selection: None,
            history: VecDeque::new(),
            applied: 0,
            revision: 0,
        }
    }

    pub fn original(&self) -> &[String] {
        &self.original
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn set_selection(&mut self, id: Option<usize>) {
        self.selection = id.filter(|&id| self.url(id).is_some());
    }

    pub fn selection(&self) -> Option<usize> {
        self.selection
    }

    pub fn can_undo(&self) -> bool {
        self.applied > 0
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_redo(&self) -> bool {
        self.applied < self.history.len()
    }

    pub fn undo(&mut self) -> bool {
        if !self.can_undo() {
            return false;
        }
        self.applied -= 1;
        self.replay(self.applied);
        true
    }

    pub fn redo(&mut self) -> bool {
        if !self.can_redo() {
            return false;
        }
        self.replay(self.applied);
        self.applied += 1;
        true
    }

    fn replay(&mut self, index: usize) {
        let step = &mut self.history[index];
        step.change.apply(&mut self.entries);
        std::mem::swap(&mut self.selection, &mut step.selection);
        self.check_changed();
    }

    fn record(&mut self, mut change: Change) {
        // Charge the larger side so reversing a large addition cannot turn
        // a cheap undo stack into an unbounded redo stack.
        let added = change.heap_bytes();
        change.apply(&mut self.entries);
        self.history.truncate(self.applied);
        self.history.push_back(Step {
            bytes: added.max(change.heap_bytes()),
            selection: self.selection,
            change,
        });
        // Keep the most recent gesture intact even for a legacy torrent
        // whose original list exceeds the normal address and count limits.
        let mut bytes: usize = self.history.iter().map(|step| step.bytes).sum();
        while self.history.len() > MAX_EDITS || (bytes > HISTORY_BYTES && self.history.len() > 1) {
            bytes -= self.history.pop_front().unwrap().bytes;
        }
        self.applied = self.history.len();
        self.set_selection(self.selection);
        self.check_changed();
    }

    pub fn entries(&self) -> &[TrackerEntry] {
        &self.entries
    }

    pub fn url(&self, id: usize) -> Option<&str> {
        self.entries
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.url.as_str())
    }

    pub fn id_for_url(&self, url: &str) -> Option<usize> {
        self.entries.iter().find(|row| row.url == url).map(|row| row.id)
    }

    pub fn lines(&self) -> Vec<String> {
        self.entries.iter().map(|row| row.url.clone()).collect()
    }

    pub fn text(&self) -> String {
        self.entries
            .iter()
            .map(|row| row.url.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    // Keep line numbers relative to the user's input, including blank lines.
    // URL parse errors and duplicates must never echo private tracker inputs.
    fn validate<'a>(
        &self,
        text: &str,
        retained: impl Iterator<Item = &'a TrackerEntry>,
    ) -> Result<Vec<String>, DraftError> {
        let original = self.original.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut count = 0;
        for row in retained {
            seen.insert(comparison_key(&row.url));
            count += 1;
        }
        let limit = MAX_TRACKERS.max(self.original.len());
        let mut accepted = Vec::new();
        let mut issues = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let (message, duplicate) = match normalize(line, number, &original) {
                Ok(None) => continue,
                Ok(Some(url)) => {
                    let key = comparison_key(url.as_str()).into_owned();
                    if !seen.insert(Cow::Owned(key)) {
                        (format!("El tracker de la línea {number} ya está en la lista."), true)
                    } else if count == limit {
                        (format!("La línea {number} supera el límite de trackers del torrent."), false)
                    } else {
                        accepted.push(String::from(url));
                        count += 1;
                        continue;
                    }
                }
                Err(error) => (error.to_string(), false),
            };
            issues.push(DraftIssue { line: Some(number), message, duplicate });
        }
        if issues.is_empty() { Ok(accepted) } else { Err(DraftError { issues }) }
    }

    pub fn check(&self, edit: DraftEdit, text: &str) -> Result<(), DraftError> {
        match edit {
            DraftEdit::Add => self.additions(text).map(drop),
            DraftEdit::One(id) => self.replacement(id, text).map(drop),
            DraftEdit::All => self.validate(text, std::iter::empty()).map(drop),
        }
    }

    pub fn without_duplicates(&self, edit: DraftEdit, text: &str) -> Option<String> {
        if matches!(edit, DraftEdit::One(_)) {
            return None;
        }
        let error = self.check(edit, text).err()?;
        let mut repeated = error.issues.iter()
            .filter(|issue| issue.duplicate)
            .filter_map(|issue| issue.line)
            .peekable();
        repeated.peek()?;
        // Keep the user's spelling, whitespace and line endings in every surviving line.
        let mut cleaned = String::with_capacity(text.len());
        for (index, line) in text.split_inclusive('\n').enumerate() {
            if repeated.next_if_eq(&(index + 1)).is_none() {
                cleaned.push_str(line);
            }
        }
        Some(cleaned)
    }

    fn additions(&self, text: &str) -> Result<Vec<String>, DraftError> {
        let urls = self.validate(text, self.entries.iter())?;
        if urls.is_empty() {
            return Err(DraftError::form("Introduce al menos una dirección de tracker."));
        }
        Ok(urls)
    }

    pub fn add(&mut self, text: &str) -> Result<(), DraftError> {
        let urls = self.additions(text)?;
        let start = self.entries.len();
        self.replace_range(start..start, urls.into_iter());
        Ok(())
    }

    fn replace_range(&mut self, range: Range<usize>, urls: impl Iterator<Item = String>) {
        let previous: HashMap<_, _> = self.entries[range.clone()].iter()
            .map(|row| (row.url.as_str(), row.id)).collect();
        let next_id = &mut self.next_id;
        let rows = urls.map(|url| {
            let id = previous.get(url.as_str()).copied().unwrap_or_else(|| {
                let id = *next_id;
                *next_id += 1;
                id
            });
            TrackerEntry::new(id, url)
        }).collect();
        self.record(Change::Splice { range, rows });
    }

    fn replacement(&self, id: usize, text: &str) -> Result<(usize, String), DraftError> {
        let index = self
            .entries
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| DraftError::form("La fila de tracker seleccionada ya no existe."))?;
        if text.trim().lines().count() != 1 {
            return Err(DraftError::form("Introduce una sola dirección de tracker."));
        }
        let mut urls = self.validate(text, self.entries.iter().filter(|row| row.id != id))?;
        let url = urls
            .pop()
            .ok_or_else(|| DraftError::form("Introduce una sola dirección de tracker."))?;
        Ok((index, url))
    }

    pub fn edit(&mut self, id: usize, text: &str) -> Result<(), DraftError> {
        let (index, url) = self.replacement(id, text)?;
        if self.entries[index].url != url {
            self.record(Change::Splice {
                range: index..index + 1,
                rows: Box::new([TrackerEntry::new(id, url)]),
            });
        }
        Ok(())
    }

    pub fn remove(&mut self, id: usize) -> bool {
        let Some(index) = self.entries.iter().position(|row| row.id == id) else {
            return false;
        };
        self.record(Change::Splice { range: index..index + 1, rows: Box::default() });
        true
    }

    pub fn move_before(&mut self, id: usize, other_id: usize) -> bool {
        self.move_relative(id, other_id, false)
    }

    pub fn move_after(&mut self, id: usize, other_id: usize) -> bool {
        self.move_relative(id, other_id, true)
    }

    fn move_relative(&mut self, id: usize, other_id: usize, after: bool) -> bool {
        if id == other_id {
            return false;
        }
        let Some(from) = self.entries.iter().position(|row| row.id == id) else {
            return false;
        };
        let Some(anchor) = self.entries.iter().position(|row| row.id == other_id) else {
            return false;
        };
        // Removing the source shifts a later anchor left by one.
        let to = anchor - usize::from(from < anchor) + usize::from(after);
        if from == to {
            return false;
        }
        self.record(Change::Move { from, to });
        true
    }

    pub fn replace_text(&mut self, text: &str) -> Result<(), DraftError> {
        let mut urls = self.validate(text, std::iter::empty())?;
        // Keep unchanged prefixes and suffixes out of the history, even
        // when a single line was corrected through the full-text editor.
        let start = self.entries.iter().zip(&urls)
            .take_while(|(row, url)| row.url == url.as_str()).count();
        if start == self.entries.len() && start == urls.len() {
            return Ok(());
        }
        let tail = self.entries[start..].iter().rev().zip(urls[start..].iter().rev())
            .take_while(|(row, url)| row.url == url.as_str()).count();
        self.replace_range(start..self.entries.len() - tail, urls.drain(start..urls.len() - tail));
        Ok(())
    }

    fn check_changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.changed = self.entries.iter().map(|row| &row.url).ne(self.original.iter());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    fn strings(urls: &[&str]) -> Vec<String> {
        urls.iter().map(|url| (*url).to_owned()).collect()
    }

    fn ids(draft: &TrackerDraft) -> Vec<usize> {
        draft.entries().iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn undo_and_redo_restore_exact_urls_order_and_selection_across_every_list_command() -> Result<()> {
        let original = strings(&[
            "wss://archive.test/legacy",
            "https://tracker.test/announce?key=A",
            "https://tracker.test/announce?key=a",
        ]);
        let mut draft = TrackerDraft::new(&original);
        draft.set_selection(Some(1));
        draft.add("https://backup.test/a\r\n\r\nhttps://backup.test/b")?;
        draft.set_selection(Some(4));
        let edited = "https://user:pass@backup.test/a?key=%2FA+Z#part";
        draft.edit(4, edited)?;
        assert!(draft.move_before(4, 0));
        assert!(draft.move_after(4, 1));
        draft.set_selection(Some(1));
        assert!(draft.remove(1));
        draft.set_selection(Some(2));
        let replacement = format!("{}\nhttps://other.test/a\n{edited}\nhttps://backup.test/a", original[0]);
        draft.replace_text(&replacement)?;
        assert_eq!(draft.selection(), None);
        draft.set_selection(Some(5));
        assert_eq!(ids(&draft), [0, 5, 4, 3]);

        assert!(draft.undo());
        assert_eq!(ids(&draft), [0, 4, 2, 3]);
        assert_eq!(draft.selection(), Some(2));
        assert!(draft.undo());
        assert_eq!(ids(&draft), [0, 1, 4, 2, 3]);
        assert_eq!(draft.selection(), Some(1));
        assert_eq!(draft.url(1), Some(original[1].as_str()));
        assert!(draft.undo());
        assert_eq!(ids(&draft), [4, 0, 1, 2, 3]);
        assert_eq!(draft.selection(), Some(4));
        assert!(draft.undo());
        assert_eq!(ids(&draft), [0, 1, 2, 3, 4]);
        assert_eq!(draft.url(4), Some(edited));
        assert!(draft.undo());
        assert_eq!(draft.url(4), Some("https://backup.test/b"));
        assert!(draft.undo());
        assert!(!draft.undo() && !draft.can_undo() && !draft.changed());
        assert_eq!(draft.selection(), Some(1));
        assert_eq!(draft.lines(), original);
        for id in [4, 4, 4, 1, 2, 5] {
            assert!(draft.can_redo() && draft.redo() && draft.changed());
            assert_eq!(draft.selection(), Some(id));
        }
        assert!(!draft.can_redo() && !draft.redo());
        assert_eq!(draft.original(), original);
        assert_eq!(draft.text(), replacement);
        assert_eq!(ids(&draft), [0, 5, 4, 3]);
        Ok(())
    }

    #[test]
    fn only_a_new_change_discards_redo_and_retired_ids_stay_retired() -> Result<()> {
        let original = strings(&["https://one.test/a", "https://two.test/b"]);
        let mut draft = TrackerDraft::new(&original);
        let third = "https://three.test/c";
        draft.add(third)?;
        draft.set_selection(Some(2));
        assert!(draft.undo());
        assert_eq!(draft.selection(), None);
        assert!(!draft.remove(2) && !draft.move_before(0, 1) && !draft.move_after(1, 0));
        draft.edit(0, " HTTPS://ONE.TEST:443/a ")?;
        draft.replace_text(&original.join("\r\n\r\n"))?;
        assert!(draft.add(&original[0]).is_err());
        assert!(draft.edit(0, &original[1]).is_err());
        assert!(draft.replace_text("not a URL").is_err());
        assert!(!draft.can_undo() && draft.can_redo() && !draft.changed());
        assert!(draft.redo());
        assert_eq!(draft.selection(), Some(2));
        assert!(draft.undo());
        draft.add(third)?;
        assert!(!draft.can_redo() && !draft.remove(2));
        assert_eq!(draft.id_for_url(third), Some(3));
        assert!(draft.remove(3));
        assert!(!draft.changed() && draft.can_undo());
        assert!(draft.undo() && draft.changed());
        assert!(draft.redo() && !draft.changed());
        Ok(())
    }

    #[test]
    fn a_bulk_clear_remains_one_reversible_edit_even_after_history_eviction() -> Result<()> {
        let original: Vec<_> = (0..=MAX_TRACKERS).map(|i| format!("https://host.test/{i}")).collect();
        let mut draft = TrackerDraft::new(&original);
        let address = draft.entries[0].url.as_ptr();
        for _ in 0..MAX_EDITS {
            assert!(draft.move_after(0, MAX_TRACKERS));
            assert!(draft.move_before(0, 1));
        }
        assert_eq!(draft.history.len(), MAX_EDITS);
        assert!(draft.history.iter().all(|step| step.bytes == 0));
        assert_eq!(draft.entries[0].url.as_ptr(), address);
        // Exercise the byte ceiling without parsing a multi-megabyte fixture.
        draft.entries[0].url.reserve(HISTORY_BYTES);
        draft.set_selection(Some(0));
        draft.replace_text("")?;
        assert_eq!(draft.history.len(), 1);
        assert!(draft.entries().is_empty() && draft.undo() && !draft.can_undo());
        assert_eq!(draft.selection(), Some(0));
        assert_eq!(draft.lines(), original);
        assert!(draft.redo() && draft.entries().is_empty());
        Ok(())
    }

    #[test]
    fn filtered_rows_keep_identity_and_hide_credentials_path_and_query() -> Result<()> {
        let original = strings(&[
            "https://login:password@[::1]:8443/first?key=private-one",
            "wss://other.test/hidden",
            "https://[::1]:8443/second?key=private-two#fragment",
        ]);
        let mut draft = TrackerDraft::new(&original);
        let visible: Vec<_> = draft.entries().iter().filter(|r| r.matches("[::1]"))
            .map(|r| r.id).collect();
        assert_eq!(visible.len(), 2);
        for row in draft.entries() {
            for secret in ["login", "password", "first", "second", "key=", "private", "fragment", "hidden"] {
                assert!(!row.matches(secret));
            }
        }
        assert_eq!(draft.entries()[0].endpoint, "https://[::1]:8443");
        assert!(draft.entries()[1].matches("WSS://OTHER"));
        assert!(draft.move_before(visible[1], visible[0]));
        assert_eq!(draft.lines(), [original[2].clone(), original[0].clone(), original[1].clone()]);
        assert!(draft.move_after(visible[1], visible[0]));
        assert!(!draft.move_after(visible[1], visible[0]));
        assert!(!draft.move_before(visible[0], usize::MAX));
        assert!(draft.remove(visible[0]));
        assert!(!draft.remove(visible[0]));
        assert_eq!(draft.url(visible[1]), Some(original[2].as_str()));
        assert_eq!(draft.url(visible[0]), None);
        assert_eq!(draft.id_for_url(&original[0]), None);
        assert_eq!(draft.id_for_url(&original[2]), Some(visible[1]));
        draft.edit(visible[1], "https://[::1]:8443/new?key=private-new")?;
        assert!(draft.changed());
        assert_eq!(draft.original(), original);
        Ok(())
    }

    #[test]
    fn all_modes_reject_invalid_batches_and_duplicates_without_leaking_input_or_changing_rows() -> Result<()> {
        let original = strings(&["https://tracker.test/a", "wss://legacy.test/publisher"]);
        let mut draft = TrackerDraft::new(&original);
        let paste = "\nhttps://good.test/a\nHTTPS://TRACKER.TEST:443/a\nnot-a-url-private123\nudp://bad.test/private123\nhttps://space.test/bad private123";
        let issues = draft.add(paste).unwrap_err();
        assert_eq!(issues.issues.iter().map(|issue| issue.line).collect::<Vec<_>>(),
            [Some(3), Some(4), Some(5), Some(6)]);
        let error = issues.to_string();
        for number in [3, 4, 5, 6] {
            assert!(error.lines().any(|line| line.contains(&format!("línea {number}"))));
        }
        assert!(!error.contains("private123") && !error.contains("://"));
        assert_eq!(draft.add("  \r\n").unwrap_err().issues[0].line, None);
        assert!(draft.edit(0, &original[1]).is_err());
        assert!(draft.edit(0, "https://one.test\nhttps://two.test").is_err());
        assert!(draft.replace_text("https://good.test\nwss://unauthorized.test/private123").is_err());
        assert!(!draft.changed());
        assert_eq!(draft.lines(), original);
        draft.add("  https://tracker.test/a?key=A  \r\nhttps://tracker.test/a?key=B")?;
        assert_eq!(draft.entries()[2].endpoint, draft.entries()[3].endpoint);
        Ok(())
    }

    #[test]
    fn cleaning_a_paste_preserves_signed_urls_invalid_lines_and_original_spelling() {
        let original = strings(&["https://example.test/a", "wss://legacy.test/key"]);
        let mut draft = TrackerDraft::new(&original);
        let paste = concat!(
            "\r\nHTTPS://EXAMPLE.TEST:443/a\r\n",
            "  HTTPS://New.test:443/Track?key=ONE  \r\n",
            "https://new.test/Track?key=ONE\n",
            "https://new.test/Track?key=one\nhttps://new.test/other?key=ONE\r\n",
            "bad secret\nbad secret\n",
            "wss://legacy.test/key",
        );
        let keep = concat!(
            "  HTTPS://New.test:443/Track?key=ONE  \r\n",
            "https://new.test/Track?key=one\nhttps://new.test/other?key=ONE\r\n",
            "bad secret\nbad secret\n",
        );
        let errors = draft.add(paste).unwrap_err();
        let duplicates: Vec<_> = errors.issues.iter().filter(|issue| issue.duplicate).map(|issue| issue.line).collect();
        assert_eq!(duplicates, [Some(2), Some(4), Some(9)]);
        assert!(!errors.to_string().contains("secret") && !errors.to_string().contains("key="));
        let cleaned = draft.without_duplicates(DraftEdit::Add, paste).unwrap();
        assert_eq!(cleaned, format!("\r\n{keep}"));
        assert_eq!(draft.without_duplicates(DraftEdit::Add, &cleaned), None);
        let errors = draft.check(DraftEdit::Add, &cleaned).unwrap_err();
        assert_eq!(errors.issues.iter().map(|i| (i.line, i.duplicate)).collect::<Vec<_>>(),
            [(Some(5), false), (Some(6), false)]);

        // Replacing the entire list must keep its first occurrence, including
        // an imported legacy address. In Add mode those URLs already exist.
        assert_eq!(draft.without_duplicates(DraftEdit::All, paste).unwrap(),
            format!("\r\nHTTPS://EXAMPLE.TEST:443/a\r\n{keep}wss://legacy.test/key"));
        assert_eq!(draft.without_duplicates(DraftEdit::One(0), &original[1]), None);
        assert_eq!(draft.without_duplicates(DraftEdit::Add, &original.join("\n")).as_deref(), Some(""));
        assert!(!draft.changed());
        assert_eq!(draft.lines(), original);
    }

    #[test]
    fn udp_comparison_folds_only_the_hostname_and_keeps_the_first_full_address() -> Result<()> {
        let first = "udp://user:Pass@TRACKER.test:80/Announce?key=A";
        let duplicate = "udp://user:Pass@tracker.test:80/Announce?key=A";
        let distinct = [
            "udp://user:pass@tracker.test:80/Announce?key=A",
            "udp://user:Pass@tracker.test:80/announce?key=A",
            "udp://user:Pass@tracker.test:80/Announce?key=a",
            "udp://user:Pass@tracker.test:81/Announce?key=A",
        ];
        let mut draft = TrackerDraft::new(&strings(&[first]));
        let distinct_lines = distinct.join("\n");
        let paste = format!("{duplicate}\n{distinct_lines}");
        assert_eq!(draft.without_duplicates(DraftEdit::Add, &paste), Some(distinct_lines));
        let all = format!("{first}\n{paste}");
        let cleaned = draft.without_duplicates(DraftEdit::All, &all).unwrap();
        draft.replace_text(&cleaned)?;
        assert_eq!(draft.entries()[0].id, 0);
        assert_eq!(draft.lines(), [vec![first.to_owned()], strings(&distinct)].concat());
        Ok(())
    }

    #[test]
    fn an_overflowing_address_stays_in_the_form_when_its_repeat_is_removed() {
        let saved = (0..MAX_TRACKERS).map(|n| format!("https://saved.test/{n}")).collect::<Vec<_>>();
        let draft = TrackerDraft::new(&saved);
        let paste = "HTTPS://NEW.TEST:443/a\r\nhttps://new.test/a\nunknown";
        let errors = draft.check(DraftEdit::Add, paste).unwrap_err();
        assert_eq!(errors.issues.iter().map(|i| i.duplicate).collect::<Vec<_>>(), [false, true, false]);
        let cleaned = draft.without_duplicates(DraftEdit::Add, paste).unwrap();
        assert_eq!(cleaned, "HTTPS://NEW.TEST:443/a\r\nunknown");
        assert_eq!(draft.check(DraftEdit::Add, &cleaned).unwrap_err().issues.len(), 2);
        assert_eq!(draft.lines(), saved);
    }

    #[test]
    fn checking_corrected_text_keeps_the_draft_and_row_ids_until_apply() -> Result<()> {
        let original = strings(&["https://one.test/a", "https://two.test/a"]);
        let mut draft = TrackerDraft::new(&original);
        let url = "https://three.test/a";
        assert!(draft.check(DraftEdit::Add, "").is_err());
        assert!(draft.check(DraftEdit::One(9), url).is_err());
        assert!(draft.check(DraftEdit::One(1), &original[0]).is_err());
        let issues = draft.check(DraftEdit::All, &format!("{url}\r\n\r\ninvalid")).unwrap_err();
        assert_eq!(issues.issues[0].line, Some(3));
        for edit in [DraftEdit::Add, DraftEdit::One(0), DraftEdit::All] {
            draft.check(edit, url)?;
        }
        draft.check(DraftEdit::All, "")?;
        assert_eq!(draft.lines(), original);
        assert_eq!(draft.entries().iter().map(|entry| entry.id).collect::<Vec<_>>(), [0, 1]);
        assert!(!draft.changed());
        draft.add(url)?;
        assert_eq!(draft.id_for_url(url), Some(2));
        Ok(())
    }

    #[test]
    fn full_text_reorder_reuses_ids_and_preserves_exact_private_and_legacy_addresses() -> Result<()> {
        let original = vec![
            format!("wss://legacy.test/{}?auth=%2FAb+Z#tail", "x".repeat(8193)),
            "https://user:pass@tracker.test/%2fA?key=%2B%3D#frag".into(),
        ];
        let mut draft = TrackerDraft::new(&original);
        draft.replace_text(&format!("{}\n\n{}", original[1], original[0]))?;
        assert_eq!((draft.entries()[0].id, draft.entries()[1].id), (1, 0));
        let parsed = super::super::parse_selection(draft.lines(), draft.original())?;
        assert_eq!(parsed[1].as_str(), original[0]);
        assert!(draft.changed());
        draft.replace_text(&original.join("\n"))?;
        assert!(!draft.changed());
        assert_eq!(draft.text(), original.join("\n"));
        draft.replace_text("")?;
        assert!(draft.changed() && draft.entries().is_empty());
        assert_eq!(draft.original(), original);
        Ok(())
    }

    #[test]
    fn limit_is_atomic_and_large_imported_lists_can_still_be_edited() -> Result<()> {
        let mut initial: Vec<_> = (0..MAX_TRACKERS - 1).map(|i| format!("https://host.test/{i}")).collect();
        let mut draft = TrackerDraft::new(&initial);
        let error = draft.add("https://host.test/new\nhttps://host.test/over").unwrap_err();
        assert!(error.to_string().contains("línea 2"));
        assert!(!draft.changed());
        initial.extend(strings(&["https://host.test/extra", "wss://saved.test/legacy"]));
        let mut legacy = TrackerDraft::new(&initial);
        assert!(legacy.add("https://extra.test/").is_err());
        legacy.edit(0, "https://changed.test/")?;
        assert_eq!(legacy.entries().len(), MAX_TRACKERS + 1);
        Ok(())
    }
}
