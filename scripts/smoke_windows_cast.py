"""Inspect an extracted RustTorrent installation and optionally decode a local moving HEVC sample."""

import argparse
import ctypes
import os
from pathlib import Path
import struct

from media_engine import LICENSE_DIR, RUNTIME_DIR


MODULES = (
    "services_discovery/libmicrodns_plugin.dll",
    "demux/libdemux_chromecast_plugin.dll",
    "codec/libavcodec_plugin.dll",
    "misc/libgnutls_plugin.dll",
    "stream_out/libstream_out_chromecast_plugin.dll",
    "stream_out/libstream_out_standard_plugin.dll",
    "stream_out/libstream_out_transcode_plugin.dll",
)


def check(installation):
    root = installation / RUNTIME_DIR / "bin"
    for name in ("COPYING.txt", "COPYING.LIB", "AUTHORS.txt", "THANKS.txt", "SOURCES.txt"):
        if not (installation / LICENSE_DIR / name).is_file():
            raise ValueError(f"Missing {name}")
    if not any((root / "hrtfs").glob("*.sofa")):
        raise ValueError("Missing spatial audio data")
    for module in MODULES:
        image = (root / "plugins" / module).read_bytes()
        if image[:2] != b"MZ" or len(image) < 64:
            raise ValueError(f"{module}: invalid Windows library")
        header, = struct.unpack_from("<I", image, 60)
        if image[header:header + 6] != b"PE\0\0\x64\x86":
            raise ValueError(f"{module}: expected x86-64 PE")
    library = (root / "libvlc.dll").read_bytes()
    for symbol in (b"libvlc_renderer_discoverer_start", b"libvlc_renderer_item_hold",
                   b"libvlc_renderer_item_release", b"libvlc_media_player_set_renderer"):
        if symbol + b"\0" not in library:
            raise ValueError(f"Missing libVLC ABI entry: {symbol.decode()}")
    print("Verified the Cast components in the installed files.")
    return root


def decode(root, sample):
    from smoke_media_decode import decode_library

    # Match the native LoadLibraryExW flags. VideoLAN resolves resources beside its core DLL.
    for var in ("VLC_PLUGIN_PATH", "VLC_DATA_PATH"):
        os.environ.pop(var, None)
    core = ctypes.CDLL(str(root / "libvlccore.dll"), winmode=0x800)
    library = ctypes.CDLL(str(root / "libvlc.dll"), winmode=0x800)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetModuleHandleW.argtypes = [ctypes.c_wchar_p]
    kernel.GetModuleHandleW.restype = ctypes.c_void_p
    kernel.GetModuleFileNameW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_uint]
    kernel.GetModuleFileNameW.restype = ctypes.c_uint

    def verify_loaded():
        for path in ("libvlc.dll", "libvlccore.dll", "plugins/codec/libavcodec_plugin.dll",
                     "plugins/video_output/libvmem_plugin.dll"):
            module = kernel.GetModuleHandleW(Path(path).name)
            actual = ctypes.create_unicode_buffer(32768)
            if (not module or not kernel.GetModuleFileNameW(module, actual, len(actual))
                    or Path(actual.value).resolve() != (root / path).resolve()):
                raise RuntimeError(f"Expected the bundled {path}, loaded {actual.value}")

    decode_library(library, sample, verify_loaded)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installation", type=Path, help="directory containing rusttorrent.exe")
    parser.add_argument("--decode", type=Path, metavar="HEVC", help="decode a local sample with moving images")
    args = parser.parse_args()
    runtime = check(args.installation.resolve())
    if args.decode:
        decode(runtime, args.decode.resolve(strict=True))
