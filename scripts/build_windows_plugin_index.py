"""Rebuild the Windows decoder index after changing the pinned engine or plugin list."""

import argparse
import hashlib
import lzma
import os
from pathlib import Path, PurePosixPath
import subprocess
import tempfile
import zipfile

from media_engine import PROJECT, selects_plugin
from prepare_vlc import ARCHIVE, VERSION, verified


def generate(archive, output):
    if os.name != "nt":
        raise OSError("The pinned Windows x64 generator requires Windows.")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-plugin-index-") as work:
        root = Path(work)
        with zipfile.ZipFile(archive) as release:
            prefix = f"vlc-{VERSION}/"
            for entry in sorted(release.namelist()):
                if not entry.startswith(prefix):
                    continue
                path = PurePosixPath(entry[len(prefix):])
                is_plugin = path.parts[:1] == ("plugins",) and selects_plugin(path.relative_to("plugins"), "windows_x64")
                if not is_plugin and path.as_posix() not in ("vlc-cache-gen.exe", "libvlc.dll", "libvlccore.dll"):
                    continue
                target = root / path
                target.parent.mkdir(exist_ok=True, parents=True)
                target.write_bytes(release.read(entry))
                # The index includes mtimes. A fixed even second is representable in a CAB.
                os.utime(target, (946684800, 946684800))
        env = {name: value for name, value in os.environ.items() if name not in ("VLC_PLUGIN_PATH", "VLC_DATA_PATH")}
        env.update(LC_ALL="C", LANG="C")
        subprocess.run([root / "vlc-cache-gen.exe", root / "plugins"], cwd=root, env=env, check=True)
        index = (root / "plugins/plugins.dat").read_bytes()
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(lzma.compress(index, preset=9))
    print(f"{hashlib.sha256(index).hexdigest()}  plugins.dat ({len(index)} bytes)")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=Path(tempfile.gettempdir()) / f"rusttorrent-vlc-{VERSION}")
    parser.add_argument("--out", type=Path, default=PROJECT / "media" / f"windows-x64-{VERSION}-plugins.dat.xz")
    args = parser.parse_args()
    generate(verified(args.cache.resolve(), ARCHIVE), args.out)
