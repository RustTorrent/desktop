//! A file-relative read-ahead hint from verified top-level MP4 box headers.
//! No parsing of sample data, speculative disk reads or second HTTP request.
use std::{io, pin::Pin, task::{Context, Poll}};

use tokio::io::{AsyncRead, ReadBuf, Take};

pub(crate) fn is_mp4_family(name: &str) -> bool {
    std::path::Path::new(name).extension().and_then(|s| s.to_str()).is_some_and(|ext| {
        ["m4a", "m4b", "mp4", "m4v", "mov"].iter().any(|kind| ext.eq_ignore_ascii_case(kind))
    })
}

pub(super) struct MediaReader {
    pub(super) inner: Take<librqbit::FileStream>,
    probe: Option<Header>,
}

impl MediaReader {
    pub(super) fn new(inner: Take<librqbit::FileStream>, inspect: bool) -> Self {
        Self { inner, probe: inspect.then(Header::default) }
    }
}

impl AsyncRead for MediaReader {
    fn poll_read(
        mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut self.inner).poll_read(cx, buf))?;
        let bytes = &buf.filled()[before..];
        if !bytes.is_empty() && let Some(mut probe) = self.probe.take() {
            let file = self.inner.get_ref();
            let start = file.position() - bytes.len() as u64;
            match probe.inspect(start, bytes, file.len()) {
                Step::More => self.probe = Some(probe),
                Step::Index(offset) => file.hint_opening_index(offset),
                Step::Done => {}
            }
        }
        Poll::Ready(Ok(()))
    }
}

// An eight-byte header can straddle two torrent pieces, even when the
// first read returns just one byte. Extended sizes need eight more bytes.
#[derive(Default)]
struct Header {
    next: u64,
    bytes: [u8; 16],
    boxes: u8,
}

#[derive(Debug, PartialEq)]
enum Step {
    More,
    Index(u64),
    Done,
}

impl Header {
    // The input is the continuous stream starting at byte zero. Only copy
    // header bytes, skipping any alignment box body without allocating it.
    fn inspect(&mut self, start: u64, data: &[u8], size: u64) -> Step {
        while self.boxes < 32 && self.next < 64 * 1024 {
            let prior = start.saturating_sub(self.next);
            if prior >= 16 { return Step::Done; }
            let prior = prior as usize;
            let at = self.next.saturating_sub(start) as usize;
            let Some(chunk) = data.get(at..) else { return Step::More };
            let take = chunk.len().min(16 - prior);
            self.bytes[prior..prior + take].copy_from_slice(&chunk[..take]);
            let have = prior + take;
            if have < 8 { return Step::More; }
            let (len, header) = match u32::from_be_bytes(self.bytes[..4].try_into().unwrap()) {
                0 => return Step::Done, // extends to EOF
                1 if have < 16 => return Step::More,
                1 => (u64::from_be_bytes(self.bytes[8..].try_into().unwrap()), 16),
                short => (u64::from(short), 8),
            };
            if len < header || len > size.saturating_sub(self.next) { return Step::Done; }
            let end = self.next + len;
            match (&self.bytes[4..8], self.boxes) {
                (b"ftyp", 0) if len - header >= 8 && len % 4 == 0 => {}
                (_, 0) => return Step::Done,
                (b"free" | b"skip" | b"wide", _) => {}
                (b"mdat", _) if len > header && size - end >= 8 => {
                    // This is the next box, not necessarily moov. A short
                    // region also covers padding in front of a late index.
                    return Step::Index(end);
                }
                // A front-loaded moov, a fragment or an unknown layout
                // needs no intervention. Let the decoder drive all reads.
                _ => return Step::Done,
            }
            self.next = end;
            self.boxes += 1;
        }
        Step::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TYPE: &[u8] = b"\0\0\0\x18ftypisom\0\0\0\0isommp42";

    fn scan(data: &[u8], size: u64, stride: usize) -> Step {
        let mut header = Header::default();
        for (n, bytes) in data.chunks(stride).enumerate() {
            match header.inspect((n * stride) as u64, bytes, size) {
                Step::More => {}
                result => return result,
            }
        }
        Step::More
    }

    #[test]
    fn a_large_media_box_split_at_every_byte_uses_its_declared_end() {
        let length = (1u64 << 34) + 5;
        let mut data = TYPE.to_vec();
        data.extend_from_slice(b"\0\0\0\x08wide\0\0\0\x0cfree1234\0\0\0\x01mdat");
        data.extend_from_slice(&length.to_be_bytes());
        let end = (data.len() as u64 - 16) + length;
        for stride in 1..=data.len() {
            assert_eq!(scan(&data, end + 8, stride), Step::Index(end), "{stride}");
            assert_eq!(scan(&data, end + 7, stride), Step::Done);
            assert_eq!(scan(&data[..data.len() - 1], end + 8, stride), Step::More);
        }
        data.extend_from_slice(b"\0\0\0\x18mdat");
        assert_eq!(scan(&data, end + 8, data.len()), Step::Index(end));
    }

    #[test]
    fn a_front_index_or_unrecognised_layout_leaves_the_reader_alone() {
        for header in [
            b"\0\0\0\x10moov", b"\0\0\0\x10moof", b"\0\0\0\x10ftyp",
            b"\0\0\0\x10junk", b"\0\0\0\0mdat", b"\0\0\0\x07mdat",
            b"\0\0\0\x08mdat", b"\0\0\0\x07free", b"\xff\xff\xff\xffmdat",
        ] {
            let data = [TYPE, &header[..], b"\0\0\0\x10mdat\0\0\0\x10mdat"].concat();
            for stride in [1, 7, data.len()] {
                assert_eq!(scan(&data, 4096, stride), Step::Done, "{header:?}");
            }
        }
        for size in [0u64, 7, 15, 16, u64::MAX] {
            let data = [TYPE, b"\0\0\0\x01mdat", &size.to_be_bytes()].concat();
            assert_eq!(scan(&data, u64::MAX, 1), Step::Done);
        }
        assert_eq!(scan(b"\0\0\0\x14mdat", 4096, 8), Step::Done);
        assert_eq!(scan(b"\0\0\0\x08ftyp", 4096, 8), Step::Done);
        assert_eq!(scan(&[TYPE, b"\0\x01\0\0skip"].concat(), 1 << 20, 8), Step::Done);
        let many = [TYPE, &b"\0\0\0\x08free".repeat(32), b"\0\0\0\x14mdat"].concat();
        assert_eq!(scan(&many, 4096, 1), Step::Done);
    }

    #[test]
    fn a_small_prefix_skips_padding_and_never_looks_inside_its_payload() {
        let mut data = TYPE.to_vec();
        data.extend_from_slice(b"\0\0\x10\0skip\0\0\0\x10mdat");
        data.resize(TYPE.len() + 4096, 0);
        data.extend_from_slice(b"\0\0\0\x10mdat");
        for stride in [1, 2, 13, 4096, data.len()] {
            assert_eq!(scan(&data, 8192, stride), Step::Index(24 + 4096 + 16));
        }
    }
}
