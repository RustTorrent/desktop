pub(super) mod preview;

// VLC 3's Matroska demuxer can keep the prior DTS for inter-predicted video
// frames when the muxer supplied no DefaultDuration. Only change demuxers
// for the plain, single-track AVC/HEVC layout we can identify.
const EBML: u32 = 0x1a45dfa3;
const SEGMENT: u32 = 0x18538067;
const SEEK_HEAD: u32 = 0x114d9b74;
const INFO: u32 = 0x1549a966;
const TRACKS: u32 = 0x1654ae6b;
const CLUSTER: u32 = 0x1f43b675;
const CUES: u32 = 0x1c53bb6b;
const TAGS: u32 = 0x1254c367;
const CHAPTERS: u32 = 0x1043a770;
const ATTACHMENTS: u32 = 0x1941a469;
const VOID: u32 = 0xec;
const CRC: u32 = 0xbf;
pub(super) const PREFIX_LIMIT: usize = 64 * 1024;

#[derive(Clone, Copy)]
struct Element {
    id: u32,
    start: u64,
    data: u64,
    end: u64,
}

struct Layout {
    tracks: Element,
    cues_offset: Option<u64>,
    plain_segment: bool,
    index_elements: usize,
}

pub(super) struct Header {
    pub(super) packet_clock: bool,
    pub(super) cues_offset: Option<u64>,
}

struct Probe<'a> {
    bytes: &'a [u8],
    remaining: usize,
}

impl<'a> Probe<'a> {
    fn vint(&self, at: &mut usize, id: bool) -> Option<u64> {
        let first = *self.bytes.get(*at)?;
        let width = first.leading_zeros() as usize + 1;
        if width > if id { 4 } else { 8 } {
            return None;
        }
        let end = at.checked_add(width)?;
        let mut value = u64::from(if id {
            first
        } else {
            first ^ (0x80 >> (width - 1))
        });
        for &byte in self.bytes.get(*at + 1..end)? {
            value = (value << 8) | u64::from(byte);
        }
        *at = end;
        // Unknown-length elements cannot be skipped without parsing their contents.
        (id || value != (1u64 << (7 * width)) - 1).then_some(value)
    }

    fn next(&mut self, pos: &mut u64, limit: u64) -> Option<Element> {
        self.remaining = self.remaining.checked_sub(1)?;
        let start = *pos;
        let mut at = usize::try_from(start).ok()?;
        let id = self.vint(&mut at, true)? as u32;
        let size = self.vint(&mut at, false)?;
        let data = at as u64;
        let end = data.checked_add(size)?;
        if end > limit {
            return None;
        }
        *pos = end;
        Some(Element {
            id,
            start,
            data,
            end,
        })
    }

