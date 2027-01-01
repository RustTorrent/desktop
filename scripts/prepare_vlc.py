"""Stage the pinned VideoLAN release for the Windows x64 installer."""

import argparse
import hashlib
import lzma
import re
import shutil
import stat
import tempfile
import tarfile
import urllib.request
import zipfile
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path, PurePosixPath

from media_engine import LICENSE_DIR, MANIFEST, PROJECT, RUNTIME_DIR, selects_plugin
from media_sources import write_sources


WINDOWS = MANIFEST["windows_x64"]
VERSION = WINDOWS["version"]
BASE = f"https://download.videolan.org/pub/videolan/vlc/{VERSION}"
ARCHIVE = f"vlc-{VERSION}-win64.zip"
SOURCE = f"vlc-{VERSION}.tar.xz"
FILES = {
    ARCHIVE: (f"{BASE}/win64/{ARCHIVE}", WINDOWS["archive_sha256"]),
    SOURCE: (f"{BASE}/{SOURCE}", WINDOWS["source_sha256"]),
}
PROVENANCE = PROJECT / LICENSE_DIR / "SOURCES.txt"
WIX_FRAGMENT = PROJECT / "resources/windows-codecs.wxs"
RUNTIME_FILES = {"libvlc.dll", "libvlccore.dll"}
LEGAL_FILES = {"COPYING.txt", "AUTHORS.txt", "THANKS.txt", "COPYING.LIB", "SOURCES.txt"}
MEDIA = RUNTIME_DIR / "bin"
# Provenance notices packaged by earlier RustTorrent releases in the flat vlc directory.
LEGACY_NOTICES = {
    "b01ddbf13ededde8960d716a841e61092341e03af8913041ab244620dd5c021b",
    "7004107f09afb5abdfb9cf6e85308a4604ad3954cbcfec332d3d6fc191c24fbe",
}

def runtime_file(path):
    return (path.as_posix() in RUNTIME_FILES
            or (len(path.parts) == 2 and path.parts[0] == "hrtfs" and path.suffix == ".sofa")
            or (path.parts[:1] == ("plugins",) and selects_plugin(path.relative_to("plugins"), "windows_x64")))


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def plugin_index(modules):
    """Validate the generated registry against the exact Windows DLLs selected from the ZIP."""
    compressed = PROJECT / "media" / f"windows-x64-{VERSION}-plugins.dat.xz"
    index = lzma.decompress(compressed.read_bytes())
    if hashlib.sha256(index).hexdigest() != WINDOWS["plugin_index_sha256"]:
        raise ValueError("The bundled Windows plugin index has changed")
    paths = re.findall(rb"([a-z0-9_]+\\lib[a-z0-9_+\-]+_plugin\.dll)\x00", index, re.I)
    registered = {p.decode("ascii").replace("\\", "/") for p in paths}
    if len(paths) != len(modules) or registered != modules:
        raise ValueError("Regenerate the Windows plugin index for the selected modules")
    return index


def verified(cache, name):
    url, digest = FILES[name]
    target = cache / name
    if not target.is_file():
        with tempfile.NamedTemporaryFile(dir=cache, delete=False) as tmp:
            path = Path(tmp.name)
        try:
            with urllib.request.urlopen(url, timeout=120) as response, path.open("wb") as file:
                shutil.copyfileobj(response, file)
            if sha256(path) != digest:
                raise ValueError(f"SHA-256 mismatch for {name}")
            path.replace(target)
        finally:
            path.unlink(missing_ok=True)
    if sha256(target) != digest:
        raise ValueError(f"SHA-256 mismatch for {target}")
    return target


