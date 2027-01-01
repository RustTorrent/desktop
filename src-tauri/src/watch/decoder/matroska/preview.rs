//! Assemble one independently decodable range of a verified Matroska video.
//! Offsets are file offsets. No lookup searches for an EBML signature inside frame bytes.
use super::{CLUSTER, CUES, Element, INFO, PREFIX_LIMIT, Probe, TRACKS, padding};

pub(crate) const WINDOW_LIMIT: usize = 8 * 1024 * 1024;
pub(crate) const CUES_LIMIT: usize = 512 * 1024;
const FRAME_LIMIT: usize = 600;
const BLOCK: u32 = 0xa3;
const TIMESTAMP: u32 = 0xe7;

/// Longer than every ordinary interval in all three copies combined.
pub(crate) fn marker_gap_ms(frames: usize) -> i64 {
    (3 * frames as i64 + 32) * 100
}

enum Codec {
    Avc,
    Hevc,
}

pub(crate) struct PreviewTrack {
    header: Vec<u8>,
    tracks: Vec<u8>,
    codec: Codec,
    nal_length: usize,
    width: u32,
    height: u32,
    number: u64,
    audio_tracks: Vec<u64>,
    scale_ns: u64,
    segment_start: u64,
    file_len: u64,
    first_cluster: u64,
    cues: Option<u64>,
}

pub(crate) struct PreviewGop {
    /// One complete GOP between two IDR-starting prefixes. Two distinctive PTS
    /// intervals surround the requested picture. Separate gaps delimit the
    /// complete GOP so the decoder can identify pictures from that copy alone.
    pub bytes: Vec<u8>,
    /// Source presentation times, in display order, including the first IDR.
    pub timestamps_us: Vec<i64>,
    pub selected: usize,
}

struct Packet<'a> {
    block: &'a [u8],
    time_offset: usize,
    ticks: u64,
}

fn guard_prefix_len(packets: &[Packet<'_>], sorted_ticks: &[u64]) -> usize {
    // Feed the decoder enough pictures to warm up before the marker and drain
    // it afterwards. End on a boundary shared by decode and presentation order:
    // cutting before a reordered B picture would leave a hole in this prefix.
    let mut latest = 0;
    for (i, packet) in packets.iter().enumerate() {
        latest = latest.max(packet.ticks);
        if i + 1 >= 8 && latest == sorted_ticks[i] {
            return i + 1;
        }
    }
    packets.len()
}

fn children<'a>(
    probe: &mut Probe<'a>,
    parent: Element,
    mut read: impl FnMut(&mut Probe<'a>, Element) -> Option<()>,
) -> Option<()> {
    let mut at = parent.data;
    while at < parent.end {
        let child = probe.next(&mut at, parent.end)?;
        read(probe, child)?;
    }
    Some(())
}

fn element<'a>(probe: &Probe<'a>, e: Element) -> Option<&'a [u8]> {
    probe
        .bytes
        .get(usize::try_from(e.start).ok()?..usize::try_from(e.end).ok()?)
}

struct VideoEntry {
    tracks: Vec<u8>,
    number: u64,
    codec: Codec,
    nal_length: usize,
    dimensions: (u32, u32),
}

fn track_layout(probe: &mut Probe<'_>, tracks: Element) -> Option<(VideoEntry, Vec<u64>)> {
    let mut video = None;
    let mut identities = Vec::new();
    let mut audio = Vec::new();
    children(probe, tracks, |p, e| {
        if padding(e) {
            return Some(());
        }
        if e.id != 0xae || identities.len() >= 32 {
            return None;
        }
        let (mut number, mut uid, mut kind, mut codec, mut config, mut dimensions) =
            (None, None, None, None, None, None);
        let (mut has_audio, mut delay) = (false, false);
        let mut entry = Vec::new();
        children(p, e, |p, field| {
            match field.id {
                0xd7 if number.is_none() => number = Some(p.uint(field)?),
                0x73c5 if uid.is_none() => uid = Some(p.uint(field)?),
                0x83 if kind.is_none() => kind = Some(p.uint(field)?),
                0x86 if codec.is_none() => codec = Some(p.value(field)?),
                0x63a2 if config.is_none() => config = Some(p.value(field)?),
                0xe0 if dimensions.is_none() => dimensions = Some(video_geometry(p, field)?),
                0xe1 if !has_audio => {
                    p.value(field)?;
                    has_audio = true;
                }
                0x56aa | 0x56bb => delay |= p.uint(field)? > 0, // CodecDelay, SeekPreRoll
                // Native playback uses the real track. The synthetic input has
                // its own timeline, so leave the original DefaultDuration out.
                0x23e383 if p.uint(field)? > 0 => return Some(()),
                0xb9 | 0x88 | 0x55aa | 0x9c if p.uint(field)? <= 1 => {}
                0x55ee if p.uint(field)? == 0 => {}
                0x536e | 0x22b59c | 0x22b59d | 0x258688 => {}
                _ if padding(field) => return Some(()),
                _ => return None,
            }
            entry.extend(element(p, field)?);
            Some(())
        })?;
        let (number, uid, kind, codec) = (number?, uid?, kind?, codec?);
        if number == 0 || uid == 0 || identities.iter().any(|&(n, u)| n == number || u == uid) {
            return None;
        }
        identities.push((number, uid));
        match kind {
            1 if video.is_none() && !has_audio && !delay => {
                let codec = match codec {
                    b"V_MPEG4/ISO/AVC" => Codec::Avc,
                    b"V_MPEGH/ISO/HEVC" => Codec::Hevc,
                    _ => return None,
                };
                let dimensions = dimensions?;
                let nal_length = codec.length_size(config?, dimensions)?;
                let mut track = Vec::new();
                put(&mut track, 0xae, &entry);
                let mut tracks = Vec::new();
                put(&mut tracks, TRACKS, &track);
                video = Some(VideoEntry {
                    tracks,
                    number,
                    codec,
                    nal_length,
                    dimensions,
                });
            }
            2 if has_audio && dimensions.is_none() && codec.starts_with(b"A_") => {
                audio.push(number)
            }
            _ => return None, // Subtitle/alternate video or complex track layout.
        }
        Some(())
    })?;
    Some((video?, audio))
}

