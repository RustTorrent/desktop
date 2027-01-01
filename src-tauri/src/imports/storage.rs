use std::{collections::BTreeSet, ops::Range, path::Path, sync::Arc};

#[derive(Debug, Default)]
pub(crate) struct DownloadLayout {
    // Indexed by manifest ID, also reserving an entry for each padding file.
    files: Vec<Option<DataFile>>,
    last_payload_piece_end: u64,
    pub(crate) shares_pieces: bool,
}

#[derive(Debug)]
struct DataFile {
    path: Arc<Path>,
    content: Range<u64>,
    piece_bytes: Range<u64>,
}

impl DataFile {
    fn within_file(&self, piece_bytes: &Range<u64>) -> Range<u64> {
        let start = self.content.start;
        piece_bytes.start.max(start) - start..piece_bytes.end.min(self.content.end) - start
    }
}

#[derive(Debug)]
pub(crate) struct StorageDemand {
    /// Non-padding payload in the union of the requested pieces, including shared edges.
    pub bytes: u64,
    /// File lengths reached by those writes when gaps also occupy space on disk.
    dense_bytes: u64,
    piece_bytes: Vec<Range<u64>>,
}

impl StorageDemand {
    pub fn required(&self, sparse: bool) -> u64 {
        if sparse { self.bytes } else { self.dense_bytes }
    }
}

#[derive(Debug)]
pub(crate) struct CoveredFile {
    pub path: Arc<Path>,
    /// File-relative intervals the engine can write for this selection.
    pub ranges: Vec<Range<u64>>,
}

impl CoveredFile {
    /// Upper bound before checking contents or the allocation of a sparse file.
    pub fn existing_bytes(&self, length: u64, sparse: bool) -> u64 {
        if !sparse {
            return self.ranges.last().map_or(0, |last| last.end.min(length));
        }
        self.ranges.iter().map(|r| r.end.min(length).saturating_sub(r.start)).sum()
    }
}

impl DownloadLayout {
    pub(crate) fn from_metadata(meta: &librqbit::TorrentMetadata) -> Self {
        let piece = u64::from(meta.lengths().default_piece_length());
        let total = meta.lengths().total_length();
        let mut layout = Self { files: Vec::with_capacity(meta.file_infos.len()), ..Self::default() };
        for file in meta.file_infos.iter() {
            if file.attrs.padding {
                layout.push_padding();
                continue;
            }
            let content = file.offset_in_torrent..file.offset_in_torrent + file.len;
            let start = u64::from(file.piece_range.start) * piece;
            let end = (u64::from(file.piece_range.end) * piece).min(total);
            layout.push(file.relative_filename.as_path().into(), content, start..end);
        }
        layout
    }

    pub(super) fn push_padding(&mut self) {
        self.files.push(None);
    }

    pub(super) fn push(&mut self, path: Arc<Path>, content: Range<u64>, piece_bytes: Range<u64>) {
        // Manifest order lets us detect a shared edge once, without scanning
        // the full inventory on every repaint of the selection dialog.
        if !content.is_empty() {
            self.shares_pieces |= content.start < self.last_payload_piece_end;
            self.last_payload_piece_end = piece_bytes.end;
        }
        self.files.push(Some(DataFile { path, content, piece_bytes }));
    }

    fn selected_windows(&self, indices: impl IntoIterator<Item = usize>) -> Vec<Range<u64>> {
        let mut windows: Vec<Range<u64>> = Vec::new();
        for index in indices {
            let Some(file) = self.files.get(index).and_then(Option::as_ref) else { continue };
            if file.content.is_empty() { continue; }
            // Manifest IDs and byte offsets have the same order. Merge adjacent
            // piece runs, including cases where two selected files share a piece.
            if let Some(last) = windows.last_mut() && last.end >= file.piece_bytes.start {
                last.end = last.end.max(file.piece_bytes.end);
            } else {
                windows.push(file.piece_bytes.clone());
            }
        }
        windows
    }

    pub fn demand(&self, wanted: &BTreeSet<usize>) -> StorageDemand {
        self.demand_for_windows(self.selected_windows(wanted.iter().copied()))
    }

