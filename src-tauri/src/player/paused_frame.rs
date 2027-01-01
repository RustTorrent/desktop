use std::ffi::{CString, c_int};
use std::path::Path;
use std::ptr;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use super::VideoFrame;
use super::ffi::{self, Api, Handle};
mod handoff;
use handoff::Neighbours;
pub(crate) use handoff::{Handoff, Signature};

pub(crate) struct PausedPicture {
    pub frame: VideoFrame,
    pub neighbours: Neighbours,
}

#[derive(Clone, Copy)]
enum Part {
    Outside,
    Before,
    After,
}

// Each open gets an independent seek position. libVLC joins the access and
// output threads before decode returns the borrowed input to its caller.
struct Input<'a> {
    bytes: &'a [u8],
    position: Mutex<usize>,
}

unsafe extern "C" fn open_input(opaque: Handle, context: *mut Handle, size: *mut u64) -> c_int {
    let bytes = unsafe { *opaque.cast::<&[u8]>() };
    let input = Box::new(Input {
        bytes,
        position: Mutex::new(0),
    });
    unsafe {
        *size = bytes.len() as u64;
        *context = Box::into_raw(input).cast();
    }
    0
}

unsafe extern "C" fn read_input(opaque: Handle, destination: *mut u8, length: usize) -> isize {
    let input = unsafe { &*opaque.cast::<Input>() };
    let mut position = input.position.lock().unwrap_or_else(|e| e.into_inner());
    let count = length.min(input.bytes.len() - *position);
    if count != 0 {
        unsafe {
            ptr::copy_nonoverlapping(input.bytes.as_ptr().add(*position), destination, count)
        };
        *position += count;
    }
    count as isize
}

unsafe extern "C" fn seek_input(opaque: Handle, offset: u64) -> c_int {
    let input = unsafe { &*opaque.cast::<Input>() };
    let Ok(position) = usize::try_from(offset) else {
        return -1;
    };
    if position > input.bytes.len() {
        return -1;
    }
    *input.position.lock().unwrap_or_else(|e| e.into_inner()) = position;
    0
}

unsafe extern "C" fn close_input(opaque: Handle) {
    drop(unsafe { Box::from_raw(opaque.cast::<Input>()) });
}

struct Output {
    size: [usize; 2],
    pixels: Vec<u8>,
    writing: bool,
    previous: Option<i64>,
    guard_us: i64,
    first_in_group: bool,
    last_in_group: bool,
    part: Part,
    neighbours: Neighbours,
    candidate: Option<Vec<u8>>,
    selected: Option<Vec<u8>>,
    invalid: bool,
}

impl Output {
    fn observe(&mut self, pts: i64) {
        let previous = self.previous.replace(pts);
        let Some(delta) = previous.and_then(|p| pts.checked_sub(p)) else {
            return;
        };
        // The raw encoder rounds presentation times to its own time base.
        // The synthetic gaps exceed the entire ordinary run of pictures;
        // skipping the marked picture merges both gaps and cannot select its neighbour.
        let near = |guard: i64| (guard - 100_000..=guard + 800_000).contains(&delta);
        // Dropping the last neighbour can merge the exit with the repeat
        // boundary, even for a penultimate target. Its image is still proved
        // by both guards; the first picture in the next copy is not a successor.
        // The remuxer rounds the half guard down to a whole 100 ms tick.
        let boundary = (self.guard_us / 200_000) * 100_000;
        let crossed_entry = near(self.guard_us + boundary);
        let crossed_exit = near(2 * self.guard_us + boundary);
        if let Some(candidate) = self.candidate.take()
            && (crossed_exit || (!self.last_in_group && near(2 * self.guard_us)))
        {
            if self.selected.replace(candidate).is_some() {
                self.invalid = true;
            }
            self.part = if crossed_exit {
                Part::Outside
            } else {
                Part::After
            };
        } else if crossed_entry || (!self.first_in_group && near(self.guard_us)) {
            self.candidate = Some(self.pixels.clone());
            self.part = Part::Outside;
            return;
        } else if near(boundary) && self.selected.is_none() {
            // An extra boundary separates the first copy of the GOP from the
            // measured one; otherwise pictures from its end would look older.
            self.part = Part::Before;
        } else if delta < 0 || delta >= boundary - 100_000 {
            // Includes the boundary into the trailing copy. Repetitions there
            // cannot be used as evidence that the main output has moved forward.
            self.part = Part::Outside;
        }
        if !matches!(self.part, Part::Outside)
            && !(matches!(self.part, Part::After) && self.neighbours.after_full())
            && let Some(image) = Signature::sample(self.size[0], self.size[1], &self.pixels)
        {
            match self.part {
                Part::Before => self.neighbours.before(image),
                Part::After => self.neighbours.after(image),
                Part::Outside => {}
            }
        }
    }
}

