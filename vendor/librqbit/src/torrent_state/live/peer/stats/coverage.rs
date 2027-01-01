use super::snapshot::PeerCoverage;
use crate::{chunk_tracker::ChunkTracker, torrent_state::live::peer::LivePeerState};

struct MissingWord {
    index: usize,
    mask: u64,
    unannounced: u64,
}

/// Built once for the peer inspector. A partial peer only needs to visit
/// words containing a missing selected piece. The masks are in wire bit order.
#[derive(Default)]
pub(crate) struct SelectionCoverage {
    words: Vec<MissingWord>,
    pub(crate) summary: PeerCoverage,
}

impl SelectionCoverage {
    pub(crate) fn from_chunks(chunks: &ChunkTracker, total: u32) -> Self {
        if chunks.get_hns().finished() {
            return Self::default();
        }
        Self::from_bitmaps(
            chunks.get_selected_pieces().as_raw_slice(),
            chunks.get_have_pieces().as_bytes(),
            total,
        )
    }

    fn from_bitmaps(selected: &[u8], verified: &[u8], total: u32) -> Self {
        let mut coverage = Self::default();
        for index in 0..total.div_ceil(64) as usize {
            // Drop unused low bits of the last wire byte, even for a bitfield
            // whose allocator left nonzero bits beyond the torrent length.
            let real_bits = (total as usize - index * 64).min(64);
            let mask = word_at(selected, index) & !word_at(verified, index)
                & (u64::MAX << (64 - real_bits));
            if mask != 0 {
                coverage.summary.missing += mask.count_ones();
                coverage.words.push(MissingWord { index, mask, unannounced: mask });
            }
        }
        coverage
    }

    pub(crate) fn add_peer(&mut self, peer: &LivePeerState, total: u32) -> Option<u32> {
        let complete = peer.seeder?;
        if complete {
            self.summary.announced = self.summary.missing;
            return Some(self.summary.missing);
        }
        if peer.available_pieces == 0 || self.summary.missing == 0 {
            return Some(0);
        }
        let bits = peer.bitfield.as_raw_slice();
        if self.summary.announced == self.summary.missing {
            if self.summary.missing == total {
                return Some(peer.available_pieces);
            }
            return Some(self.words.iter().map(|word| {
                (word_at(bits, word.index) & word.mask).count_ones()
            }).sum());
        }
        let mut useful = 0;
        for word in &mut self.words {
            let offered = word_at(bits, word.index) & word.mask;
            useful += offered.count_ones();
            self.summary.announced += (word.unannounced & offered).count_ones();
            word.unannounced &= !offered;
        }
        Some(useful)
    }
}

fn word_at(bytes: &[u8], index: usize) -> u64 {
    let Some(tail) = bytes.get(index.saturating_mul(8)..) else {
        return 0;
    };
    if let Some(word) = tail.first_chunk::<8>() {
        return u64::from_be_bytes(*word);
    }
    let mut word = [0; 8];
    word[..tail.len()].copy_from_slice(tail);
    u64::from_be_bytes(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_bitmaps_only_supply_their_actual_words() {
        let mut selected = [0; 17];
        selected[8] = 0x80;
        selected[16] = 0x80;
        let mut short = [0; 9];
        short[8] = 0x80;
        let coverage = SelectionCoverage::from_bitmaps(&selected, &short, 129);
        assert_eq!(coverage.summary.missing, 1);
        let missing = &coverage.words[0];
        assert_eq!(missing.index, 2);
        assert_eq!(word_at(&short, missing.index) & missing.mask, 0);
        assert_eq!(word_at(&[], 10), 0);
    }
}