impl PreviewTrack {
    pub(crate) fn from_prefix(prefix: &[u8], file_len: u64) -> Option<Self> {
        if prefix.len() as u64 > file_len {
            return None;
        }
        let bytes = &prefix[..prefix.len().min(PREFIX_LIMIT)];
        let mut probe = Probe {
            bytes,
            remaining: 1024,
        };
        let layout = probe.layout(file_len)?;
        if !layout.plain_segment {
            return None;
        }
        let (video, audio_tracks) = track_layout(&mut probe, layout.tracks)?;
        let mut probe = Probe {
            bytes,
            // The validated SeekHead is shared with layout inspection. Charge
            // its entries once against this preview's metadata limit.
            remaining: 512_usize.checked_sub(layout.index_elements)?,
        };
        let mut at = 0;
        let header_element = probe.next(&mut at, file_len)?;
        let header = element(&probe, header_element)?.to_vec();
        let segment = probe.next(&mut at, file_len)?;
        let mut segment_at = segment.data;
        let (mut scale, mut saw_info) = (None, false);
        let cluster = loop {
            let e = probe.next(&mut segment_at, segment.end)?;
            match e.id {
                CLUSTER => break e.start,
                INFO => {
                    saw_info = true;
                    children(&mut probe, e, |p, f| {
                        if f.id == 0x2ad7b1 && scale.replace(p.uint(f)?).is_some() {
                            return None;
                        }
                        Some(())
                    })?;
                }
                _ => {}
            }
        };
        if !saw_info {
            return None;
        }
        Some(Self {
            header,
            tracks: video.tracks,
            codec: video.codec,
            nal_length: video.nal_length,
            width: video.dimensions.0,
            height: video.dimensions.1,
            number: video.number,
            audio_tracks,
            scale_ns: scale.unwrap_or(1_000_000),
            segment_start: segment.data,
            file_len,
            first_cluster: cluster,
            cues: layout.cues_offset,
        })
    }

    pub(crate) fn first_cluster(&self) -> u64 {
        self.first_cluster
    }