unsafe extern "C" fn prerender(opaque: Handle, destination: *mut *mut u8, size: usize) {
    let output = unsafe { &*opaque.cast::<Mutex<Output>>() };
    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
    // smem drops the packet when the callback returns a null buffer.
    let buffer = if output.writing || size != output.pixels.len() || output.invalid {
        output.invalid = true;
        ptr::null_mut()
    } else {
        output.writing = true;
        output.pixels.as_mut_ptr()
    };
    unsafe { *destination = buffer };
}

unsafe extern "C" fn postrender(
    opaque: Handle,
    buffer: *mut u8,
    width: c_int,
    height: c_int,
    bits_per_pixel: c_int,
    size: usize,
    pts: i64,
) {
    let output = unsafe { &*opaque.cast::<Mutex<Output>>() };
    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
    // VLC's raw encoder can advertise the padded coded height while sending
    // tightly packed visible rows. Require the negotiated row width and the
    // exact visible byte count before allowing up to one alignment block.
    let [visible_width, visible_height] = output.size;
    if !output.writing
        || buffer != output.pixels.as_mut_ptr()
        || size != output.pixels.len()
        || width as usize != visible_width
        || !(visible_height..=visible_height + 31).contains(&(height as usize))
        || bits_per_pixel != 32
    {
        output.invalid = true;
        return;
    }
    output.writing = false;
    output.observe(pts);
}

struct Session<'a> {
    api: &'a Api,
    instance: Handle,
    media: Handle,
    player: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        unsafe {
            if !self.player.is_null() {
                (self.api.media_player_stop)(self.player);
                (self.api.media_player_release)(self.player);
            }
            if !self.media.is_null() {
                (self.api.media_release)(self.media);
            }
            (self.api.release)(self.instance);
        }
    }
}

