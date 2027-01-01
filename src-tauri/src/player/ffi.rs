use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use libloading::Library;

const MEDIA_DIR: &str = env!("RUSTTORRENT_MEDIA_DIR");

pub(super) type Handle = *mut c_void;
pub(super) type Lock = unsafe extern "C" fn(Handle, *mut Handle) -> Handle;
pub(super) type Display = unsafe extern "C" fn(Handle, Handle);
pub(super) type Unlock = unsafe extern "C" fn(Handle, Handle, *const Handle);
pub(super) type Setup = unsafe extern "C" fn(
    *mut Handle,
    *mut c_char,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
    *mut c_uint,
) -> c_uint;
pub(super) type Cleanup = unsafe extern "C" fn(Handle);
pub(super) type OpenInput = unsafe extern "C" fn(Handle, *mut Handle, *mut u64) -> c_int;
pub(super) type ReadInput = unsafe extern "C" fn(Handle, *mut u8, usize) -> isize;
pub(super) type SeekInput = unsafe extern "C" fn(Handle, u64) -> c_int;
pub(super) type CloseInput = unsafe extern "C" fn(Handle);
pub(super) type RendererEventCallback = unsafe extern "C" fn(*const RendererEvent, Handle);

// Prefix of libvlc_event_t for RendererDiscovererItemAdded/Deleted. The first
// member of either event's data union is a libvlc_renderer_item_t pointer.
#[repr(C)]
pub(super) struct RendererEvent {
    pub kind: c_int,
    object: Handle,
    pub item: Handle,
}

#[repr(C)]
pub(super) struct Description {
    pub id: c_int,
    pub name: *const c_char,
    pub next: *mut Description,
}

// libvlc_media_track_t from the bundled libVLC 3 header. Its anonymous union
// contains a single pointer to type-specific information on every platform.
#[repr(C)]
pub(super) struct MediaTrack {
    pub codec: u32,
    _fourcc: u32,
    pub id: c_int,
    pub kind: c_int,
    _profile: c_int,
    _level: c_int,
    pub details: Handle,
    _bitrate: c_uint,
    pub language: *const c_char,
    pub description: *const c_char,
}

#[repr(C)]
pub(super) struct AudioTrack {
    pub channels: c_uint,
    pub rate: c_uint,
}

#[repr(C)]
pub(super) struct ChapterDescription {
    pub offset_ms: i64,
    _duration_ms: i64,
    pub name: *const c_char,
}

// Keep the library loaded until after the last player and callback have been released.
// These are the C ABI declarations from the VLC 3 libvlc headers.
macro_rules! api {
    ($($name:ident ($($arg:ty),*) $(-> $ret:ty)?;)+) => {
        pub(super) struct Api {
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
            _library: Library,
        }
        impl Api {
            pub fn load(dir: &Path) -> Result<Self> {
                let lib = load_library(dir)?;
                unsafe {
                    let version = lib.get::<unsafe extern "C" fn() -> *const c_char>(b"libvlc_get_version\0")?();
                    ensure!(!version.is_null() && CStr::from_ptr(version).to_bytes().starts_with(b"3."),
                        "La versión del motor multimedia es incompatible.");
                    Ok(Self {
                        $($name: *lib.get(concat!("libvlc_", stringify!($name), "\0").as_bytes())?,)+
                        _library: lib,
                    })
                }
            }
        }
    };
}