def prepare(cache):
    cache = cache.resolve()
    cache.mkdir(parents=True, exist_ok=True)
    archive = verified(cache, ARCHIVE)
    source = verified(cache, SOURCE)
    notice_text = PROVENANCE.read_text(encoding="utf-8")
    for url, digest in FILES.values():
        if url not in notice_text or digest not in notice_text:
            raise ValueError(f"Update the distribution provenance in {PROVENANCE}")
    policy = sha256(PROJECT / "media-engine.json")[:16]
    dest = cache / "payload" / "windows-x64" / f"libvlc-{VERSION}-{policy}"
    dest.mkdir(parents=True, exist_ok=True)
    notice = dest / PROVENANCE.name
    if not notice.is_file() or sha256(notice) != sha256(PROVENANCE):
        shutil.copyfile(PROVENANCE, notice)
    expected = {dest / name for name in LEGAL_FILES}
    with zipfile.ZipFile(archive) as release:
        for item in release.infolist():
            path = PurePosixPath(item.filename)
            if item.is_dir():
                continue
            if not path.parts or path.parts[0] != f"vlc-{VERSION}" or ".." in path.parts:
                raise ValueError(f"Unexpected archive path: {item.filename}")
            relative = Path(*path.parts[1:])
            if not (runtime_file(relative) or relative.as_posix() in LEGAL_FILES):
                continue
            target = dest / relative
            expected.add(target)
            if target.is_file() and target.stat().st_size == item.file_size:
                # Preserve timestamps for incremental Cargo/Tauri builds.
                with target.open("rb") as old, release.open(item) as checked:
                    if hashlib.file_digest(old, "sha256").digest() == hashlib.file_digest(checked, "sha256").digest():
                        continue
            target.parent.mkdir(parents=True, exist_ok=True)
            with release.open(item) as src, target.open("wb") as out:
                shutil.copyfileobj(src, out)
    with tarfile.open(source, "r:xz") as tar:
        license_bytes = tar.extractfile(f"vlc-{VERSION}/COPYING.LIB").read()
    lib_license = dest / "COPYING.LIB"
    if not lib_license.is_file() or lib_license.read_bytes() != license_bytes:
        lib_license.write_bytes(license_bytes)
    registry = dest / "plugins/plugins.dat"
    modules = {p.relative_to(registry.parent).as_posix() for p in expected if p.suffix == ".dll" and registry.parent in p.parents}
    index = plugin_index(modules)
    expected.add(registry)
    if not registry.exists() or registry.read_bytes() != index:
        registry.write_bytes(index)
    unexpected = [file for file in dest.rglob("*") if file.is_file() and file not in expected]
    if unexpected:
        raise ValueError(f"Unexpected file in the distribution directory: {unexpected[0]}")
    print(f"Prepared libVLC {VERSION} for Windows x64.")
    return dest, source


def install_files(dest):
    """Map the verified VideoLAN tree onto the installed application layout."""
    for file in sorted(p for p in dest.rglob("*") if p.is_file()):
        rel = PurePosixPath(file.relative_to(dest).as_posix())
        if rel.as_posix() in LEGAL_FILES:
            yield file, LICENSE_DIR / rel
        elif runtime_file(rel) or rel.as_posix() == "plugins/plugins.dat":
            yield file, MEDIA / rel
        else:
            raise ValueError(f"Missing package destination for {file}")


def check_plain_tree(root):
    """Walk a staging directory without following links or Windows junctions."""
    pending = [root]
    while pending:
        path = pending.pop()
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"Unexpected link in the media assets: {path}")
        if stat.S_ISDIR(info.st_mode):
            pending.extend(path.iterdir())
        elif stat.S_ISREG(info.st_mode):
            yield path
        else:
            raise ValueError(f"Unrecognized media asset: {path}")


