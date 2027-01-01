use super::Engine;
use anyhow::{Result, ensure};
use librqbit::{Api, api::TorrentIdOrHash};
use std::ops::Range;

const GROUPS: u32 = 64;

pub(crate) struct PieceGroup {
    pub range: Range<u32>,
    pub verified: u32,
}

pub(crate) struct PieceMap {
    pub file: Option<usize>,
    pub size: u64,
    pub verified_bytes: u64,
    pub readable_prefix: u64,
    pub verified: u32,
    pub count: u32,
    pub groups: Vec<PieceGroup>,
}

impl PieceMap {
    fn sample(
        file: Option<usize>,
        extent: Range<u64>,
        piece_size: u64,
        mut count_bits: impl FnMut(Range<usize>) -> (u32, u32),
        have: impl Fn(usize) -> bool,
    ) -> Self {
        let size = extent.end - extent.start;
        let first = (extent.start / piece_size) as u32;
        let end = if size == 0 {
            first
        } else {
            extent.end.div_ceil(piece_size) as u32
        };
        let count = end - first;
        let group_count = count.min(GROUPS);
        let mut map = Self {
            file,
            size,
            verified_bytes: 0,
            readable_prefix: 0,
            verified: 0,
            count,
            groups: Vec::with_capacity(group_count as usize),
        };
        let mut prefix = 0;
        for i in 0..group_count {
            let boundary =
                |n| first + (u64::from(n) * u64::from(count) / u64::from(group_count)) as u32;
            let range = boundary(i)..boundary(i + 1);
            let (verified, leading) = count_bits(range.start as usize..range.end as usize);
            if prefix == range.start - first {
                prefix += leading;
            }
            map.verified += verified;
            map.groups.push(PieceGroup { range, verified });
        }
        if count != 0 {
            // The first and last piece can also contain bytes from neighbouring files.
            // Clip both edges even when the file fits inside a single piece.
            map.verified_bytes = u64::from(map.verified) * piece_size;
            if have(first as usize) {
                map.verified_bytes -= extent.start % piece_size;
            }
            if have((end - 1) as usize) {
                map.verified_bytes -= u64::from(end) * piece_size - extent.end;
            }
            if prefix > 0 {
                map.readable_prefix =
                    (u64::from(first + prefix) * piece_size).min(extent.end) - extent.start;
            }
        }
        map
    }
}

impl Engine {
    /// Queried on the library worker only while the pieces tab is visible.
    pub(crate) fn piece_map(
        &self,
        id: usize,
        hash: &str,
        file: Option<usize>,
    ) -> Result<Option<PieceMap>> {
        let handle = self.handle(id)?;
        ensure!(
            handle.info_hash().as_string() == hash,
            "La transferencia seleccionada ha cambiado."
        );
        let geometry = handle.with_metadata(|meta| {
            let lengths = meta.lengths();
            let extent = match file {
                Some(i) => {
                    let f = meta.file_infos.get(i).filter(|f| !f.attrs.padding)?;
                    f.offset_in_torrent..f.offset_in_torrent.checked_add(f.len)?
                }
                None => 0..lengths.total_length(),
            };
            Some((extent, u64::from(lengths.default_piece_length())))
        })?;
        let Some((extent, piece_size)) = geometry else {
            return Ok(None);
        };
        let api = Api::new(self.session.clone(), None);
        let Ok((bits, n)) = api.api_dump_haves(TorrentIdOrHash::Hash(handle.info_hash())) else {
            // Checking and failed torrents can temporarily have no verified piece map.
            return Ok(None);
        };
        ensure!(
            piece_size > 0
                && extent.end.div_ceil(piece_size) <= u64::from(n)
                && bits.len() >= n as usize,
            "El índice no corresponde a esta descarga."
        );
        Ok(Some(PieceMap::sample(
            file,
            extent,
            piece_size,
            |range| {
                let slice = &bits[range];
                (slice.count_ones() as u32, slice.leading_ones() as u32)
            },
            |i| bits[i],
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(extent: Range<u64>, pieces: &[bool]) -> PieceMap {
        PieceMap::sample(
            Some(1),
            extent,
            16,
            |r| {
                let bits = &pieces[r];
                (
                    bits.iter().filter(|v| **v).count() as u32,
                    bits.iter().take_while(|v| **v).count() as u32,
                )
            },
            |i| pieces[i],
        )
    }

    #[test]
    fn clips_shared_pieces_to_file_bytes_and_stops_the_prefix_at_the_first_hole() {
        let m = map(13..40, &[true, false, true]);
        assert_eq!(
            (
                m.size,
                m.verified_bytes,
                m.readable_prefix,
                m.verified,
                m.count
            ),
            (27, 11, 3, 2, 3)
        );
        assert_eq!(map(18..21, &[false, true]).verified_bytes, 3);
        assert_eq!(map(18..21, &[false, false]).verified_bytes, 0);
        assert_eq!(map(18..21, &[false, true]).readable_prefix, 3);
        assert_eq!(map(29..29, &[]).count, 0);
    }

    #[test]
    fn groups_a_large_torrent_without_losing_or_duplicating_pieces() {
        let bits: Vec<bool> = (0..100_001).map(|i| i % 4 != 0).collect();
        let m = map(16..(bits.len() as u64 * 16 - 4), &bits);
        assert_eq!(
            (m.groups.len(), m.verified, m.count, m.readable_prefix),
            (64, 75_000, 100_000, 48)
        );
        assert_eq!(m.groups.first().unwrap().range.start, 1);
        assert_eq!(m.groups.last().unwrap().range.end, 100_001);
        assert!(
            m.groups
                .windows(2)
                .all(|p| p[0].range.end == p[1].range.start)
        );
    }
}
