use super::{PreviewFile, compact_path};
use std::collections::HashMap;
use std::path::Path;

#[derive(Default)]
pub(in crate::library_ui) struct FolderLabels(HashMap<usize, FolderCue>);

struct FolderCue {
    path: String,
    detail: Option<String>,
    with_last_folder: Option<String>,
}

impl FolderCue {
    fn without_last_folder<'a>(&self, text: &'a str) -> &'a str {
        if self.with_last_folder.is_some() { text.strip_suffix("/…").unwrap_or(text) } else { text }
    }
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.rsplit(['/', '\\']).filter(|part| !part.is_empty())
}

impl FolderLabels {
    pub(super) fn new(files: &[PreviewFile]) -> Self {
        Self::from_folders(files.iter().filter_map(|file| {
            let (folder, name) = file.path.rsplit_once(['/', '\\'])?;
            (!folder.is_empty()).then_some((file.index, folder, name))
        }), false)
    }

    pub(in crate::library_ui) fn from_folders<'a>(files: impl IntoIterator<Item = (usize, &'a str, &'a str)>, keep_last_folder: bool) -> Self {
        let mut first = HashMap::new();
        let mut repeated = HashMap::<&str, Vec<(usize, &str)>>::new();
        for (index, folder, name) in files {
            let item = (index, folder);
            match first.entry(name) {
                std::collections::hash_map::Entry::Vacant(entry) => { entry.insert(item); }
                std::collections::hash_map::Entry::Occupied(entry) => {
                    repeated.entry(name).or_insert_with(|| vec![*entry.get()]).push(item);
                }
            }
        }