    pub(crate) fn dimensions(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub(crate) fn cues_offset(&self) -> Option<u64> {
        self.cues
    }

    /// Read the furthest cue at or before the target. The file offset returned must
    /// point to an actual cluster with an independently decodable picture.
    pub(crate) fn cluster_from_cues(&self, bytes: &[u8], target_ms: i64) -> Option<u64> {
        let mut p = Probe {
            bytes: &bytes[..bytes.len().min(CUES_LIMIT)],
            remaining: 48_000,
        };
        let mut at = 0;
        let cues = p.next(&mut at, self.file_len.checked_sub(self.cues?)?)?;
        if cues.id != CUES {
            return None;
        }
        let target_ns = u128::try_from(target_ms).ok()? * 1_000_000;
        let mut last = None;
        let mut cursor = cues.data;
        while cursor < cues.end {
            let point = p.next(&mut cursor, cues.end)?;
            if padding(point) {
                continue;
            }
            if point.id != 0xbb {
                return None;
            }
            let (mut time, mut position) = (None, None);
            children(&mut p, point, |p, f| {
                match f.id {
                    0xb3 if time.is_none() => time = Some(p.uint(f)?),
                    0xb7 => {
                        let (mut track, mut offset) = (None, None);
                        children(p, f, |p, v| {
                            match v.id {
                                0xf7 if track.is_none() => track = Some(p.uint(v)?),
                                0xf1 if offset.is_none() => offset = Some(p.uint(v)?),
                                // CueRelativePosition and CueBlockNumber do not change the cluster offset.
                                0xf0 | 0x5378 | 0xb2 => {
                                    p.uint(v)?;
                                }
                                _ if padding(v) => {}
                                _ => return None,
                            }
                            Some(())
                        })?;
                        let track = track?;
                        if self.audio_tracks.contains(&track) {
                            return Some(());
                        }
                        if track != self.number || position.is_some() {
                            return None;
                        }
                        position = Some(self.segment_start.checked_add(offset?)?);
                    }
                    _ if padding(f) => {}
                    _ => return None,
                }
                Some(())
            })?;
            let time = time?;
            let Some(offset) = position else {
                continue;
            };
            if offset < self.first_cluster
                || offset >= self.file_len
                || last.is_some_and(|(t, p)| time < t || offset < p)
            {
                return None;
            }
            if u128::from(time) * u128::from(self.scale_ns) > target_ns {
                break;
            }
            last = Some((time, offset));
        }
        last.map(|(_, offset)| offset)
    }

    /// The caller supplies only locally verified bytes, starting at first_cluster()
    /// or at a CueClusterPosition. Missing bytes never become an artificial EOF.
    pub(crate) fn preview(&self, window: &[u8], offset: u64, target_ms: i64) -> Option<PreviewGop> {
        if offset < self.first_cluster {
            return None;
        }
        let end = self.file_len.checked_sub(offset)?;
        let bytes = &window[..window.len().min(WINDOW_LIMIT)];
        let mut p = Probe {
            bytes,
            remaining: 8192,
        };
        let target_ns = u128::try_from(target_ms).ok()? * 1_000_000;
        let mut packets = Vec::new();
        let mut at = 0;
        while at < end {
            let e = p.next(&mut at, end)?;
            if e.id != CLUSTER {
                if e.start == 0 || !(matches!(e.id, CUES | super::TAGS) || padding(e)) {
                    return None;
                }
                continue;
            }
            let mut cursor = e.data;
            let mut base = None;
            while cursor < e.end {
                let field = p.next(&mut cursor, e.end)?;
                match field.id {
                    TIMESTAMP if base.is_none() => base = Some(p.uint(field)?),
                    BLOCK => {
                        let block = p.value(field)?;
                        let block_probe = Probe {
                            bytes: block,
                            remaining: 0,
                        };
                        let mut time_offset = 0;
                        let number = block_probe.vint(&mut time_offset, false)?;
                        if self.audio_tracks.contains(&number) {
                            continue;
                        }
                        if number != self.number {
                            return None;
                        }
                        let delta = i16::from_be_bytes(
                            block.get(time_offset..time_offset + 2)?.try_into().ok()?,
                        );
                        let flags = *block.get(time_offset + 2)?;
                        // A laced, invisible or discardable picture needs different presentation semantics.
                        if flags & !0x80 != 0 {
                            return None;
                        }
                        let is_idr = self
                            .codec
                            .idr(block.get(time_offset + 3..)?, self.nal_length)?;
                        let ticks = base?.checked_add_signed(i64::from(delta))?;
                        if is_idr {
                            if flags & 0x80 == 0 {
                                return None;
                            }
                            if u128::from(ticks) * u128::from(self.scale_ns) > target_ns {
                                return self.finish(&packets, target_ns, Some(ticks));
                            }
                            packets.clear();
                        } else if flags & 0x80 != 0 {
                            // A CRA/recovery point can have leading pictures from the previous GOP.
                            return None;
                        } else if packets.is_empty() {
                            continue;
                        }
                        if packets.len() >= FRAME_LIMIT {
                            return None;
                        }
                        packets.push(Packet {
                            block,
                            time_offset,
                            ticks,
                        });
                    }
                    0xa7 | 0xab => {
                        p.uint(field)?;
                    } // Position, PrevSize
                    0xa0 => {
                        // An audio BlockGroup may carry discard padding or a duration.
                        // Drop the complete group; video groups need their own reference semantics.
                        let mut number = None;
                        children(&mut p, field, |p, f| {
                            if f.id == 0xa1 {
                                if number.is_some() {
                                    return None;
                                }
                                let block = Probe {
                                    bytes: p.value(f)?,
                                    remaining: 0,
                                };
                                number = Some(block.vint(&mut 0, false)?);
                            }
                            Some(())
                        })?;
                        if !self.audio_tracks.contains(&number?) {
                            return None;
                        }
                    }
                    _ if padding(field) => {}
                    _ => return None,
                }
            }
        }
        // The final GOP has no following IDR. Require a decoded timestamp above the
        // requested point so a missing/corrupt tail or an unbounded last frame cannot match.
        self.finish(&packets, target_ns, None)
    }

    fn finish(
        &self,
        packets: &[Packet<'_>],
        target_ns: u128,
        end_ticks: Option<u64>,
    ) -> Option<PreviewGop> {
        let start = packets.first()?.ticks;
        let mut times: Vec<_> = packets.iter().map(|p| p.ticks).collect();
        times.sort_unstable();
        if times[0] != start
            || times.windows(2).any(|p| p[0] == p[1])
            || end_ticks.is_some_and(|end| times.last().is_some_and(|&last| last >= end))
        {
            return None;
        }
        let scale = u128::from(self.scale_ns);
        let count = times.partition_point(|&time| u128::from(time) * scale <= target_ns);
        let selected = count.checked_sub(1)?;
        if count == times.len()
            && end_ticks.is_none()
            && u128::from(times[selected]) * scale != target_ns
        {
            return None;
        }
        let timestamps_us: Vec<i64> = times
            .iter()
            .map(|&t| i64::try_from(u128::from(t) * scale / 1000).ok())
            .collect::<Option<_>>()?;
        if timestamps_us.windows(2).any(|p| p[0] >= p[1]) {
            return None;
        }
        let prefix_len = guard_prefix_len(packets, &times);
        let picture_count = packets.len() + 2 * prefix_len;
        if picture_count as u64 * u64::from(self.width) * u64::from(self.height) > 1_000_000_000 {
            return None;
        }
        let mut info = Vec::new();
        // At 100 ms per tick the whole guarded timeline fits the signed i16
        // block offsets of one cluster, including reordered B pictures at the marker.
        put_uint(&mut info, 0x2ad7b1, 100_000_000);
        put(&mut info, 0x4d80, b"RustTorrent");
        put(&mut info, 0x5741, b"RustTorrent");
        let mut body = Vec::new();
        put(&mut body, INFO, &info);
        body.extend(&self.tracks);
        let mut cluster = Vec::new();
        put_uint(&mut cluster, TIMESTAMP, 0);
        let marker = prefix_len + selected;
        let end = prefix_len + packets.len();
        let gap = (marker_gap_ms(packets.len()) / 100) as u64;
        // Half a guard still exceeds all ordinary intervals in one run.
        // Larger jumps can make VLC 3 discard reordered pictures at the edges.
        let boundary = gap / 2;
        let prefix = &packets[..prefix_len];
        for (base, run) in [(0, prefix), (prefix_len, packets), (end, prefix)] {
            for packet in run {
                let rank = base + times.binary_search(&packet.ticks).ok()?;
                let ticks = rank as u64
                    + u64::from(rank >= prefix_len) * boundary
                    + u64::from(rank >= marker) * gap
                    + u64::from(rank > marker) * 2 * gap
                    + u64::from(rank >= end) * boundary;
                put_header(&mut cluster, BLOCK, packet.block.len());
                cluster.extend(&packet.block[..packet.time_offset]);
                cluster.extend(i16::try_from(ticks).ok()?.to_be_bytes());
                cluster.extend(&packet.block[packet.time_offset + 2..]);
            }
        }
        put(&mut body, CLUSTER, &cluster);
        let mut bytes = self.header.clone();
        put(&mut bytes, super::SEGMENT, &body);
        Some(PreviewGop {
            bytes,
            timestamps_us,
            selected,
        })
    }
}

fn video_geometry(probe: &mut Probe<'_>, video: Element) -> Option<(u32, u32)> {
    let (mut width, mut height, mut display_width, mut display_height) = (None, None, None, None);
    children(probe, video, |p, field| {
        match field.id {
            0xb0 => width = Some(u32::try_from(p.uint(field)?).ok()?),
            0xba => height = Some(u32::try_from(p.uint(field)?).ok()?),
            0x54b0 if display_width.is_none() => {
                display_width = Some(u32::try_from(p.uint(field)?).ok()?)
            }
            0x54ba if display_height.is_none() => {
                display_height = Some(u32::try_from(p.uint(field)?).ok()?)
            }
            0x9a if matches!(p.uint(field)?, 0 | 2) => {} // Unspecified or progressive.
            0x55b0 => {
                children(p, field, |p, color| {
                    // Common SDR broadcast range. Keep the original Colour metadata in the video entry.
                    (padding(color) || (color.id == 0x55b9 && p.uint(color)? == 1)).then_some(())
                })?;
            }
            0x9d | 0x54b2 | 0x54aa | 0x54bb | 0x54cc | 0x54dd if p.uint(field)? == 0 => {}
            _ if padding(field) => {}
            _ => return None,
        }
        Some(())
    })?;
    let (width, height) = (width?, height?);
    if display_width.unwrap_or(width) != width || display_height.unwrap_or(height) != height {
        return None;
    }
    bounded_geometry(width, height)
}

fn bounded_geometry(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0
        && height > 0
        && width.max(height) <= 4096
        && u64::from(width) * u64::from(height) <= 4096 * 2160)
        .then_some((width, height))
}

struct Bits {
    rbsp: Vec<u8>,
    at: usize,
}

impl Bits {
    fn new(ebsp: &[u8]) -> Option<Self> {
        let mut zeros = 0;
        let mut rbsp = Vec::with_capacity(ebsp.len());
        for (i, &byte) in ebsp.iter().enumerate() {
            if zeros == 2 && byte == 3 {
                if *ebsp.get(i + 1)? > 3 {
                    return None;
                }
                zeros = 0;
                continue;
            }
            rbsp.push(byte);
            zeros = if byte == 0 { (zeros + 1).min(2) } else { 0 };
        }
        Some(Self { rbsp, at: 0 })
    }

