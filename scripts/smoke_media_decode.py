"""Decode a moving local video sample using the libVLC ABI and in-memory RGBA frames."""

import ctypes
import os
import time
import zlib


def decode_library(library, sample, verify_loaded):
    ptr = ctypes.c_void_p

    def api(name, result, *args):
        fn = getattr(library, f"libvlc_{name}")
        fn.restype = result
        fn.argtypes = args
        return fn

    options = [b"--intf=dummy", b"--ignore-config", b"--quiet", b"--no-audio",
               b"--avcodec-threads=1", b"--avcodec-hw=none", b"--no-video-title-show",
               b"--no-metadata-network-access"]
    instance = api("new", ptr, ctypes.c_int, ctypes.POINTER(ctypes.c_char_p))(
        len(options), (ctypes.c_char_p * len(options))(*options))
    if not instance:
        raise RuntimeError("Could not initialize the bundled media engine")
    media = api("media_new_path", ptr, ptr, ctypes.c_char_p)(instance, os.fsencode(sample))
    if not media:
        api("release", None, ptr)(instance)
        raise RuntimeError("Could not access the media sample")
    player = api("media_player_new_from_media", ptr, ptr)(media)
    if not player:
        api("media_release", None, ptr)(media)
        api("release", None, ptr)(instance)
        raise RuntimeError("Could not open the HEVC sample")
    pixels = ctypes.create_string_buffer(128 * 96 * 4 + 31)
    plane = (ctypes.addressof(pixels) + 31) & ~31
    checksums = set()

    @ctypes.CFUNCTYPE(ptr, ptr, ctypes.POINTER(ptr))
    def lock(_context, planes):
        planes[0] = plane
        return None

    @ctypes.CFUNCTYPE(None, ptr, ptr)
    def display(_context, _picture):
        checksums.add(zlib.crc32(ctypes.string_at(plane, 128 * 96 * 4)))

    api("video_set_callbacks", None, ptr, ptr, ptr, ptr, ptr)(player, lock, None, display, None)
    api("video_set_format", None, ptr, ctypes.c_char_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint)(
        player, b"RGBA", 128, 96, 512)
    try:
        if api("media_player_play", ctypes.c_int, ptr)(player) != 0:
            raise RuntimeError("The media engine could not start playback")
        end = time.monotonic() + 16
        state = api("media_player_get_state", ctypes.c_int, ptr)
        while time.monotonic() < end and len(checksums) < 4 and state(player) not in (6, 7):
            time.sleep(0.03)
        if len(checksums) < 4:
            raise RuntimeError("The decoder produced fewer than four distinct HEVC frames")
        verify_loaded()
        # Let the small regression sample drain its decoder before tearing down callbacks.
        duration = api("media_player_get_length", ctypes.c_int64, ptr)(player)
        if 0 < duration <= 8000:
            while time.monotonic() < end and state(player) not in (6, 7):
                time.sleep(0.03)
        print(f"Decoded {len(checksums)} distinct HEVC frames with the bundled modules")
    finally:
        api("media_player_stop", None, ptr)(player)
        api("media_player_release", None, ptr)(player)
        api("media_release", None, ptr)(media)
        api("release", None, ptr)(instance)