        let mut labels = Self::default();
        for group in repeated.into_values() {
            labels.add_group(&group, keep_last_folder);
        }
        labels
    }

    fn add_group(&mut self, group: &[(usize, &str)], keep_last_folder: bool) {
        // Index the folders backwards. A component matters where two paths
        // sharing that suffix diverge, or where one of them ends.
        struct Node<'a> {
            name: &'a str,
            parent: usize,
            children: usize,
            terminal: bool,
        }
        let mut nodes = vec![Node { name: "", parent: 0, children: 0, terminal: false }];
        let mut edges = HashMap::new();
        let mut ends = Vec::with_capacity(group.len());
        for &(index, folder) in group {
            let mut current = 0;
            for name in parts(folder) {
                current = *edges.entry((current, name)).or_insert_with(|| {
                    nodes[current].children += 1;
                    nodes.push(Node { name, parent: current, children: 0, terminal: false });
                    nodes.len() - 1
                });
            }
            nodes[current].terminal = true;
            ends.push((index, folder, current));
        }

        let mut cues = Vec::with_capacity(ends.len());
        for (index, folder, mut current) in ends {
            let mut kept = Vec::new();
            let mut omitted_tail = 0;
            while current != 0 {
                let node = &nodes[current];
                let parent = &nodes[node.parent];
                if parent.children > 1 || parent.terminal {
                    omitted_tail = 0;
                    kept.push(node.name);
                } else {
                    omitted_tail += 1;
                    if kept.last() != Some(&"…") { kept.push("…"); }
                }
                current = node.parent;
            }
            // A folder that is itself the common suffix still has a useful name.
            let path = if kept.as_slice() == ["…"] {
                omitted_tail = 0;
                folder.to_owned()
            } else { kept.join("/") };
            cues.push((index, path, folder, omitted_tail));
        }

        // Folders can also differ inside a long component (e.g. a disc number).
        // Find shared character boundaries once, independent of the search and
        // window width. Keep some context around the differing text.
        let sample = &cues[0].1;
        let mut prefix = sample.as_str();
        let mut suffix = sample.as_str();
        for (_, text, _, _) in &cues[1..] {
            let head: usize = prefix.chars().zip(text.chars()).take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8()).sum();
            let tail: usize = suffix.chars().rev().zip(text.chars().rev()).take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8()).sum();
            prefix = &prefix[..head];
            suffix = &suffix[suffix.len() - tail..];
        }
        let before = prefix.char_indices().rev().nth(8).map_or(0, |(i, c)| i + c.len_utf8());
        let after = suffix.len() - suffix.char_indices().nth(8).map_or(suffix.len(), |(i, _)| i);
        for (index, path, folder, omitted_tail) in cues {
            let detail = (before + after < path.len() && (before > 0 || after > 0)).then(|| {
                format!("{}{}{}", if before > 0 { "…" } else { "" },
                    &path[before..path.len() - after], if after > 0 { "…" } else { "" })
            });
            let with_last_folder = if keep_last_folder && omitted_tail > 0 {
                let start = path.strip_suffix("/…").unwrap_or(&path);
                let last = parts(folder).next().unwrap();
                let separator = if omitted_tail == 1 { "/" } else { "/…/" };
                Some(format!("{start}{separator}{last}"))
            } else { None };
            self.0.insert(index, FolderCue { path, detail, with_last_folder });
        }
    }

    pub(in crate::library_ui) fn cue(&self, index: usize) -> Option<&str> {
        self.0.get(&index).map(|cue| cue.with_last_folder.as_deref().unwrap_or(&cue.path))
    }

    pub(in crate::library_ui) fn fit_cue(&self, index: usize, fits: impl Fn(&str) -> bool) -> Option<String> {
        self.0.get(&index).map(|cue| {
            let path = cue.without_last_folder(&cue.path);
            let last = cue.with_last_folder.as_deref().and_then(|full| full.strip_prefix(path));
            if let Some(last) = last {
                let branch = path.strip_prefix("…/").unwrap_or(path);
                let complete = format!("{branch}{last}");
                if fits(&complete) { return complete; }
            }
            if fits(path) { return path.to_owned(); }
            // When the season is the only distinguishing folder, discard the
            // shared path components before abbreviating the season's own name.
            let mut decisive = cue.path.split('/').filter(|part| *part != "…");
            let anchor = decisive.next().unwrap_or(&cue.path);
            if decisive.next().is_none() && fits(anchor) { return anchor.to_owned(); }
            if let Some(detail) = &cue.detail {
                let short = cue.without_last_folder(detail);
                if let Some(last) = last {
                    let with_last = format!("{short}{last}");
                    if fits(&with_last) { return with_last; }
                }
                if fits(short) { return short.to_owned(); }
            }
            compact_path(Path::new(anchor), fits)
        })
    }

    pub(super) fn label(&self, index: usize, folder: &str, fits: impl Fn(&str) -> bool) -> String {
        if fits(folder) {
            return folder.to_owned();
        }
        self.fit_cue(index, &fits).unwrap_or_else(|| compact_path(Path::new(folder), fits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(index: usize, path: &str) -> PreviewFile {
        PreviewFile { index, path: path.into(), bytes: 100 }
    }

    #[test]
    fn homonyms_keep_their_different_folders_between_shared_components() {
        let files = [
            file(37, "Archivo/Temporada 2/Edición completa/Audio original/Episodio.mkv"),
            file(11, r"Archivo\Temporada 1\Edición completa\Audio original\Episodio.mkv"),
            file(6, "Archivo/Ediciones/Audio original/Créditos.mkv"),
            file(4, "Episodio.mkv"),
        ];
        let labels = FolderLabels::new(&files[..3]);
        let narrow = |s: &str| s.chars().count() <= 23;
        for (file, season) in files.iter().zip(["Temporada 2", "Temporada 1"]) {
            let folder = file.path.rsplit_once(['/', '\\']).unwrap().0;
            assert_eq!(labels.label(file.index, folder, |_| true), folder);
            assert_eq!(labels.label(file.index, folder, narrow), format!("…/{season}/…"));
        }
        let single = "Archivo/Ediciones/Audio original";
        assert_eq!(labels.label(6, single, narrow), compact_path(Path::new(single), narrow));
        let with_root = FolderLabels::new(&files);
        assert_eq!(with_root.label(4, "Root", narrow), "Root");

        // An extra with a different end folder mustn't hide the distinction
        // between the two seasons when only one folder fits on screen.
        let mut with_extras = files.to_vec();
        with_extras.push(file(5, "Extras/Episodio.mkv"));
        let labels = FolderLabels::new(&with_extras);
        let folder = files[0].path.rsplit_once('/').unwrap().0;
        assert_eq!(labels.label(37, folder, |s| s.chars().count() <= 12), "Temporada 2");
    }

    #[test]
    fn a_shared_edition_yields_before_the_complete_season_name() {
        let labels = FolderLabels::from_folders([
            (7, "Archivo/Temporada 1/Restaurada/Original", "Piloto.avi"),
            (2, "Archivo/Temporada 2/Restaurada/Original", "Piloto.avi"),
        ], true);
        for (file, season) in [(7, "Temporada 1"), (2, "Temporada 2")] {
            let full = labels.cue(file).unwrap();
            assert!(full.contains(season) && full.ends_with("Original"), "{full}");
            let with_last = format!("{season}/…/Original");
            assert_eq!(labels.fit_cue(file, |text| text.len() <= with_last.len()), Some(with_last));
            assert_eq!(labels.fit_cue(file, |text| text.len() <= season.len()).as_deref(), Some(season));
        }
    }

    #[test]
    fn narrow_move_results_keep_the_real_destination_with_an_abbreviated_region() {
        let region = "Registros de las estaciones de seguimiento de la campaña del litoral";
        let north = format!("Cartas/{region} Norte/Edición de mapas para consulta en el archivo/Mapas");
        let south = format!("Cartas/{region} Sur/Edición de mapas para consulta en el archivo/Mapas");
        let labels = FolderLabels::from_folders([(0, north.as_str(), "Costa.txt"), (1, south.as_str(), "Costa.txt")], true);
        for (file, region) in [(0, "Norte"), (1, "Sur")] {
            let fitted = labels.fit_cue(file, |text| text.chars().count() <= 26).unwrap();
            assert!(fitted.contains(&format!("litoral {region}")), "{fitted}");
            assert!(fitted.ends_with("/…/Mapas"), "{fitted}");
        }
    }

    #[test]
    fn a_long_folder_keeps_its_edition_number_at_small_widths() {
        let folder = |n| format!("Collection été – 洋画 – édition {n} avec commentaire restauré");
        let files = [file(4, &format!("{}/Clip.mkv", folder(1))), file(12, &format!("{}/Clip.mkv", folder(2)))];
        let labels = FolderLabels::new(&files);
        let narrow = |s: &str| s.chars().count() <= 21;
        for (file, n) in files.iter().zip([1, 2]) {
            let short = labels.label(file.index, &folder(n), narrow);
            assert!(narrow(&short) && short.contains(&format!("édition {n}")), "{short}");
        }
    }
}
