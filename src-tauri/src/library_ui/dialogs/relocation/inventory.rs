use super::{Entry, InventoryOrder, MovePreview};
use crate::{i18n::tr, library_ui::{dialogs::media_folders::FolderLabels, manifest::Manifest, natural_cmp}};

pub(super) struct Inventory {
    pub(super) preview: MovePreview,
    pub(super) tree: Manifest,
    folder_bytes: Vec<u64>,
    folder_labels: FolderLabels,
    by_path: Vec<usize>,
    by_size: Vec<usize>,
}

impl Inventory {
    pub(super) fn new(preview: MovePreview) -> Self {
        // The engine validated these relative paths. Manifest uses '/' for tree navigation.
        let paths = preview.files.iter().map(|(path, _)| {
            let name = path.to_str().unwrap();
            if std::path::MAIN_SEPARATOR == '/' { name.to_owned() } else { name.replace(std::path::MAIN_SEPARATOR, "/") }
        }).collect();
        let tree = Manifest::from_paths(paths);
        let mut folder_bytes = vec![0u64; tree.folder_count()];
        for (i, &(_, len)) in preview.files.iter().enumerate() {
            let bytes = &mut folder_bytes[tree.parent(Entry::File(i))];
            *bytes = bytes.saturating_add(len);
        }
        for (child, parent) in tree.folders_bottom_up() {
            folder_bytes[parent] = folder_bytes[parent].saturating_add(folder_bytes[child]);
        }
        let index = tree.path_index();
        // Group using the same case and accent handling as the search field.
        // Keep the original spelling of the folders for display.
        let folder_labels = FolderLabels::from_folders((0..preview.files.len()).map(|file| {
            let key = index.normalized_path(file).rsplit('/').next().unwrap();
            let folder = tree.path(Entry::Folder(tree.parent(Entry::File(file))));
            (file, folder, key)
        }), true);
        let mut by_path: Vec<_> = (0..preview.files.len()).collect();
        by_path.sort_by(|&a, &b| natural_cmp(index.normalized_path(a), index.normalized_path(b)));
        // Build the full-library size order on the inventory worker, before typing can begin.
        let mut by_size = by_path.clone();
        by_size.sort_by_key(|&i| preview.files[i].1);
        Self { preview, tree, folder_bytes, folder_labels, by_path, by_size }
    }

    pub(super) fn bytes(&self, entry: Entry) -> u64 {
        match entry {
            Entry::File(index) => self.preview.files[index].1,
            Entry::Folder(id) => self.folder_bytes[id],
        }
    }

    pub(super) fn has_folders(&self) -> bool { self.folder_bytes.len() > 1 }

    pub(super) fn folder_cue(&self, file: usize) -> Option<&str> {
        self.folder_labels.cue(file).map(|cue| if cue.is_empty() { tr("Raíz del torrent") } else { cue })
    }

    pub(super) fn fit_folder_cue(&self, file: usize, fits: impl Fn(&str) -> bool) -> Option<String> {
        let cue = self.folder_cue(file)?;
        if fits(cue) || self.tree.parent(Entry::File(file)) == 0 {
            return Some(cue.to_owned());
        }
        self.folder_labels.fit_cue(file, fits)
    }

    pub(super) fn entries(&self, folder: Option<usize>, query: &str, order: InventoryOrder) -> Vec<Entry> {
        if let Some(id) = folder {
            let mut entries = if query.trim().is_empty() {
                self.tree.children(id).to_vec()
            } else {
                self.tree.search(id, query)
            };
            match order {
                InventoryOrder::Path => {}
                InventoryOrder::Largest => entries.sort_by_key(|&entry| std::cmp::Reverse(self.bytes(entry))),
                InventoryOrder::Smallest => entries.sort_by_key(|&entry| self.bytes(entry)),
            }
            entries
        } else {
            let index = self.tree.path_index();
            match order {
                InventoryOrder::Path => index.search(query, self.by_path.iter().copied()).map(Entry::File).collect(),
                InventoryOrder::Smallest => index.search(query, self.by_size.iter().copied()).map(Entry::File).collect(),
                InventoryOrder::Largest => {
                    // Reverse size groups while preserving natural path order within equal sizes.
                    let groups = self.by_size.chunk_by(|&a, &b| self.preview.files[a].1 == self.preview.files[b].1);
                    index.search(query, groups.rev().flatten().copied()).map(Entry::File).collect()
                }
            }
        }
    }
}