    fn value(&self, e: Element) -> Option<&'a [u8]> {
        self.bytes
            .get(usize::try_from(e.data).ok()?..usize::try_from(e.end).ok()?)
    }

    fn uint(&self, e: Element) -> Option<u64> {
        let b = self.value(e)?;
        (1..=8)
            .contains(&b.len())
            .then(|| b.iter().fold(0, |v, &b| v << 8 | u64::from(b)))
    }

    fn duration(&self, e: Element) -> Option<()> {
        let bytes = self.value(e)?;
        let value = match bytes.len() {
            4 => f64::from(f32::from_be_bytes(bytes.try_into().ok()?)),
            8 => f64::from_be_bytes(bytes.try_into().ok()?),
            _ => return None,
        };
        (value.is_finite() && value > 0.).then_some(())
    }

    fn header(&mut self, e: Element) -> Option<()> {
        let mut doc = false;
        let mut at = e.data;
        while at < e.end {
            let field = self.next(&mut at, e.end)?;
            match field.id {
                0x4282 if !doc && self.value(field)? == b"matroska" => doc = true,
                0x4286 | 0x42f7 if self.uint(field)? == 1 => {}
                0x42f2 if self.uint(field)? == 4 => {}
                0x42f3 if self.uint(field)? == 8 => {}
                0x4287 | 0x4285 if (1..=4).contains(&self.uint(field)?) => {}
                _ if padding(field) => {}
                _ => return None,
            }
        }
        doc.then_some(())
    }

    fn info(&mut self, e: Element) -> Option<()> {
        self.value(e)?;
        let mut at = e.data;
        let mut muxer = false;
        let mut writer = false;
        while at < e.end {
            let f = self.next(&mut at, e.end)?;
            match f.id {
                0x4d80 if !muxer && !std::str::from_utf8(self.value(f)?).ok()?.is_empty() => {
                    muxer = true
                }
                0x5741 if !writer && !std::str::from_utf8(self.value(f)?).ok()?.is_empty() => {
                    writer = true
                }
                0x2ad7b1 if self.uint(f)? > 0 => {} // TimestampScale
                0x73a4 if f.end - f.data == 16 => {} // SegmentUUID, independent of linking
                0x4461 if f.end - f.data == 8 => {} // DateUTC
                0x4489 => self.duration(f)?,
                0x7ba9 => {} // Title
                _ if padding(f) => {}
                _ => return None, // Linked segments, chapter translations or unknown semantics.
            }
        }
        (muxer && writer).then_some(())
    }

    fn video(&mut self, e: Element) -> Option<()> {
        let mut at = e.data;
        let (mut width, mut height) = (false, false);
        while at < e.end {
            let f = self.next(&mut at, e.end)?;
            match f.id {
                0xb0 if !width && self.uint(f)? > 0 => width = true,
                0xba if !height && self.uint(f)? > 0 => height = true,
                0x9a | 0x9d | 0x54b0 | 0x54ba | 0x54b2 | 0x54aa | 0x54bb | 0x54cc | 0x54dd => {
                    self.uint(f)?;
                }
                _ if padding(f) => {}
                _ => return None,
            }
        }
        (width && height).then_some(())
    }

    fn track(&mut self, e: Element) -> Option<()> {
        let mut at = e.data;
        let (mut number, mut uid, mut kind, mut codec, mut video) =
            (false, false, false, false, false);
        while at < e.end {
            let f = self.next(&mut at, e.end)?;
            match f.id {
                0xd7 if !number && self.uint(f)? > 0 => number = true,
                0x73c5 if !uid && self.uint(f)? > 0 => uid = true,
                0x83 if !kind && self.uint(f)? == 1 => kind = true,
                0x86 if !codec
                    && matches!(self.value(f)?, b"V_MPEGH/ISO/HEVC" | b"V_MPEG4/ISO/AVC") =>
                {
                    codec = true
                }
                0xe0 if !video => {
                    self.video(f)?;
                    video = true;
                }
                0xb9 | 0x88 | 0x55aa | 0x9c if self.uint(f)? <= 1 => {}
                0x55ee if self.uint(f)? == 0 => {} // MaxBlockAdditionID
                0x63a2 | 0x536e | 0x22b59c | 0x22b59d | 0x258688 => {} // CodecPrivate, names, language
                _ if padding(f) => {}
                // Includes DefaultDuration, Audio, ContentEncodings and TrackOperation.
                _ => return None,
            }
        }
        (number && uid && kind && codec && video).then_some(())
    }

    fn tracks(&mut self, e: Element) -> Option<()> {
        self.value(e)?;
        let mut at = e.data;
        let mut found = false;
        while at < e.end {
            let f = self.next(&mut at, e.end)?;
            if padding(f) {
                continue;
            }
            if f.id != 0xae || found {
                return None;
            }
            self.track(f)?;
            found = true;
        }
        found.then_some(())
    }

    fn index(&mut self, e: Element, segment: Element) -> Option<Vec<(u32, u64)>> {
        self.value(e)?;
        let mut at = e.data;
        let mut entries = Vec::new();
        while at < e.end {
            let seek = self.next(&mut at, e.end)?;
            if padding(seek) {
                continue;
            }
            if seek.id != 0x4dbb || entries.len() == 64 {
                return None;
            }
            let (mut id, mut offset) = (None, None);
            let mut cursor = seek.data;
            while cursor < seek.end {
                let f = self.next(&mut cursor, seek.end)?;
                match f.id {
                    0x53ab if id.is_none() => {
                        id = Some(u32::from_be_bytes(self.value(f)?.try_into().ok()?))
                    }
                    0x53ac if offset.is_none() => {
                        offset = Some(segment.data.checked_add(self.uint(f)?)?)
                    }
                    _ if padding(f) => {}
                    _ => return None,
                }
            }
            let (id, target) = (id?, offset?);
            if !matches!(id, INFO | TRACKS | CLUSTER | TAGS | CUES | CHAPTERS | ATTACHMENTS)
                || target < e.end
                || target.checked_add(5)? > segment.end
                || entries
                    .iter()
                    .any(|&(other, p)| p == target || (other == id && id != CLUSTER))
            {
                return None;
            }
            entries.push((id, target));
        }
        (entries.iter().any(|&(id, _)| id == INFO) && entries.iter().any(|&(id, _)| id == TRACKS))
            .then_some(entries)
    }

    fn layout(&mut self, len: u64) -> Option<Layout> {
        let mut pos = 0;
        let header = self.next(&mut pos, len)?;
        if header.id != EBML {
            return None;
        }
        self.header(header)?;
        let segment = self.next(&mut pos, len)?;
        if segment.id != SEGMENT || segment.end != len {
            return None;
        }
        pos = segment.data;
        let (mut info, mut tracks, mut cluster) = (false, None, false);
        let mut first = true;
        let mut plain_segment = true;
        let mut index: Option<Vec<(u32, u64)>> = None;
        let mut index_elements = 0;
        while pos < segment.end {
            if pos >= self.bytes.len() as u64 {
                // RFC 9559 §6.3: the first SeekHead indexes non-cluster elements.
                // Accept only a single index whose Info and Tracks we have actually read.
                index.as_ref()?;
                break;
            }
            let e = self.next(&mut pos, segment.end)?;
            if let Some(entries) = &index {
                // An indexed position must be a top-level boundary, not a matching ID
                // hidden in opaque cluster data or a different element at that offset.
                if entries
                    .iter()
                    .any(|&(id, p)| (p == e.start && id != e.id) || (p > e.start && p < e.end))
                {
                    return None;
                }
                if !padding(e) && e.id != CLUSTER && !entries.contains(&(e.id, e.start)) {
                    return None;
                }
            }
            match e.id {
                SEEK_HEAD if first => {
                    let before = self.remaining;
                    let entries = self.index(e, segment)?;
                    index_elements = before - self.remaining;
                    plain_segment = !entries.iter().any(|&(id, _)| matches!(id, CHAPTERS | ATTACHMENTS));
                    index = Some(entries);
                }
                INFO if !info => {
                    self.info(e)?;
                    info = true;
                }
                TRACKS if tracks.is_none() => {
                    self.value(e)?;
                    tracks = Some(e);
                }
                CLUSTER if e.data < e.end => cluster = true,
                CUES | TAGS => {}
                CHAPTERS | ATTACHMENTS => plain_segment = false,
                _ if padding(e) => {}
                _ => return None,
            }
            first &= e.id == CRC;
        }
        if !info || !cluster {
            return None;
        }
        Some(Layout {
            tracks: tracks?,
            cues_offset: index.and_then(|entries| {
                entries.into_iter().find(|&(id, _)| id == CUES).map(|(_, offset)| offset)
            }),
            plain_segment,
            index_elements,
        })
    }
}