api! {
    new(c_int, *const *const c_char) -> Handle;
    release(Handle);
    media_new_location(Handle, *const c_char) -> Handle;
    media_new_callbacks(Handle, OpenInput, ReadInput, SeekInput, CloseInput, Handle) -> Handle;
    media_add_option(Handle, *const c_char);
    media_release(Handle);
    media_tracks_get(Handle, *mut *mut *mut MediaTrack) -> c_uint;
    media_tracks_release(*mut *mut MediaTrack, c_uint);
    media_get_codec_description(c_int, u32) -> *const c_char;
    media_player_new_from_media(Handle) -> Handle;
    media_player_release(Handle);
    media_player_play(Handle) -> c_int;
    media_player_stop(Handle);
    media_player_get_state(Handle) -> c_int;
    media_player_get_time(Handle) -> i64;
    media_player_get_length(Handle) -> i64;
    media_player_is_seekable(Handle) -> c_int;
    media_player_set_time(Handle, i64);
    media_player_get_title(Handle) -> c_int;
    media_player_get_chapter(Handle) -> c_int;
    media_player_get_chapter_count(Handle) -> c_int;
    media_player_get_full_chapter_descriptions(Handle, c_int, *mut *mut *mut ChapterDescription) -> c_int;
    chapter_descriptions_release(*mut *mut ChapterDescription, c_uint);
    media_player_set_chapter(Handle, c_int);
    media_player_set_pause(Handle, c_int);
    media_player_set_renderer(Handle, Handle) -> c_int;
    renderer_discoverer_new(Handle, *const c_char) -> Handle;
    renderer_discoverer_start(Handle) -> c_int;
    renderer_discoverer_stop(Handle);
    renderer_discoverer_release(Handle);
    renderer_discoverer_event_manager(Handle) -> Handle;
    renderer_item_hold(Handle) -> Handle;
    renderer_item_release(Handle);
    renderer_item_name(Handle) -> *const c_char;
    renderer_item_type(Handle) -> *const c_char;
    renderer_item_flags(Handle) -> c_int;
    event_attach(Handle, c_int, RendererEventCallback, Handle) -> c_int;
    event_detach(Handle, c_int, RendererEventCallback, Handle);
    media_player_set_rate(Handle, f32) -> c_int;
    media_player_add_slave(Handle, c_int, *const c_char, bool) -> c_int;
    audio_set_volume(Handle, c_int) -> c_int;
    audio_set_mute(Handle, c_int);
    audio_get_track(Handle) -> c_int;
    audio_get_delay(Handle) -> i64;
    audio_set_delay(Handle, i64) -> c_int;
    audio_set_track(Handle, c_int) -> c_int;
    audio_get_track_description(Handle) -> *mut Description;
    track_description_list_release(*mut Description);
    video_get_spu(Handle) -> c_int;
    video_get_spu_delay(Handle) -> i64;
    video_set_spu_delay(Handle, i64) -> c_int;
    video_set_spu(Handle, c_int) -> c_int;
    video_get_spu_description(Handle) -> *mut Description;
    video_set_callbacks(Handle, Option<Lock>, Option<Unlock>, Option<Display>, Handle);
    video_set_format_callbacks(Handle, Setup, Cleanup);
}

#[cfg(windows)]
pub(super) fn plugin_index_option(dir: &Path) -> &'static CStr {
    use sha1w::{ISha256, Sha256};
    use std::io::Read;

    // The installed index describes this build's exact codec set. Using it directly
    // also works when Windows Installer restores DLL timestamps in another time zone.
    let path = dir.join(MEDIA_DIR).join("bin/plugins/plugins.dat");
    let verified = std::fs::File::open(path).ok().is_some_and(|file| {
        let mut bytes = Vec::new();
        if file.take(512 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 512 * 1024 {
            return false;
        }
        let mut digest = Sha256::new();
        digest.update(&bytes);
        digest.finish() == *include_bytes!(concat!(env!("OUT_DIR"), "/plugin-index.sha256"))
    });
    if verified { c"--no-plugins-scan" } else { c"--no-plugins-cache" }
}

#[cfg(windows)]
fn load_library(dir: &Path) -> Result<Library> {
    // Load both private DLLs by absolute name. A semicolon is legal in an installation path
    // but breaks Windows' composed DLL_LOAD_DIR search for implicit dependencies.
    const SYSTEM32: u32 = 0x800;
    let bin = std::path::absolute(dir.join(MEDIA_DIR).join("bin"))
        .context("Falta el motor multimedia en la carpeta de RustTorrent.")?;
    let load = |name| {
        let path = bin.join(name);
        unsafe {
            libloading::os::windows::Library::load_with_flags(dunce::simplified(&path), SYSTEM32)
        }
    };
    let _core = load("libvlccore.dll").context("No se pudo cargar el núcleo multimedia.")?;
    // libvlc.dll imports libvlccore.dll and holds its own reference after this load.
    load("libvlc.dll")
        .map(Into::into)
        .context("No se pudo cargar el motor multimedia.")
}

#[cfg(not(windows))]
fn load_library(dir: &Path) -> Result<Library> {
    let path = dir.join(MEDIA_DIR).join("bin/libvlc.so.5");
    let name = if path.is_file() || std::env::var_os("APPDIR").is_some() {
        path.as_path()
    } else {
        // A distribution package may intentionally use the system libVLC.
        Path::new("libvlc.so.5")
    };
    unsafe { Library::new(name) }.context("No se pudo cargar libvlc.so.5.")
}
