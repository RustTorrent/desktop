use std::{sync::Arc, time::Duration};

use librqbit::ManagedTorrent;

const CUES: &[u8; 4] = &[0x1c, 0x53, 0xbb, 0x6b];

// Return how many bytes must be available to follow this optional pointer.
// An invalid pointer is left to the demuxer. A partial header cannot prove availability.
fn index_length(bytes: &[u8], remaining: u64) -> Option<u64> {
    if !bytes.starts_with(CUES) { return None; }
    let first = *bytes.get(4)?;
    let width = first.leading_zeros() as usize + 1;
    if width > 8 { return None; }
    let header = 4 + width;
    if header as u64 > remaining { return None; }
    if bytes.len() < header { return None; }
    let mut size = u64::from(first ^ (0x80 >> (width - 1)));
    for byte in &bytes[5..header] { size = (size << 8) | u64::from(*byte); }
    if size == (1u64 << (7 * width)) - 1 { return None; }
    let end = header as u64 + size;
    (end <= remaining).then_some(end)
}

// None means inconclusive. Only a known gap may short-circuit an opening
// request, and only a complete index justifies reopening a playing movie.
pub(super) async fn index_verified(
    torrent: &Arc<ManagedTorrent>, file: usize, start: u64, remaining: u64,
) -> Option<bool> {
    if remaining < 5 { return None; }
    if !torrent.file_range_verified(file, start, 5)? { return Some(false); }
    // Active streams can hold all the storage permits while waiting for peers.
    // Keep an optional lookup from holding up a seek behind those streams.
    let bytes = tokio::time::timeout(Duration::from_millis(100),
        torrent.read_verified_window(file, start, 12)).await.ok()?.ok()?;
    if bytes.starts_with(CUES) {
        let width = bytes.get(4)?.leading_zeros() as usize + 1;
        if width <= 8 && bytes.len() < 4 + width && 4 + width <= remaining as usize {
            return Some(false);
        }
    }
    torrent.file_range_verified(file, start, index_length(&bytes, remaining)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_the_whole_index_even_if_its_header_is_in_the_preceding_piece() {
        let header = |size: &[u8]| [CUES.as_slice(), size].concat();
        assert_eq!(index_length(&header(&[0x40, 0xfe]), 512), Some(260));
        assert_eq!(index_length(&header(&[0x40]), 512), None);
        assert_eq!(index_length(&header(&[0x80]), 5), Some(5));
        for invalid in [header(&[0]), header(&[0xff]), header(&[0x40, 250]), vec![0; 9]] {
            assert_eq!(index_length(&invalid, 32), None);
        }
    }
}