    fn take(&mut self, n: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..n {
            value =
                (value << 1) | u32::from((self.rbsp.get(self.at / 8)? >> (7 - self.at % 8)) & 1);
            self.at += 1;
        }
        Some(value)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.at = self.at.checked_add(n)?;
        (self.at <= self.rbsp.len() * 8).then_some(())
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.take(1)? == 0 {
            zeros += 1;
            if zeros > 30 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.take(zeros)?)
    }
}

/// Read coded and visible geometry from the actual decoder configuration. A container
/// can declare small PixelWidth/PixelHeight while supplying a much larger SPS.
fn sps_dimensions(nal: &[u8], hevc: bool) -> Option<(u32, u32)> {
    let mut b = Bits::new(nal.get(if hevc { 2.. } else { 1.. })?)?;
    let (w, h, cropped) = if hevc {
        b.skip(4)?; // SPS VPS id
        let layers = b.take(3)? as usize;
        if layers > 6 {
            return None;
        }
        b.skip(1 + 96)?; // temporal nesting and general profile_tier_level
        let mut flags = [(0, 0); 6];
        for item in &mut flags[..layers] {
            *item = (b.take(1)?, b.take(1)?);
        }
        if layers != 0 {
            b.skip(2 * (8 - layers))?;
        }
        for &(profile, level) in &flags[..layers] {
            b.skip(88 * profile as usize + 8 * level as usize)?;
        }
        b.ue()?; // SPS id
        if b.ue()? != 1 {
            return None;
        } // 4:2:0 only
        (b.ue()?, b.ue()?, b.take(1)? != 0)
    } else {
        let profile = b.take(8)?;
        b.skip(16)?;
        b.ue()?; // SPS id
        match profile {
            66 | 77 | 88 => {}
            100 | 110 => {
                if b.ue()? != 1 || b.ue()? > 2 || b.ue()? > 2 {
                    return None;
                }
                b.skip(1)?;
                if b.take(1)? != 0 {
                    return None;
                } // Custom scaling matrices
            }
            _ => return None,
        }
        b.ue()?; // log2_max_frame_num_minus4
        match b.ue()? {
            0 => {
                b.ue()?;
            }
            2 => {}
            _ => return None,
        }
        if b.ue()? > 16 {
            return None;
        }
        b.skip(1)?;
        let width = b.ue()?.checked_add(1)?.checked_mul(16)?;
        let height = b.ue()?.checked_add(1)?.checked_mul(16)?;
        if b.take(1)? == 0 {
            return None;
        } // Field-coded/interlaced
        b.skip(1)?;
        (width, height, b.take(1)? != 0)
    };
    bounded_geometry(w, h)?;
    let (w, h) = if cropped {
        let x = b.ue()?.checked_add(b.ue()?)?.checked_mul(2)?;
        let y = b.ue()?.checked_add(b.ue()?)?.checked_mul(2)?;
        (w.checked_sub(x)?, h.checked_sub(y)?)
    } else {
        (w, h)
    };
    if hevc && (b.ue()? > 2 || b.ue()? > 2) {
        return None;
    }
    bounded_geometry(w, h)
}

impl Codec {
    fn length_size(&self, config: &[u8], dimensions: (u32, u32)) -> Option<usize> {
        if config.first() != Some(&1) {
            return None;
        }
        let length = match self {
            Self::Avc => {
                let mut at = 6;
                let sps = *config.get(5)? & 31;
                if sps == 0 {
                    return None;
                }
                for _ in 0..sps {
                    if sps_dimensions(config_nal(config, &mut at, 7, false)?, false)? != dimensions
                    {
                        return None;
                    }
                }
                let pps = *config.get(at)?;
                at += 1;
                if pps == 0 {
                    return None;
                }
                for _ in 0..pps {
                    config_nal(config, &mut at, 8, false)?;
                }
                // High-profile avcC may carry chroma/bit-depth fields followed
                // by SPS extensions. Additional SPS variants need a new geometry check.
                let tail = config.get(at..)?;
                if !(tail.is_empty() || (tail.len() == 4 && tail[3] == 0)) {
                    return None;
                }
                config[4]
            }
            Self::Hevc => {
                let mut at = 23;
                let mut present = 0u8;
                for _ in 0..*config.get(22)? {
                    let kind = config.get(at)? & 0x3f;
                    if !matches!(kind, 32..=34 | 39 | 40) {
                        return None;
                    }
                    let count = u16::from_be_bytes(config.get(at + 1..at + 3)?.try_into().ok()?);
                    at += 3;
                    for _ in 0..count {
                        let nal = config_nal(config, &mut at, kind, true)?;
                        if kind == 33 && sps_dimensions(nal, true)? != dimensions {
                            return None;
                        }
                        if matches!(kind, 39 | 40) {
                            ordinary_sei(nal.get(2..)?)?;
                        }
                        if (32..=34).contains(&kind) {
                            present |= 1 << (kind - 32);
                        }
                    }
                }
                if at != config.len() || present != 7 {
                    return None;
                }
                config[21]
            }
        };
        let width = usize::from((length & 3) + 1);
        (width != 3).then_some(width)
    }

