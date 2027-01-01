use std::ffi::{c_char, c_uint, c_void};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex};

use super::ffi::Handle;

pub struct VideoFrame {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
    pub sequence: u64,
    pub media_pts_us: Option<i64>,
}

pub(super) struct Frames {
    latest: Option<VideoFrame>,
    sequence: u64,
    monitor: [u32; 2],
}

pub(super) type Mailbox = Arc<Mutex<Frames>>;

impl Frames {
    pub fn new(monitor: [u32; 2]) -> Self {
        Self {
            latest: None,
            sequence: 0,
            monitor,
        }
    }

    pub fn take_after(&mut self, sequence: u64) -> Option<VideoFrame> {
        if self.sequence == sequence {
            None
        } else {
            self.latest.take()
        }
    }
}

struct Picture {
    data: Vec<u8>,
    offset: usize,
    writing: bool,
    serial: usize,
}

impl Picture {
    fn new(bytes: usize) -> Self {
        // libVLC requires a 32-byte-aligned pixel plane, whatever the allocator's alignment.
        let data = vec![0u8; bytes + 31];
        let offset = data.as_ptr().align_offset(32);
        Self {
            data,
            offset,
            writing: false,
            serial: 0,
        }
    }
}

// One aligned plane per negotiated format. Unlock, not display, releases the writer:
// VLC can discard decoded pictures after unlock. Such drops never grow the allocation.
struct Format {
    mailbox: Mailbox,
    width: usize,
    height: usize,
    pitch: usize,
    picture: Mutex<Picture>,
    writable: Condvar,
}

/// Fit rotated source dimensions to the physical monitor and an Ultra HD pixel budget.
pub(super) fn texture_size(width: u32, height: u32, monitor: [u32; 2]) -> Option<(usize, usize)> {
    if width == 0 || height == 0 {
        return None;
    }
    let (w, h) = (f64::from(width), f64::from(height));
    let monitor = if monitor.contains(&0) {
        [1920, 1080]
    } else {
        monitor
    };
    let scale = (f64::from(monitor[0].min(3840)) / w)
        .min(f64::from(monitor[1].min(3840)) / h)
        .min((3840.0 * 2160.0 / (w * h)).sqrt())
        .min(1.0);
    Some((
        (w * scale).round().max(1.0) as usize,
        (h * scale).round().max(1.0) as usize,
    ))
}

pub(super) unsafe extern "C" fn setup(
    opaque: *mut Handle,
    chroma: *mut c_char,
    width: *mut c_uint,
    height: *mut c_uint,
    pitches: *mut c_uint,
    lines: *mut c_uint,
) -> c_uint {
    // All callback pointers originate in libvlc_video_set_{callbacks,format_callbacks}.
    // NativePlayer owns the mailbox pointer until after stop/release have joined video threads.
    unsafe {
        let mailbox = (&*((*opaque).cast::<Mailbox>())).clone();
        let monitor = mailbox.lock().unwrap_or_else(|e| e.into_inner()).monitor;
        let Some((w, h)) = texture_size(*width, *height, monitor) else {
            return 0;
        };
        let pitch = (w * 4).next_multiple_of(32);
        let rows = h.next_multiple_of(32);
        ptr::copy_nonoverlapping(b"RGBA".as_ptr(), chroma.cast(), 4);
        *width = w as c_uint;
        *height = h as c_uint;
        *pitches = pitch as c_uint;
        *lines = rows as c_uint;
        *opaque = Box::into_raw(Box::new(Format {
            mailbox,
            width: w,
            height: h,
            pitch,
            picture: Mutex::new(Picture::new(pitch * rows)),
            writable: Condvar::new(),
        }))
        .cast();
    }
    1
}

pub(super) unsafe extern "C" fn lock(opaque: Handle, planes: *mut Handle) -> Handle {
    let format = unsafe { &*opaque.cast::<Format>() };
    let picture = format.picture.lock().unwrap_or_else(|e| e.into_inner());
    let mut picture = format
        .writable
        .wait_while(picture, |p| p.writing)
        .unwrap_or_else(|e| e.into_inner());
    picture.serial = picture.serial.wrapping_add(1).max(1);
    picture.writing = true;
    unsafe {
        *planes = picture
            .data
            .as_mut_ptr()
            .add(picture.offset)
            .cast::<c_void>();
    }
    // This is an opaque integer cookie; neither C nor Rust dereferences it.
    ptr::without_provenance_mut(picture.serial)
}