    /// A paused transfer already owns its verified pieces, including shared edges.
    pub(crate) fn remaining(
        &self,
        wanted: Option<Vec<usize>>,
        piece_size: u64,
        verified: impl Fn(usize) -> bool,
    ) -> StorageDemand {
        let selected = match wanted {
            Some(mut indices) => {
                indices.sort_unstable();
                self.selected_windows(indices)
            }
            None => self.selected_windows(0..self.files.len()),
        };
        let mut missing: Vec<Range<u64>> = Vec::new();
        for window in selected {
            for index in window.start / piece_size..window.end.div_ceil(piece_size) {
                if verified(index as usize) {
                    continue;
                }
                let start = index * piece_size;
                let end = (start + piece_size).min(window.end);
                if let Some(last) = missing.last_mut() && last.end == start {
                    last.end = end;
                } else {
                    missing.push(start..end);
                }
            }
        }
        self.demand_for_windows(missing)
    }

    fn demand_for_windows(&self, windows: Vec<Range<u64>>) -> StorageDemand {
        let mut bytes = 0;
        let mut dense_bytes = 0;
        for (file, overlaps) in self.overlaps(&windows) {
            // An ordinary file must also grow through the gap before a late write.
            let mut file_end = 0;
            for window in overlaps {
                let segment = file.within_file(window);
                bytes += segment.end - segment.start;
                file_end = segment.end;
            }
            dense_bytes += file_end;
        }
        StorageDemand { bytes, dense_bytes, piece_bytes: windows }
    }

    /// Build the file list only when the preflight needs to inspect an existing destination.
    pub fn covered_files<'a>(&'a self, demand: &'a StorageDemand) -> impl Iterator<Item = CoveredFile> + 'a {
        self.overlaps(&demand.piece_bytes).map(|(file, overlaps)| {
            CoveredFile {
                path: Arc::clone(&file.path),
                ranges: overlaps.iter().map(|window| file.within_file(window)).collect(),
            }
        })
    }