    /// Only IDR starts a new group. CRA, leading pictures, layered streams and
    /// containers with multiple access units per block are outside this reader.
    fn idr(&self, mut bytes: &[u8], width: usize) -> Option<bool> {
        let mut key = None;
        let mut units = 0usize;
        while !bytes.is_empty() {
            units += 1;
            if units > 1024 {
                return None;
            }
            let n = bytes
                .get(..width)?
                .iter()
                .fold(0usize, |n, &b| (n << 8) | usize::from(b));
            let (nal, rest) = bytes.get(width..)?.split_at_checked(n)?;
            bytes = rest;
            let first = *nal.first()?;
            if first & 0x80 != 0 {
                return None;
            }
            let (is_key, first_slice) = match self {
                Self::Hevc => {
                    let second = *nal.get(1)?;
                    if first & 1 != 0 || second >> 3 != 0 || second & 7 == 0 {
                        return None;
                    }
                    let kind = (first >> 1) & 0x3f;
                    match kind {
                        0 | 1 | 19 | 20 => (matches!(kind, 19 | 20), nal.get(2)? & 0x80 != 0),
                        35..=38 => continue,
                        39 | 40 => {
                            ordinary_sei(nal.get(2..)?)?;
                            continue;
                        }
                        _ => return None,
                    }
                }
                Self::Avc => match first & 0x1f {
                    1 | 5 => (first & 0x1f == 5, nal.get(1)? & 0x80 != 0), // first_mb_in_slice == 0 (ue(v)).
                    9..=12 => continue,
                    6 => {
                        ordinary_sei(nal.get(1..)?)?;
                        continue;
                    }
                    _ => return None,
                },
            };
            if first_slice != key.is_none() || key.is_some_and(|k| k != is_key) {
                return None;
            }
            key = Some(is_key);
        }
        key
    }
}

/// Keep timing and encoder-identification messages. Rotation, HDR metadata,
/// frame packing and other messages can require a different presentation path.
fn ordinary_sei(payload: &[u8]) -> Option<()> {
    if payload.len() > 65_536 {
        return None;
    }
    let data = Bits::new(payload)?.rbsp;
    let mut at = 0;
    let mut count = 0u16;
    while data.get(at..)? != [0x80] {
        count += 1;
        if count > 256 {
            return None;
        }
        let kind = *data.get(at)?;
        if !matches!(kind, 0 | 1 | 5) {
            return None;
        }
        at += 1;
        let mut size = 0;
        loop {
            let byte = *data.get(at)?;
            at += 1;
            size += usize::from(byte);
            if byte != 255 {
                break;
            }
        }
        at = at.checked_add(size)?;
    }
    Some(())
}

fn config_nal<'a>(config: &'a [u8], at: &mut usize, kind: u8, hevc: bool) -> Option<&'a [u8]> {
    let n = usize::from(u16::from_be_bytes(
        config.get(*at..*at + 2)?.try_into().ok()?,
    ));
    *at += 2;
    let nal = config.get(*at..*at + n)?;
    *at += n;
    let header = *nal.first()?;
    if header & 0x80 != 0
        || if hevc {
            (header >> 1) & 0x3f
        } else {
            header & 0x1f
        } != kind
    {
        return None;
    }
    Some(nal)
}

