"""Verify that the extracted AppImage's libVLC decodes HEVC into a memory video output."""

import ctypes
import os
import sys
from pathlib import Path

from media_engine import RUNTIME_DIR
from smoke_media_decode import decode_library


def decode(appdir, sample):
    root = appdir / "usr/lib/RustTorrent" / RUNTIME_DIR
    for relative in ("bin/libvlc.so.5", "bin/libvlccore.so.9", "plugins/video_output/libvmem_plugin.so"):
        if not (root / relative).is_file() or (root / relative).stat().st_size == 0:
            raise RuntimeError(f"The bundled AppImage media engine is missing {relative}")
    os.environ["VLC_PLUGIN_PATH"] = str(root / "plugins")
    library = ctypes.CDLL(str(root / "bin/libvlc.so.5"))

    def verify_loaded():
        maps = Path("/proc/self/maps").read_text().splitlines()
        for soname in ("libvlc.so.5", "libvlccore.so.9", "libavcodec_plugin.so", "libvmem_plugin.so"):
            loaded = [line for line in maps if soname in line]
            if not loaded or any(str(root) not in line for line in loaded):
                raise RuntimeError(f"The AppImage did not load {soname} from its bundled media engine")

    decode_library(library, sample, verify_loaded)


if __name__ == "__main__":
    decode(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
