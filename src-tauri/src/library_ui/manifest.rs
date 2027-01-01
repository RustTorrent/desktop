use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use crate::path_search::PathIndex;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Entry {
    Folder(usize),
    File(usize),
}

#[derive(Default)]
struct Folder {
    parent: usize,
    // Both names borrow their text from the first file that introduced this folder.
    source: usize,
    name: Range<usize>,
    children: Vec<Entry>,
    leaves: Range<usize>,
}

pub(super) struct Manifest {
    paths: Vec<String>,
    search_index: OnceLock<PathIndex>,
    folders: Vec<Folder>,
    parents: Vec<usize>,
    leaves: Vec<usize>,
    offsets: Vec<usize>,
}

impl Manifest {
    pub(super) fn new<'a>(paths: impl IntoIterator<Item = &'a str>) -> Self {
        Self::from_paths(paths.into_iter().map(str::to_owned).collect())
    }

    pub(super) fn from_paths(paths: Vec<String>) -> Self {
        let mut folders = vec![Folder::default()];
        let mut lookup = HashMap::new();
        let mut parents = Vec::with_capacity(paths.len());
        let mut folder_keys = vec![String::new()];
        let mut file_keys = Vec::with_capacity(paths.len());
        for (pos, path) in paths.iter().enumerate() {
            let mut parent = 0;
            let mut start = 0;
            for (end, _) in path.match_indices('/') {
                let part = &path[start..end];
                parent = *lookup.entry((parent, part)).or_insert_with(|| {
                    let id = folders.len();
                    folders[parent].children.push(Entry::Folder(id));
                    folders.push(Folder {
                        parent,
                        source: pos,
                        name: start..end,
                        ..Default::default()
                    });
                    folder_keys.push(part.to_lowercase());
                    id
                });
                start = end + 1;
            }
            parents.push(parent);
            folders[parent].children.push(Entry::File(pos));
            file_keys.push(path[start..].to_lowercase());
        }
        for folder in &mut folders {
            folder.children.sort_by(|a, b| match (*a, *b) {
                (Entry::Folder(a), Entry::Folder(b)) => {
                    natural_cmp(&folder_keys[a], &folder_keys[b])
                }
                (Entry::File(a), Entry::File(b)) => natural_cmp(&file_keys[a], &file_keys[b]),
                (Entry::Folder(_), Entry::File(_)) => Ordering::Less,
                (Entry::File(_), Entry::Folder(_)) => Ordering::Greater,
            });
        }
        // A single depth-first list makes all folder selections contiguous slices;
        // nesting does not duplicate file indices or consume the call stack.
        let mut leaves = Vec::with_capacity(paths.len());
        let mut offsets = vec![0; paths.len()];
        let mut stack = vec![(0, 0)];
        while let Some((id, next)) = stack.last_mut() {
            if let Some(&entry) = folders[*id].children.get(*next) {
                *next += 1;
                match entry {
                    Entry::Folder(child) => {
                        folders[child].leaves.start = leaves.len();
                        stack.push((child, 0));
                    }
                    Entry::File(pos) => {
                        offsets[pos] = leaves.len();
                        leaves.push(pos);
                    }
                }
            } else {
                folders[*id].leaves.end = leaves.len();
                stack.pop();
            }
        }
        Self {
            paths,
            search_index: OnceLock::new(),
            folders,
            parents,
            leaves,
            offsets,
        }
    }

    pub(super) fn children(&self, folder: usize) -> &[Entry] {
        &self.folders[folder].children
    }

    pub(super) fn folder_count(&self) -> usize {
        self.folders.len()
    }

    pub(super) fn folders_bottom_up(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        // A parent already exists when its child receives an ID.
        (1..self.folders.len()).rev().map(|child| (child, self.folders[child].parent))
    }

    pub(super) fn path(&self, entry: Entry) -> &str {
        match entry {
            Entry::File(i) => &self.paths[i],
            Entry::Folder(0) => "",
            Entry::Folder(i) => {
                let f = &self.folders[i];
                &self.paths[f.source][..f.name.end]
            }
        }
    }

    pub(super) fn name(&self, entry: Entry) -> &str {
        match entry {
            Entry::File(i) => self.paths[i].rsplit('/').next().unwrap_or_default(),
            Entry::Folder(0) => "",
            Entry::Folder(i) => {
                let f = &self.folders[i];
                &self.paths[f.source][f.name.clone()]
            }
        }
    }

    pub(super) fn parent(&self, entry: Entry) -> usize {
        match entry {
            Entry::Folder(i) => self.folders[i].parent,
            Entry::File(i) => self.parents[i],
        }
    }

    pub(super) fn file_order(&self, position: usize) -> usize {
        self.offsets[position]
    }

    pub(super) fn files(&self, entry: Entry) -> &[usize] {
        match entry {
            Entry::Folder(i) => &self.leaves[self.folders[i].leaves.clone()],
            Entry::File(i) => &self.leaves[self.offsets[i]..][..1],
        }
    }

    pub(super) fn search(&self, folder: usize, query: &str) -> Vec<Entry> {
        self.search_in(query, self.files(Entry::Folder(folder)))
    }

    pub(super) fn search_in(&self, query: &str, positions: &[usize]) -> Vec<Entry> {
        self.path_index().search(query, positions.iter().copied())
            .map(Entry::File)
            .collect()
    }

    pub(super) fn path_index(&self) -> &PathIndex {
        self.search_index.get_or_init(|| PathIndex::new(self.paths.iter().map(String::as_str)))
    }
}