fn put_header(out: &mut Vec<u8>, id: u32, len: usize) {
    let tag = id.to_be_bytes();
    out.extend(&tag[(id.leading_zeros() / 8) as usize..]);
    let size = len as u64;
    let width = (1..=8).find(|&w| size < (1u64 << (7 * w)) - 1).unwrap();
    let encoded = (size | (1u64 << (7 * width))).to_be_bytes();
    out.extend(&encoded[8 - width..]);
}

fn put(out: &mut Vec<u8>, id: u32, payload: &[u8]) {
    put_header(out, id, payload.len());
    out.extend(payload);
}

fn put_uint(out: &mut Vec<u8>, id: u32, value: u64) {
    let bytes = value.to_be_bytes();
    put(
        out,
        id,
        &bytes[((value.leading_zeros() / 8) as usize).min(7)..],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../../../../../scripts/fixtures/color-bars-hevc.mkv");
    // FFmpeg testsrc2 at 24 fps with every fifth frame omitted, encoded by x264
    // with three B frames, a 250 ms video offset and an AAC sine wave starting at zero.
    const AVC_AUDIO: &[u8] = include_bytes!("../../../../../scripts/fixtures/vfr-avc-aac.mkv");

    fn blocks(mut file: &[u8], start: u64) -> Vec<(u64, &[u8])> {
        file = &file[start as usize..];
        let mut probe = Probe {
            bytes: file,
            remaining: 8192,
        };
        let mut at = 0;
        let mut blocks = Vec::new();
        while at < file.len() as u64 {
            let e = probe.next(&mut at, file.len() as u64).unwrap();
            if e.id != CLUSTER {
                continue;
            }
            let mut base = None;
            children(&mut probe, e, |p, s| {
                if s.id == TIMESTAMP {
                    base = Some(p.uint(s)?);
                }
                if s.id == BLOCK {
                    let block = p.value(s)?;
                    if block[0] != 0x81 {
                        return Some(()); // Both fixtures use track 1 for video.
                    }
                    let dt = i16::from_be_bytes(block[1..3].try_into().unwrap());
                    blocks.push((base?.checked_add_signed(i64::from(dt))?, &block[3..]));
                }
                Some(())
            })
            .unwrap();
        }
        blocks
    }

    fn assert_guarded_packets(result: &PreviewGop, source: &[(u64, &[u8])]) {
        let track = PreviewTrack::from_prefix(&result.bytes, result.bytes.len() as u64).unwrap();
        assert!(track.audio_tracks.is_empty());
        let actual = blocks(&result.bytes, track.first_cluster());
        let n = source.len();
        assert_eq!(result.timestamps_us.len(), n);
        let prefix = (actual.len() - n) / 2;
        assert_eq!(actual.len(), n + 2 * prefix);
        assert!((n.min(8)..=n).contains(&prefix));
        let mut prefix_pts: Vec<_> = source[..prefix]
            .iter()
            .map(|&(t, _)| t as i64 * 1000)
            .collect();
        prefix_pts.sort_unstable();
        assert_eq!(prefix_pts, &result.timestamps_us[..prefix]);
        let mut written = 0;
        for run in [&source[..prefix], source, &source[..prefix]] {
            for (i, &(original_ms, payload)) in run.iter().enumerate() {
                let (ticks, got) = actual[written + i];
                assert_eq!(got, payload);
                let rank = written
                    + result
                        .timestamps_us
                        .binary_search(&(original_ms as i64 * 1000))
                        .unwrap();
                let marker = prefix + result.selected;
                let gap = marker_gap_ms(n) as u64;
                let boundary = gap / 200 * 100;
                assert_eq!(
                    ticks * 100,
                    rank as u64 * 100
                        + u64::from(rank >= prefix) * boundary
                        + u64::from(rank >= marker) * gap
                        + u64::from(rank > marker) * 2 * gap
                        + u64::from(rank >= prefix + n) * boundary
                );
            }
            written += run.len();
        }
        // Both real fixtures contain GOPs long enough to benefit from the cut.
        if n > 12 {
            assert!(prefix < n);
        }
    }

    #[test]
    fn short_and_deeply_reordered_gops_end_the_prefix_on_a_shared_boundary() {
        let len = |ticks: &[u64]| {
            let packets: Vec<_> = ticks
                .iter()
                .map(|&ticks| Packet {
                    block: &[],
                    time_offset: 0,
                    ticks,
                })
                .collect();
            let mut sorted = ticks.to_vec();
            sorted.sort_unstable();
            guard_prefix_len(&packets, &sorted)
        };
        assert_eq!(len(&[0]), 1);
        assert_eq!(len(&[0, 4, 2, 1, 3]), 5);
        assert_eq!(len(&(0..40).collect::<Vec<_>>()), 8);
        let mut reordered = vec![0, 31];
        reordered.extend(1..31);
        assert_eq!(len(&reordered), 32);
        reordered.extend(32..40);
        assert_eq!(len(&reordered), 32);
    }

    #[test]
    fn decoded_pixel_budget_includes_both_reordered_prefixes() {
        let track = PreviewTrack {
            width: 3840,
            height: 2160,
            ..PreviewTrack::from_prefix(FIXTURE, FIXTURE.len() as u64).unwrap()
        };
        let mut packets: Vec<_> = (0..50)
            .map(|ticks| Packet {
                block: &[0x81, 0, 0, 0],
                time_offset: 1,
                ticks,
            })
            .collect();
        // 50 center pictures plus two eight-picture prefixes fit the limit.
        assert!(track.finish(&packets, 0, Some(50)).is_some());
        // The same source size, but picture 49 is needed in decode order before
        // picture 1. Both prefixes must span the GOP and would exceed the limit.
        packets.swap(1, 49);
        assert!(track.finish(&packets, 0, Some(50)).is_none());
    }

    #[test]
    fn hevc_guards_identify_every_selected_rank_without_changing_any_coded_picture() {
        let track = PreviewTrack::from_prefix(&FIXTURE[..4096], FIXTURE.len() as u64).unwrap();
        let start = track.first_cluster() as usize;
        let cues = track.cues_offset().unwrap() as usize;
        assert_eq!(
            track.cluster_from_cues(&FIXTURE[cues..], 4000),
            Some(start as u64)
        );
        assert_eq!(track.dimensions(), [160, 96]);
        let source = blocks(FIXTURE, start as u64);
        for &(ms, _) in &source {
            let result = track
                .preview(&FIXTURE[start..], start as u64, ms as i64)
                .unwrap();
            assert_eq!(result.timestamps_us.len(), 46);
            assert_eq!(result.timestamps_us[result.selected], ms as i64 * 1000);
            assert_guarded_packets(&result, &source);
        }
    }

    #[test]
    fn regular_audio_keeps_its_native_clock_and_only_the_selected_video_gop_is_remuxed() {
        assert!(!super::super::prefers_packet_clock(
            AVC_AUDIO,
            AVC_AUDIO.len() as u64
        ));
        let track = PreviewTrack::from_prefix(&AVC_AUDIO[..4096], AVC_AUDIO.len() as u64).unwrap();
        assert_eq!(track.audio_tracks, [2]);
        let first = track.first_cluster();
        let source = blocks(AVC_AUDIO, first);
        let cues = &AVC_AUDIO[track.cues_offset().unwrap() as usize..];
        for time in [0, 150, 249] {
            assert!(
                track
                    .preview(&AVC_AUDIO[first as usize..], first, time)
                    .is_none()
            );
        }
        for (time, wanted) in [
            (250, 250_000),
            (1290, 1_250_000),
            (2130, 2_125_000),
            (3290, 3_250_000),
        ] {
            let cluster = track.cluster_from_cues(cues, time).unwrap();
            let gop = track
                .preview(&AVC_AUDIO[cluster as usize..], cluster, time)
                .unwrap();
            assert_eq!(gop.timestamps_us[gop.selected], wanted);
        }
        for &(ms, _) in &source {
            let cluster = track.cluster_from_cues(cues, ms as i64).unwrap();
            let gop = track
                .preview(&AVC_AUDIO[cluster as usize..], cluster, ms as i64)
                .unwrap();
            assert_eq!(gop.timestamps_us[gop.selected], ms as i64 * 1000);
            let at = source
                .iter()
                .position(|&(t, _)| t as i64 * 1000 == gop.timestamps_us[0])
                .unwrap();
            assert_guarded_packets(&gop, &source[at..at + gop.timestamps_us.len()]);
        }
    }

    #[test]
    fn truncated_windows_false_key_flags_and_targets_beyond_the_last_picture_decline() {
        let track = PreviewTrack::from_prefix(FIXTURE, FIXTURE.len() as u64).unwrap();
        let start = track.first_cluster();
        let window = &FIXTURE[start as usize..];
        assert!(track.preview(&window[..3900], start, 4000).is_none());
        assert!(track.preview(window, start, 10_000).is_none());
        assert!(track.preview(window, start, -1).is_none());
        assert!(track.preview(&FIXTURE[10327..], 10327, 5500).is_none()); // Starts in the middle of the GOP.
        for (at, value) in [
            (2927, 0x00),
            (2927, 0x82),
            (2932, 42),
            (3160, 0x80),
            (3158, 0),
        ] {
            let mut damaged = window.to_vec();
            if at == 3158 {
                damaged[at - start as usize..at + 2 - start as usize].fill(0); // Two identical PTS.
            } else {
                damaged[at - start as usize] = value;
            }
            assert!(
                track.preview(&damaged, start, 4000).is_none(),
                "accepted mutation at {at}"
            );
        }
    }

    #[test]
    fn later_clusters_on_a_large_file_use_only_the_local_gop() {
        let track = PreviewTrack::from_prefix(FIXTURE, FIXTURE.len() as u64).unwrap();
        let first = track.first_cluster();
        let gop = track
            .preview(&FIXTURE[first as usize..], first, 4000)
            .unwrap();
        let source = blocks(FIXTURE, first);
        let offset = 7_000_000_000;
        let mut sparse = Vec::new();
        for time in [31_000, 37_000] {
            let mut payload = Vec::new();
            put_uint(&mut payload, TIMESTAMP, time);
            for &(ms, original) in &source {
                let mut block = vec![0x81];
                block.extend((ms as i16).to_be_bytes());
                block.extend(original);
                put(&mut payload, BLOCK, &block);
            }
            put(&mut sparse, CLUSTER, &payload);
        }
        let track = PreviewTrack {
            file_len: offset + 18_000_000,
            ..track
        };
        let preview = track.preview(&sparse, offset, 35_000).unwrap();
        assert_eq!(preview.timestamps_us[0], 31_000_000);
        assert_eq!(preview.timestamps_us[preview.selected], 34_999_000);
        assert_eq!(preview.bytes, gop.bytes);
        assert!(track.preview(&sparse, offset, 30_999).is_none());
    }

    #[test]
    fn inconsistent_geometry_configuration_and_keyframe_indexes_decline() {
        let mut header = FIXTURE[..4096].to_vec();
        // Matroska's declared dimensions disagree with the actual SPS dimensions.
        header[363] = 64;
        assert!(PreviewTrack::from_prefix(&header, FIXTURE.len() as u64).is_none());
        let track = PreviewTrack::from_prefix(FIXTURE, FIXTURE.len() as u64).unwrap();
        let cues = track.cues_offset().unwrap() as usize;
        let index = &FIXTURE[cues..];
        assert!(track.cluster_from_cues(&index[..17], 4000).is_none());
        for (offset, value) in [(11826, 2), (11829, 0x40), (11829, 0)] {
            let mut malformed = index.to_vec();
            malformed[offset - cues] = value;
            assert!(track.cluster_from_cues(&malformed, 4000).is_none());
        }
        assert!(bounded_geometry(65535, 65535).is_none());
        assert!(bounded_geometry(0, 64).is_none());
    }

    #[test]
    fn avc_configuration_and_nal_flags_agree_with_the_supported_picture_layout() {
        // Progressive baseline SPS, 10 x 6 macroblocks, no crop.
        let sps = [0x67, 0x42, 0, 0x0a, 0xf4, 0x14, 0x6c, 0x80];
        let mut config = vec![1, 0x42, 0, 10, 0xff, 0xe1, 0, 8];
        config.extend(sps);
        config.extend([1, 0, 2, 0x68, 0x80]);
        assert_eq!(Codec::Avc.length_size(&config, (160, 96)), Some(4));
        assert_eq!(Codec::Avc.length_size(&config, (1920, 1080)), None);
        assert_eq!(Codec::Avc.idr(&[0, 0, 0, 2, 0x65, 0x80], 4), Some(true));
        assert_eq!(Codec::Avc.idr(&[0, 0, 0, 2, 0x41, 0x80], 4), Some(false));
        assert_eq!(Codec::Avc.idr(&[0, 0, 0, 2, 0x67, 0x80], 4), None);
        config.extend([1, 2, 3, 1]);
        assert_eq!(Codec::Avc.length_size(&config, (160, 96)), None);
        assert!(ordinary_sei(&[5, 1, 65, 0x80]).is_some());
        assert!(ordinary_sei(&[47, 1, 65, 0x80]).is_none());
        assert!(ordinary_sei(&[5, 255]).is_none());
    }
}