    fn overlaps<'a>(&'a self, mut windows: &'a [Range<u64>]) -> impl Iterator<Item = (&'a DataFile, &'a [Range<u64>])> {
        let mut files = self.files.iter().flatten();
        std::iter::from_fn(move || {
            for file in files.by_ref() {
                while windows.first().is_some_and(|window| window.end <= file.content.start) {
                    windows = &windows[1..];
                }
                if windows.is_empty() { return None; }
                if file.content.is_empty() { continue; }
                let count = windows.iter().take_while(|window| window.start < file.content.end).count();
                if count > 0 {
                    return Some((file, &windows[..count]));
                }
            }
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::{preview, ImportPreview};

    fn manifest(piece: u32, files: &[(&str, u64, bool)]) -> ImportPreview {
        let mut bytes = b"d4:infod5:filesl".to_vec();
        let mut total = 0;
        for &(name, length, padding) in files {
            total += length;
            bytes.push(b'd');
            if padding { bytes.extend_from_slice(b"4:attr1:p"); }
            bytes.extend_from_slice(format!("6:lengthi{length}e4:pathl").as_bytes());
            for component in name.split('/') {
                bytes.extend_from_slice(format!("{}:{component}", component.len()).as_bytes());
            }
            bytes.extend_from_slice(b"ee");
        }
        let hashes = 20 * total.div_ceil(u64::from(piece)) as usize;
        bytes.extend_from_slice(format!("e4:name4:test12:piece lengthi{piece}e6:pieces{hashes}:").as_bytes());
        bytes.resize(bytes.len() + hashes, 0);
        bytes.extend_from_slice(b"ee");
        preview(&bytes).unwrap()
    }

    #[test]
    fn only_nonempty_payloads_can_share_a_piece_across_a_boundary() {
        assert!(!manifest(16, &[("a", 16, false), ("b", 9, false), ("empty", 0, false)]).layout.shares_pieces);
        assert!(!manifest(16, &[("a", 8, false), ("pad/8", 8, true), ("b", 8, false)]).layout.shares_pieces);
        assert!(manifest(16, &[("a", 8, false), ("pad/4", 4, true), ("b", 8, false)]).layout.shares_pieces);
    }

    #[test]
    fn selected_middle_file_needs_the_complete_shared_piece_once() {
        let layout = manifest(16384, &[("a", 8192, false), ("b", 1024, false), ("c", 7168, false)]).layout;
        for selected in [BTreeSet::from([1]), BTreeSet::from([0, 1, 2])] {
            let demand = layout.demand(&selected);
            assert_eq!(demand.bytes, 16384);
            assert_eq!(demand.required(false), 16384);
            assert_eq!(demand.piece_bytes, [0..16384]);
            let files: Vec<_> = layout.covered_files(&demand).collect();
            assert_eq!(files.iter().map(|file| file.existing_bytes(u64::MAX, true)).collect::<Vec<_>>(), [8192, 1024, 7168]);
        }
    }

    #[test]
    fn last_shared_piece_extends_a_dense_unselected_neighbor_through_the_gap() {
        let layout = manifest(16, &[("season/episode", 63, false), ("season/index", 1, false)]).layout;
        let demand = layout.demand(&BTreeSet::from([1]));
        assert_eq!(demand.required(true), 16);
        assert_eq!(demand.required(false), 64);
        let files: Vec<_> = layout.covered_files(&demand).collect();
        assert_eq!(files[0].path.as_ref(), Path::new("season/episode"));
        assert_eq!(files[0].ranges, [48..63]);
        assert_eq!(files[0].existing_bytes(32, true), 0);
        assert_eq!(files[0].existing_bytes(32, false), 32);
        assert_eq!(files[0].existing_bytes(u64::MAX, false), 63);
        assert_eq!(files[1].existing_bytes(0, false), 0);
    }

    #[test]
    fn padding_has_offsets_but_no_disk_cost_and_final_piece_is_clipped() {
        let preview = manifest(16, &[("pad/8", 8, true), ("a", 8, false), ("b", 8, false),
            ("pad/4", 4, true), ("dir/c", 4, false), ("tail", 3, false), ("empty", 0, false)]);
        assert_eq!(preview.files.iter().map(|f| f.index).collect::<Vec<_>>(), [1, 2, 4, 5, 6]);
        let layout = preview.layout;
        let demand = layout.demand(&BTreeSet::from([2, 5]));
        assert_eq!(demand.bytes, 15);
        assert_eq!(demand.required(false), 15);
        assert_eq!(demand.piece_bytes, [16..35]);
        let covered: Vec<_> = layout.covered_files(&demand).collect();
        assert_eq!(covered.iter().map(|f| f.path.as_ref()).collect::<Vec<_>>(),
            [Path::new("b"), Path::new("dir/c"), Path::new("tail")]);
        assert_eq!(layout.demand(&BTreeSet::from([1, 2])).bytes, 20);
        for selected in [BTreeSet::new(), BTreeSet::from([0, 3, 6])] {
            let empty = layout.demand(&selected);
            assert_eq!(empty.bytes, 0);
            assert_eq!(empty.required(false), 0);
            assert!(layout.covered_files(&empty).next().is_none());
        }
    }

    #[test]
    fn disjoint_selected_pieces_can_touch_both_ends_of_one_unselected_file() {
        let layout = manifest(16, &[("first", 5, false), ("middle", 57, false), ("last", 2, false)]).layout;
        let demand = layout.demand(&BTreeSet::from([0, 2]));
        assert_eq!(demand.required(true), 32);
        assert_eq!(demand.required(false), 64);
        assert_eq!(demand.piece_bytes, [0..16, 48..64]);
        let covered: Vec<_> = layout.covered_files(&demand).collect();
        let middle = &covered[1];
        assert_eq!(middle.ranges, [0..11, 43..57]);
        assert_eq!(middle.existing_bytes(0, true), 0);
        assert_eq!(middle.existing_bytes(20, true), 11);
        assert_eq!(middle.existing_bytes(50, true), 18);
        assert_eq!(middle.existing_bytes(9999, true), 25);
        assert_eq!(middle.existing_bytes(20, false), 20);
        assert_eq!(middle.existing_bytes(50, false), 50);
        assert_eq!(middle.existing_bytes(9999, false), 57);
    }

    #[test]
    fn unnamed_single_file_uses_the_same_path_as_the_engine() {
        let preview = preview(b"d4:infod6:lengthi5e12:piece lengthi16384e6:pieces20:01234567890123456789ee").unwrap();
        let demand = preview.layout.demand(&BTreeSet::from([0]));
        assert_eq!(demand.bytes, 5);
        let files: Vec<_> = preview.layout.covered_files(&demand).collect();
        assert_eq!(files[0].path.as_ref(), Path::new("torrent-content"));
        assert_eq!(files[0].ranges, [0..5]);
    }
}