// Compare digit runs by magnitude without parsing integers of untrusted length.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let an = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let bn = b.iter().take_while(|c| c.is_ascii_digit()).count();
            let az = a[..an].iter().take_while(|&&c| c == b'0').count();
            let bz = b[..bn].iter().take_while(|&&c| c == b'0').count();
            let order = (an - az)
                .cmp(&(bn - bz))
                .then_with(|| a[az..an].cmp(&b[bz..bn]))
                .then_with(|| an.cmp(&bn));
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (&a[an..], &b[bn..]);
        } else {
            if x != y {
                return x.cmp(&y);
            }
            (a, b) = (&a[1..], &b[1..]);
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_exact_components_and_retains_source_positions() {
        let t = Manifest::new([
            "Notas.txt",
            "Disco 10/pista.flac",
            "Disco 2/Tomas/parte12.flac",
            "Disco 2/Tomas/parte2.flac",
            "Disco 2/Índice.txt",
            "Disco 20/pista.flac",
        ]);
        let roots = t.children(0);
        assert_eq!(
            roots.iter().map(|&e| t.name(e)).collect::<Vec<_>>(),
            ["Disco 2", "Disco 10", "Disco 20", "Notas.txt"]
        );
        let Entry::Folder(disc) = roots[0] else {
            panic!()
        };
        let takes = t.children(disc)[0];
        assert_eq!(t.files(roots[0]), &[3, 2, 4]);
        assert_eq!(t.path(takes), "Disco 2/Tomas");
        assert_eq!(t.parent(takes), disc);
        assert_eq!(t.files(Entry::File(4)), &[4]);
        assert_eq!(t.search(disc, "ÍNDICE"), [Entry::File(4)]);
        assert_eq!(t.search(disc, r"indice  DISCO"), [Entry::File(4)]);
        assert_eq!(t.search(0, r"FLAC TOMAS\parte"), [Entry::File(3), Entry::File(2)]);
        assert!(t.search(disc, "pista").is_empty());
        assert_eq!(t.search(0, "tomas/parte"), [Entry::File(3), Entry::File(2)]);
    }

    #[test]
    fn handles_empty_single_and_deep_manifests() {
        assert!(Manifest::new([]).children(0).is_empty());
        let one = Manifest::new(["guía.txt"]);
        assert_eq!(one.parent(Entry::File(0)), 0);
        assert_eq!(one.children(0), &[Entry::File(0)]);
        let path = format!("{}nota.txt", "d/".repeat(1500));
        let deep = Manifest::new([path.as_str()]);
        assert_eq!(deep.files(Entry::Folder(0)), &[0]);
        assert_eq!(deep.path(Entry::Folder(1500)).len(), 2999);
    }
}