pub(super) unsafe extern "C" fn unlock(opaque: Handle, cookie: Handle, _planes: *const Handle) {
    let format = unsafe { &*opaque.cast::<Format>() };
    let mut picture = format.picture.lock().unwrap_or_else(|e| e.into_inner());
    if picture.serial == cookie.addr() {
        picture.writing = false;
        format.writable.notify_one();
    }
}

pub(super) unsafe extern "C" fn display(opaque: Handle, cookie: Handle) {
    let format = unsafe { &*opaque.cast::<Format>() };
    let picture = format.picture.lock().unwrap_or_else(|e| e.into_inner());
    if picture.writing || picture.serial != cookie.addr() {
        return;
    }
    let mut frames = format.mailbox.lock().unwrap_or_else(|e| e.into_inner());
    let mut rgba = frames.latest.take().map(|f| f.rgba).unwrap_or_default();
    rgba.clear();
    let row_bytes = format.width * 4;
    let bytes = row_bytes * format.height;
    rgba.reserve(bytes);
    let pixels = &picture.data[picture.offset..];
    if row_bytes == format.pitch {
        rgba.extend_from_slice(&pixels[..bytes]);
    } else {
        for row in pixels.chunks_exact(format.pitch).take(format.height) {
            rgba.extend_from_slice(&row[..row_bytes]);
        }
    }
    frames.sequence = frames.sequence.wrapping_add(1);
    frames.latest = Some(VideoFrame {
        width: format.width,
        height: format.height,
        rgba,
        sequence: frames.sequence,
        media_pts_us: None,
    });
}

pub(super) unsafe extern "C" fn cleanup(opaque: Handle) {
    // Exactly one cleanup follows each successful setup.
    drop(unsafe { Box::from_raw(opaque.cast::<Format>()) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_dimensions_produce_packed_frames_without_stride_bytes() {
        let mut mailbox = Arc::new(Mutex::new(Frames::new([1920, 1080])));
        let mut ctx = (&mut mailbox as *mut Mailbox).cast();
        let (mut width, mut height, mut pitch, mut lines) = (7, 3, 0, 0);
        let mut chroma = [0; 4];
        unsafe {
            assert_eq!(
                setup(
                    &mut ctx,
                    chroma.as_mut_ptr(),
                    &mut width,
                    &mut height,
                    &mut pitch,
                    &mut lines
                ),
                1
            );
            assert_eq!((pitch, lines), (32, 32));
            let mut plane = ptr::null_mut();
            let cookie = lock(ctx, &mut plane);
            assert_eq!(plane.addr() % 32, 0);
            for row in 0..3 {
                ptr::write_bytes(plane.cast::<u8>().add(row * 32), row as u8 + 1, 28);
            }
            unlock(ctx, cookie, &plane);
            display(ctx, cookie);
            let frame = mailbox.lock().unwrap().take_after(0).unwrap();
            assert_eq!(frame.rgba.len(), 84);
            assert_eq!(frame.rgba[28], 2);
            assert_eq!(frame.rgba[83], 3);
            assert_eq!(frame.sequence, 1);
            // Simulate 10 hours of 60 Hz decoded pictures discarded before display.
            // All must reuse the same plane, and a delayed old display cannot publish it.
            for _ in 0..2_160_000 {
                let mut next = ptr::null_mut();
                let id = lock(ctx, &mut next);
                assert_eq!(next, plane);
                unlock(ctx, id, &next);
            }
            display(ctx, cookie);
            assert!(mailbox.lock().unwrap().take_after(1).is_none());
            cleanup(ctx);
        }
    }

    #[test]
    fn texture_limits_preserve_landscape_and_portrait() {
        assert_eq!(texture_size(3840, 2160, [1920, 1080]), Some((1920, 1080)));
        assert_eq!(texture_size(3840, 2160, [3840, 2160]), Some((3840, 2160)));
        assert_eq!(texture_size(2160, 3840, [1080, 1920]), Some((1080, 1920)));
        assert_eq!(texture_size(7680, 4320, [7680, 4320]), Some((3840, 2160)));
        assert_eq!(texture_size(3840, 0, [1920, 1080]), None);
    }
}