fn padding(e: Element) -> bool {
    e.id == VOID || (e.id == CRC && e.end - e.data == 4)
}

/// The SeekHead addresses the container's index independently of its codecs.
/// A valid layout without an indexed Cues element still returns a header.
pub(super) fn inspect_header(prefix: &[u8], file_len: u64) -> Option<Header> {
    if prefix.len() as u64 > file_len {
        return None;
    }
    let bytes = &prefix[..prefix.len().min(PREFIX_LIMIT)];
    let mut probe = Probe {
        bytes,
        remaining: 512,
    };
    let layout = probe.layout(file_len)?;
    Some(Header {
        packet_clock: layout.plain_segment && probe.tracks(layout.tracks).is_some(),
        cues_offset: layout.cues_offset,
    })
}

#[cfg(test)]
fn prefers_packet_clock(prefix: &[u8], file_len: u64) -> bool {
    inspect_header(prefix, file_len).is_some_and(|header| header.packet_clock)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../../../../scripts/fixtures/color-bars-hevc.mkv");
    const HEVC: &[u8] = b"V_MPEGH/ISO/HEVC";
    const AVC: &[u8] = b"V_MPEG4/ISO/AVC";
    const LARGE_CLUSTER: u64 = 4 * 1024 * 1024 * 1024;

    fn element_header(id: u32, size: u64) -> Vec<u8> {
        let mut out: Vec<_> = id
            .to_be_bytes()
            .into_iter()
            .skip_while(|&b| b == 0)
            .collect();
        let width = (1..=8).find(|w| size < (1_u64 << (7 * w)) - 1).unwrap();
        let encoded = ((1_u64 << (7 * width)) | size).to_be_bytes();
        out.extend_from_slice(&encoded[8 - width..]);
        out
    }

    fn field(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = element_header(id, payload.len() as u64);
        out.extend_from_slice(payload);
        out
    }

    fn info(extra: &[u8]) -> Vec<u8> {
        field(
            INFO,
            &[
                field(0x4d80, b"mux"),
                field(0x5741, b"writer"),
                extra.to_vec(),
            ]
            .concat(),
        )
    }

    fn track(codec: &[u8], kind: u8, extra: &[u8]) -> Vec<u8> {
        field(
            0xae,
            &[
                field(0xd7, &[1]),
                field(0x73c5, &[1]),
                field(0x83, &[kind]),
                field(0x86, codec),
                field(0xe0, &[field(0xb0, &[16]), field(0xba, &[9])].concat()),
                extra.to_vec(),
            ]
            .concat(),
        )
    }

    fn index(entries: &[(u32, u64)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (id, position) in entries {
            bytes.extend(field(
                0x4dbb,
                &[
                    field(0x53ab, &id.to_be_bytes()),
                    field(0x53ac, &position.to_be_bytes()),
                ]
                .concat(),
            ));
        }
        field(SEEK_HEAD, &bytes)
    }

    // Only construct the prefix, even when the synthetic cluster is several GiB.
    fn container(prefix: &[u8], unseen: u64) -> (Vec<u8>, u64) {
        let mut bytes = field(EBML, &field(0x4282, b"matroska"));
        bytes.extend(element_header(SEGMENT, prefix.len() as u64 + unseen));
        bytes.extend_from_slice(prefix);
        let len = bytes.len() as u64 + unseen;
        (bytes, len)
    }

    fn unindexed(info: Vec<u8>, tracks: Vec<u8>, other: Vec<u8>, trailing: u64) -> (Vec<u8>, u64) {
        let data = [
            info,
            field(TRACKS, &tracks),
            other,
            element_header(CLUSTER, LARGE_CLUSTER),
        ]
        .concat();
        container(&data, LARGE_CLUSTER + trailing)
    }

    fn indexed(tail_id: u32, adjust: impl FnOnce(&mut Vec<(u32, u64)>)) -> (Vec<u8>, u64) {
        let metadata = info(&[]);
        let tracks = field(TRACKS, &track(AVC, 1, &[]));
        let cluster = element_header(CLUSTER, LARGE_CLUSTER);
        let mut entries = vec![(INFO, 0), (TRACKS, 0), (tail_id, 0)];
        let info_at = index(&entries).len() as u64;
        let tracks_at = info_at + metadata.len() as u64;
        let tail_at = tracks_at + tracks.len() as u64 + cluster.len() as u64 + LARGE_CLUSTER;
        entries[0].1 = info_at;
        entries[1].1 = tracks_at;
        entries[2].1 = tail_at;
        adjust(&mut entries);
        container(
            &[index(&entries), metadata, tracks, cluster].concat(),
            LARGE_CLUSTER + 32,
        )
    }

    fn prefers((prefix, len): (Vec<u8>, u64)) -> bool {
        prefers_packet_clock(&prefix, len)
    }

    #[test]
    fn real_hevc_fixture_needs_only_verified_metadata_and_first_cluster_header() {
        assert!(prefers_packet_clock(FIXTURE, FIXTURE.len() as u64));
        assert!(prefers_packet_clock(&FIXTURE[..4096], FIXTURE.len() as u64));
        assert!(!prefers_packet_clock(
            &FIXTURE[..2800],
            FIXTURE.len() as u64
        ));
        assert!(!prefers_packet_clock(FIXTURE, FIXTURE.len() as u64 - 1));
        assert!(!prefers_packet_clock(FIXTURE, FIXTURE.len() as u64 + 1));
    }

    #[test]
    fn indexed_large_avc_container_with_trailing_cues_needs_no_cluster_payload() {
        assert!(prefers(indexed(CUES, |_| {})));
        assert!(prefers(indexed(TAGS, |_| {})));
        for tail in [CHAPTERS, ATTACHMENTS, SEEK_HEAD, 0x1fff_abcd] {
            assert!(!prefers(indexed(tail, |_| {})));
        }
    }

    #[test]
    fn audio_and_other_codecs_keep_the_native_clock_and_expose_only_the_cues_offset() {
        const MOVIE: &[u8] = include_bytes!("../../../../scripts/fixtures/vfr-avc-aac.mkv");
        let len = MOVIE.len() as u64;
        let mut prefix = MOVIE[..4096].to_vec();
        let cues = MOVIE.len() - 84;
        assert_eq!(MOVIE[cues..cues + 4], CUES.to_be_bytes());
        let header = inspect_header(&prefix, len).unwrap();
        assert_eq!(header.cues_offset, Some(cues as u64));
        assert!(!header.packet_clock);
        assert!(preview::PreviewTrack::from_prefix(&prefix, len).is_some());

        let codec = prefix.windows(AVC.len()).position(|w| w == AVC).unwrap();
        prefix[codec..codec + AVC.len()].copy_from_slice(b"V_MPEG4/ISO/ASP");
        let header = inspect_header(&prefix, len).unwrap();
        assert_eq!(header.cues_offset, Some(cues as u64));
        assert!(!header.packet_clock);
        assert!(preview::PreviewTrack::from_prefix(&prefix, len).is_none());
    }

    #[test]
    fn chapters_and_attachments_keep_native_playback_and_are_never_the_optional_index() {
        // Replace the fixture's Tags entry and top-level element in place.
        // Keep both the real HEVC track and the addresses of its clusters and Cues.
        let chapter = field(0x45b9, &field(0xb6, &[field(0x73c4, &[1]), field(0x91, &[0])].concat()));
        let attachment = field(0x61a7, &[field(0x466e, b"a.txt"), field(0x4660, b"text/plain"),
            field(0x465c, b"a"), field(0x46ae, &[1])].concat());
        let len = FIXTURE.len() as u64;
        let original = inspect_header(&FIXTURE[..4096], len).unwrap();
        assert!(original.packet_clock && original.cues_offset.is_some());
        assert!(preview::PreviewTrack::from_prefix(&FIXTURE[..4096], len).is_some());
        for (kind, mut contents) in [(CHAPTERS, chapter), (ATTACHMENTS, attachment)] {
            let mut prefix = FIXTURE[..4096].to_vec();
            let tags: Vec<_> = prefix.windows(4).enumerate().filter_map(|(i, w)|
                (w == TAGS.to_be_bytes()).then_some(i)).collect();
            let [seek_id, start] = tags[..] else { panic!("expected one reference and one Tags element") };
            let mut end = start as u64;
            let tags = Probe { bytes: &prefix, remaining: 1 }.next(&mut end, len).unwrap();
            let padding = (tags.end - tags.data) as usize - contents.len() - 2;
            contents.extend(field(VOID, &vec![0; padding]));
            prefix[start..end as usize].copy_from_slice(&field(kind, &contents));
            prefix[seek_id..seek_id + 4].copy_from_slice(&kind.to_be_bytes());
            let header = inspect_header(&prefix, len).unwrap();
            assert_eq!(header.cues_offset, original.cues_offset);
            assert!(!header.packet_clock);
            assert!(preview::PreviewTrack::from_prefix(&prefix, len).is_none());

            let (prefix, len) = indexed(kind, |_| {});
            assert_eq!(inspect_header(&prefix, len).unwrap().cues_offset, None);
        }
    }

    #[test]
    fn absent_cues_are_distinct_from_incomplete_or_ambiguous_headers() {
        let (prefix, len) = unindexed(info(&[]), track(AVC, 1, &[]), vec![], 0);
        assert!(inspect_header(&prefix, len).unwrap().cues_offset.is_none());
        for (prefix, len) in [
            indexed(CUES, |entries| entries[2].1 -= 128),
            indexed(CUES, |entries| entries[2].1 = entries[0].1),
            indexed(CUES, |entries| entries[0].0 = CUES),
            indexed(CUES, |entries| entries[2].1 = u64::MAX),
        ] {
            assert!(inspect_header(&prefix, len).is_none());
        }
        let (prefix, len) = indexed(CUES, |_| {});
        assert!(inspect_header(&prefix[..prefix.len() - 1], len).is_none());
    }

    #[test]
    fn index_offsets_must_point_to_unique_top_level_boundaries_within_the_segment() {
        assert!(!prefers(indexed(CUES, |entries| entries[0].1 += 1)));
        assert!(!prefers(indexed(CUES, |entries| entries[2].1 -= 128)));
        assert!(!prefers(
            indexed(CUES, |entries| entries[2].1 = entries[0].1)
        ));
        assert!(!prefers(indexed(CUES, |entries| entries[2].1 = u64::MAX)));
        assert!(!prefers(indexed(CUES, |entries| entries[1].0 = CLUSTER)));
        assert!(!prefers(indexed(CUES, |entries| entries[2].0 = TRACKS)));
        assert!(prefers(indexed(CUES, |entries| entries.swap(0, 2))));
    }

    #[test]
    fn unindexed_large_last_cluster_is_safe_only_if_all_element_headers_are_visible() {
        for codec in [AVC, HEVC] {
            assert!(prefers(unindexed(
                info(&[]),
                track(codec, 1, &[]),
                vec![],
                0
            )));
            assert!(!prefers(unindexed(
                info(&[]),
                track(codec, 1, &[]),
                vec![],
                8
            )));
        }
        for id in [CHAPTERS, ATTACHMENTS, SEEK_HEAD, 0x1fff_abcd] {
            assert!(!prefers(unindexed(
                info(&[]),
                track(HEVC, 1, &[]),
                field(id, &[0]),
                0
            )));
        }
        let complete_cluster = field(CLUSTER, &[0, 1, 2]);
        let top = [
            info(&[]),
            field(TRACKS, &track(HEVC, 1, &[])),
            complete_cluster,
            field(CHAPTERS, &[]),
        ]
        .concat();
        assert!(!prefers(container(&top, 0)));
    }

    #[test]
    fn regular_video_audio_and_complex_metadata_keep_the_native_demuxer() {
        for entry in [
            track(b"V_VP9", 1, &[]),
            track(b"V_AV1", 1, &[]),
            track(b"A_AAC", 2, &[]),
            [track(HEVC, 1, &[]), track(b"A_AAC", 2, &[])].concat(),
            [track(HEVC, 1, &[]), track(AVC, 1, &[])].concat(),
            track(HEVC, 1, &field(0x23e383, &[40])), // DefaultDuration
            track(HEVC, 1, &field(0x6d80, &[])),     // ContentEncodings
            track(HEVC, 1, &field(0x55ee, &[1])),    // Block additions
        ] {
            assert!(!prefers(unindexed(info(&[]), entry, vec![], 0)));
        }
        for metadata in [
            field(0x3cb923, &[1; 16]), // PrevUUID
            field(0x3eb923, &[1; 16]), // NextUUID
            field(0x4444, &[1; 16]),   // SegmentFamily
            field(0x6924, &[]),        // ChapterTranslate
            field(0x4489, &f64::NAN.to_be_bytes()),
            field(0x4489, &f32::INFINITY.to_be_bytes()),
            field(0x4489, &0_f32.to_be_bytes()),
        ] {
            assert!(!prefers(unindexed(
                info(&metadata),
                track(HEVC, 1, &[]),
                vec![],
                0
            )));
        }
    }

    #[test]
    fn invalid_headers_and_probe_budgets_fail_closed() {
        let tracks = field(TRACKS, &track(HEVC, 1, &[]));
        for invalid in [
            vec![],
            vec![0],
            vec![0xff; 24],
            vec![0x1a, 0x45, 0xdf, 0xa3, 0xff],
        ] {
            assert!(!prefers_packet_clock(&invalid, 100));
        }
        let malformed_tracks = [element_header(TRACKS, 3), vec![0xae, 0x84, 0]].concat();
        for body in [
            malformed_tracks,
            field(TRACKS, &[0xae, 0xff]),
            field(TRACKS, &[]),
        ] {
            assert!(!prefers(container(
                &[info(&[]), body, field(CLUSTER, &[1])].concat(),
                0
            )));
        }
        let with_void = |count: usize, size: usize| {
            let mut body = field(VOID, &vec![0; size]).repeat(count);
            body.extend(info(&[]));
            body.extend_from_slice(&tracks);
            body.extend(field(CLUSTER, &[1]));
            container(&body, 0)
        };
        assert!(!prefers(with_void(512, 0)));
        assert!(!prefers(with_void(1, PREFIX_LIMIT)));
    }
}