/// Decode the verified, self-contained GOP in memory. This worker has no file
/// descriptor or torrent URL and can never wait for another piece.
pub(crate) fn decode(
    resource_dir: &Path,
    clip: &[u8],
    gap_ms: i64,
    selection: (usize, usize),
    source: [u32; 2],
    monitor: [u32; 2],
    cancelled: impl Fn() -> bool,
) -> Option<PausedPicture> {
    let (selected, count) = selection;
    if cancelled() || clip.is_empty() || !(3_500..=183_200).contains(&gap_ms) || selected >= count {
        return None;
    }
    let (width, height) = super::video::texture_size(source[0], source[1], monitor)?;
    // The transcode module rounds requested dimensions down to even numbers.
    let [width, height] = [width & !1, height & !1];
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = width.checked_mul(height)?.checked_mul(4)?;
    let output = Mutex::new(Output {
        size: [width, height],
        pixels: vec![0; bytes],
        writing: false,
        previous: None,
        guard_us: gap_ms * 1_000,
        first_in_group: selected == 0,
        last_in_group: selected + 1 == count,
        part: Part::Outside,
        neighbours: Neighbours::default(),
        candidate: None,
        selected: None,
        invalid: false,
    });
    let chain = CString::new(format!(
        ":sout=#transcode{{vcodec=RGBA,width={width},height={height},threads=0}}:smem{{no-time-sync,video-prerender-callback={},video-postrender-callback={},video-data={}}}",
        prerender as *const () as usize, postrender as *const () as usize, ptr::from_ref(&output).addr(),
    )).ok()?;
    let api = Api::load(resource_dir).ok()?;
    let options = [
        c"--ignore-config",
        c"--intf=dummy",
        c"--quiet",
        c"--no-audio",
        c"--no-video-title-show",
        c"--no-sub-autodetect-file",
        c"--no-metadata-network-access",
        c"--avcodec-threads=1",
        c"--avcodec-hw=none",
        c"--no-drop-late-frames",
        c"--no-skip-frames",
        #[cfg(windows)]
        ffi::plugin_index_option(resource_dir),
    ]
    .map(|option| option.as_ptr());
    let instance = unsafe { (api.new)(options.len() as c_int, options.as_ptr()) };
    if instance.is_null() {
        return None;
    }
    let mut session = Session {
        api: &api,
        instance,
        media: ptr::null_mut(),
        player: ptr::null_mut(),
    };
    unsafe {
        session.media = (api.media_new_callbacks)(
            instance,
            open_input,
            read_input,
            seek_input,
            close_input,
            ptr::from_ref(&clip).cast_mut().cast(),
        );
        if session.media.is_null() {
            return None;
        }
        for option in [
            c":demux=avformat",
            // We generated this Matroska segment. A valid padded EBML header
            // can exceed the short format probe used by the VLC avformat module.
            c":avformat-format=matroska",
            c":no-sout-audio",
            c":avcodec-threads=1",
            &chain,
        ] {
            (api.media_add_option)(session.media, option.as_ptr());
        }
        session.player = (api.media_player_new_from_media)(session.media);
        if session.player.is_null() {
            return None;
        }
        // libVLC 3 sets a player-level hardware override here. The CLI
        // avcodec-hw option alone is shadowed by the player's default.
        (api.video_set_callbacks)(session.player, None, None, None, ptr::null_mut());
        if (api.media_player_play)(session.player) != 0 {
            return None;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if cancelled() || Instant::now() >= deadline {
            return None;
        }
        match unsafe { (api.media_player_get_state)(session.player) } {
            6 => break,
            5 | 7 => return None,
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    drop(session);
    let output = output.into_inner().unwrap_or_else(|e| e.into_inner());
    if output.invalid || cancelled() {
        return None;
    }
    Some(PausedPicture {
        frame: VideoFrame {
            width,
            height,
            rgba: output.selected?,
            sequence: 0,
            media_pts_us: None,
        },
        neighbours: output.neighbours,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output() -> Output {
        Output {
            size: [1, 1],
            pixels: vec![0; 4],
            writing: false,
            previous: None,
            guard_us: 17_100_000,
            first_in_group: false,
            last_in_group: false,
            part: Part::Outside,
            neighbours: Neighbours::default(),
            candidate: None,
            selected: None,
            invalid: false,
        }
    }

    #[test]
    fn a_missing_or_ambiguous_marked_picture_cannot_confirm_a_neighbour() {
        let render = |timestamps_ms: &[i64]| {
            let mut output = output();
            output.guard_us = 17_000_000;
            for (index, timestamp) in timestamps_ms.iter().enumerate() {
                output.pixels.fill(index as u8);
                output.observe(timestamp * 1_000);
            }
            if output.invalid {
                None
            } else {
                output.selected
            }
        };
        assert_eq!(render(&[0, 100, 17_200, 51_300, 51_400]), Some(vec![2; 4]));
        assert_eq!(render(&[0, 100, 51_300, 51_400]), None);
        assert_eq!(render(&[0, 100, 17_200]), None);
        assert_eq!(render(&[0, 17_100, 51_200, 68_300, 102_400]), None);
    }

    #[test]
    fn pictures_in_the_repeat_after_either_guard_are_excluded_from_the_handoff() {
        let mut out = output();
        let mut pts = 0;
        out.observe(pts);
        // D=8,500 ms, G=17,100 ms. Each ordinary sample adds 100 ms.
        for (marker, delta) in [(1, 8_600), (2, 17_200), (3, 34_300), (4, 8_600)] {
            pts += delta * 1_000;
            out.pixels.fill(marker);
            out.observe(pts);
            match marker {
                1 => assert!(matches!(out.part, Part::Before)),
                3 => assert!(matches!(out.part, Part::After)),
                _ => assert!(matches!(out.part, Part::Outside)),
            }
        }
        assert_eq!(out.selected, Some(vec![2; 4]));

        // Both fences can coalesce with the markers if the first or last
        // neighbouring callback was dropped.
        let mut edge = output();
        edge.first_in_group = true;
        edge.last_in_group = true;
        edge.observe(0);
        edge.pixels.fill(9);
        edge.observe(25_700_000);
        edge.pixels.fill(2);
        edge.observe(68_500_000);
        assert_eq!(edge.selected, Some(vec![9; 4]));
        assert!(matches!(edge.part, Part::Outside));
    }
}
