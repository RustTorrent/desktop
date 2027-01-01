"""Optional source distribution for the Windows media libraries."""

import hashlib
import shutil
import stat
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path, PurePosixPath

from media_engine import MANIFEST


WINDOWS = MANIFEST["windows_x64"]
SOURCE_PACKAGE = f"RustTorrent-media-sources-{WINDOWS['version']}.zip"


def verify_sources(package):
    """Verify names, Unix permissions and bytes against the original source tree."""
    entries = []
    with zipfile.ZipFile(package) as archive:
        for item in archive.infolist():
            mode = item.external_attr >> 16
            if item.is_dir() and stat.S_ISDIR(mode) and item.file_size == 0:
                digest = "-"
            elif not item.is_dir() and stat.S_ISREG(mode):
                with archive.open(item) as stream:
                    digest = hashlib.file_digest(stream, "sha256").hexdigest()
            else:
                raise ValueError(f"Unexpected entry type in source package: {item.filename}")
            entries.append(f"{item.filename}\0{mode & 0o777:o}\0{digest}\n".encode())
    inventory = hashlib.sha256()
    for entry in sorted(entries):
        inventory.update(entry)
    if inventory.hexdigest() != WINDOWS["source_tree_sha256"]:
        raise ValueError("The source package contents differ from the upstream release.")


def write_sources(source, directory):
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / SOURCE_PACKAGE
    with tempfile.NamedTemporaryFile(dir=directory, suffix=".tmp", delete=False) as tmp:
        pending = Path(tmp.name)
    try:
        with tarfile.open(source, "r|xz") as original, zipfile.ZipFile(pending, "w") as archive:
            for entry in original:
                path = PurePosixPath(entry.name)
                if path.parts[:1] != (f"vlc-{WINDOWS['version']}",) or ".." in path.parts:
                    raise ValueError(f"Unexpected source path: {entry.name}")
                if not (entry.isfile() or entry.isdir()):
                    raise ValueError(f"Unexpected source entry type: {entry.name}")
                name = path.as_posix() + ("/" if entry.isdir() else "")
                item = zipfile.ZipInfo(name, time.gmtime(entry.mtime)[:6])
                item.create_system = 3
                item.external_attr = ((stat.S_IFDIR if entry.isdir() else stat.S_IFREG) | entry.mode) << 16
                if entry.isdir():
                    item.external_attr |= 0x10
                    archive.writestr(item, b"")
                else:
                    item.compress_type = zipfile.ZIP_DEFLATED
                    with original.extractfile(entry) as src, archive.open(item, "w") as dst:
                        shutil.copyfileobj(src, dst)
        verify_sources(pending)
        pending.replace(target)
    finally:
        pending.unlink(missing_ok=True)
    print(f"Verified source package: {target.name}")