def stage_run_dir(root, payload, archive):
    payload = list(payload)
    expected = {root / target for _, target in payload}
    obsolete = []
    for parent in (root / RUNTIME_DIR.parent, root / LICENSE_DIR.parent):
        if parent.is_symlink() or (parent.exists() and
                                   getattr(parent.lstat(), "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
            raise ValueError(f"Unexpected link in the development directory: {parent}")
    if (root / LICENSE_DIR).exists() or (root / LICENSE_DIR).is_symlink():
        list(check_plain_tree(root / LICENSE_DIR))
    with zipfile.ZipFile(archive) as original:
        for folder in (root / "vlc", root / RUNTIME_DIR):
            try:
                folder.lstat()
            except FileNotFoundError:
                continue
            for file in check_plain_tree(folder):
                if file in expected:
                    continue
                base = folder if folder.name == "vlc" else root / MEDIA
                rel = file.relative_to(base).as_posix() if file.is_relative_to(base) else ""
                if rel == SOURCE and sha256(file) == FILES[SOURCE][1]:
                    obsolete.append(file)
                    continue
                if folder.name == "vlc" and rel == "SOURCES.txt" and sha256(file) in LEGACY_NOTICES:
                    obsolete.append(file)
                    continue
                if folder.name == "vlc" and rel == "COPYING.LIB":
                    license_source = next(src for src, dst in payload if dst == LICENSE_DIR / rel)
                    if sha256(file) == sha256(license_source):
                        obsolete.append(file)
                        continue
                name = f"vlc-{VERSION}/{rel}"
                try:
                    entry = original.getinfo(name)
                except KeyError:
                    entry = None
                if entry is not None and not entry.is_dir() and entry.file_size == file.stat().st_size:
                    with original.open(entry) as published:
                        if sha256(file) == hashlib.file_digest(published, "sha256").hexdigest():
                            obsolete.append(file)
                            continue
                raise ValueError(f"Unrecognized development file. Choose an empty directory to preserve it: {file}")
    for source, relative in payload:
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        if not target.is_file() or sha256(source) != sha256(target):
            with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as tmp:
                pending = Path(tmp.name)
            try:
                shutil.copyfile(source, pending)
                pending.replace(target)
            finally:
                pending.unlink(missing_ok=True)
    for file in obsolete:
        file.unlink()
    for folder in (root / "vlc", root / MEDIA / "plugins"):
        if folder.is_dir():
            for path in sorted(folder.rglob("*"), reverse=True):
                if path.is_dir() and not any(path.iterdir()):
                    path.rmdir()
            if not any(folder.iterdir()):
                folder.rmdir()


def verify_installation(root, payload):
    """Compare the complete extracted MSI tree with the verified build inputs."""
    expected = {relative: source for source, relative in payload}
    expected[PurePosixPath("rusttorrent.exe")] = None
    directories = {parent for file in expected for parent in file.parents}
    remaining = set(expected)
    pending = [root]
    while pending:
        for path in pending.pop().iterdir():
            relative = PurePosixPath(path.relative_to(root).as_posix())
            info = path.lstat()
            if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError(f"Unexpected link in the installation: {relative}")
            if stat.S_ISDIR(info.st_mode) and relative in directories:
                pending.append(path)
                continue
            if not stat.S_ISREG(info.st_mode) or relative not in expected:
                raise ValueError(f"Unexpected installation content: {relative}")
            remaining.remove(relative)
            source = expected[relative]
            if source is not None and sha256(path) != sha256(source):
                raise ValueError(f"The installed file differs from the original: {relative}")
    if remaining:
        raise ValueError(f"Missing installed file: {min(remaining)}")
    print(f"Verified the executable and {len(expected) - 1} engine and license files.")


def write_wix_codecs(dest):
    """Make each codec directory an independently registered per-user MSI component."""
    project_id = uuid.UUID("c39e9d39-7676-5bea-8abe-4bc4a602efc2")
    wix = ET.Element("Wix", xmlns="http://schemas.microsoft.com/wix/2006/wi")
    fragment = ET.SubElement(wix, "Fragment")
    install = ET.SubElement(fragment, "DirectoryRef", Id="INSTALLDIR")
    group = ET.SubElement(fragment, "ComponentGroup", Id="RustTorrentMedia")
    files = list(install_files(dest))
    folders = {parent for _, file in files for parent in file.parents if parent.parts}
    directories = {PurePosixPath("."): install}
    for folder in sorted(folders):
        path = folder.as_posix()
        identity = uuid.uuid5(project_id, path)
        directory = ET.SubElement(directories[folder.parent], "Directory",
                                  Id="Dir" + identity.hex, Name=folder.name)
        directories[folder] = directory
        component_id = "Codec" + identity.hex
        component = ET.SubElement(directory, "Component", Id=component_id, Guid=str(identity), Win64="yes")
        ET.SubElement(component, "RegistryValue", Root="HKCU", Key=r"Software\RustTorrent\Desktop\UserInstall\Codecs",
                      Name=path, Type="integer", Value="1", KeyPath="yes")
        ET.SubElement(component, "RemoveFolder", Id="Rm" + identity.hex, On="uninstall")
        for file, target in files:
            if target.parent != folder:
                continue
            file_id = uuid.uuid5(project_id, f"{path}/{file.name}")
            ET.SubElement(component, "File", Id="File" + file_id.hex, Name=file.name, Source=str(file))
        ET.SubElement(group, "ComponentRef", Id=component_id)
    ET.indent(wix, space="  ")
    WIX_FRAGMENT.parent.mkdir(parents=True, exist_ok=True)
    ET.ElementTree(wix).write(WIX_FRAGMENT, encoding="utf-8", xml_declaration=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=Path(tempfile.gettempdir()) / f"rusttorrent-vlc-{VERSION}",
                        help="Directory for verified downloads and Windows build files")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--run-dir", type=Path, help="Install the media engine alongside the development executable")
    action.add_argument("--verify-install", type=Path, help="Verify the complete installation extracted from the MSI")
    parser.add_argument("--source-dir", type=Path, help="Build the optional media engine source archive")
    args = parser.parse_args()
    payload, source = prepare(args.cache)
    if args.verify_install:
        verify_installation(args.verify_install.resolve(strict=True), install_files(payload))
    elif args.run_dir:
        stage_run_dir(args.run_dir.resolve(), install_files(payload), args.cache / ARCHIVE)
    else:
        write_wix_codecs(payload)
    if args.source_dir:
        write_sources(source, args.source_dir)
