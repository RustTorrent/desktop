"""Build the native x86-64 AppImage on Ubuntu, using its packaged libVLC 3 codecs."""

import argparse
import fnmatch
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import tempfile
import urllib.request
from pathlib import Path

from media_engine import RUNTIME_DIR, selects_plugin


ROOT = Path(__file__).resolve().parents[1]
RUNTIME_URL = "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64"
RUNTIME_SHA256 = "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
# The kernel/loader, desktop display stack and accelerated drivers must match the host.
HOST_LIBRARIES = (
    "ld-linux*", "libc.so.*", "libm.so.*", "libmvec.so.*", "libpthread.so.*", "librt.so.*",
    "libdl.so.*", "libresolv.so.*", "libutil.so.*", "libanl.so.*", "libnss_*.so.*",
    "libstdc++.so.*", "libgcc_s.so.*", "libGL*.so.*", "libEGL*.so.*", "libOpenGL.so.*",
    "libdrm*.so.*", "libgbm.so.*", "libvulkan.so.*", "libva.so.*", "libva-*.so.*", "libvdpau.so.*",
    "libX*.so.*", "libxcb*.so.*", "libwayland*.so.*",
)


def install(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)


def dependencies(binary):
    # All inputs are the just-built program or distro-signed packages from the build image.
    output = subprocess.check_output(["ldd", binary], text=True, env={**os.environ, "LC_ALL": "C"})
    for line in output.splitlines():
        if "=> not found" in line:
            raise RuntimeError(f"{binary}: {line.strip()}")
        match = re.match(r"\s*(\S+) => (/\S+) \(", line)
        if match and not any(fnmatch.fnmatchcase(match[1], rule) for rule in HOST_LIBRARIES):
            yield match[1], Path(match[2])


def notices(sources, share):
    # The package database can list /lib even on a merged-/usr system.
    filemap = {}
    for source in sources:
        for path in (source, source.resolve()):
            filemap[str(path)] = source
            if str(path).startswith("/usr/lib/"):
                filemap[str(path)[4:]] = source
    result = subprocess.run(["dpkg-query", "-S", *filemap], text=True, capture_output=True)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr)
    packages = set()
    found = set()
    for row in result.stdout.splitlines():
        pkg, sep, path = row.partition(": ")
        if sep and path in filemap:
            packages.add(pkg)
            found.add(filemap[path])
    if missing := sources - found:
        raise RuntimeError(f"Libraries missing from the dpkg inventory: {sorted(missing)}")
    docs = share / "doc/RustTorrent"
    docs.mkdir(parents=True, exist_ok=True)
    for pkg in sorted(packages):
        name = pkg.split(":")[0]
        copyright_path = Path("/usr/share/doc") / name / "copyright"
        if copyright_path.is_file():
            install(copyright_path, docs / "licenses" / name)
    names = subprocess.check_output(
        ["dpkg-query", "-W", "-f=${binary:Package}\t${source:Package}\t${source:Version}\n", *sorted(packages)],
        text=True,
    )
    (docs / "packages.tsv").write_text(names)
    install(ROOT / "LICENSE", docs / "LICENSE")
    # Debian package copyright files reference these texts.
    shutil.copytree("/usr/share/common-licenses", share / "common-licenses", symlinks=True)


def assemble(appdir, binary):
    lib = appdir / "usr/lib"
    media = lib / "RustTorrent" / RUNTIME_DIR
    media_bin = media / "bin"
    share = appdir / "usr/share"
    multiarch = subprocess.check_output(["dpkg-architecture", "-qDEB_HOST_MULTIARCH"], text=True).strip()
    system = Path("/usr/lib") / multiarch
    plugins = system / "vlc/plugins"
    payload = {binary: appdir / "usr/bin/rusttorrent", system / "libvlc.so.5": media_bin / "libvlc.so.5"}
    for plugin in sorted(plugins.glob("*/*_plugin.so")):
        relative = plugin.relative_to(plugins)
        if selects_plugin(relative.as_posix(), "linux_x64"):
            payload[plugin] = media / "plugins" / relative
    for name in ("codec/libavcodec_plugin.so", "demux/libmkv_plugin.so", "access/libhttp_plugin.so",
                 "video_output/libvmem_plugin.so", "audio_output/libpulse_plugin.so",
                 "text_renderer/libfreetype_plugin.so"):
        if plugins / name not in payload:
            raise RuntimeError(f"Missing playback module {name}")

    # ldd includes the complete ELF dependency graph of each entry, including dlopen'd modules.
    libraries = {}
    app_sonames = set()
    for file in payload:
        for soname, source in dependencies(file):
            if soname in libraries and source.resolve() != libraries[soname].resolve():
                raise RuntimeError(f"Conflicting libraries for {soname}")
            libraries[soname] = source
            if file == binary:
                app_sonames.add(soname)
    copies = [(source, (lib if name in app_sonames else media_bin) / name)
              for name, source in libraries.items() if source not in payload] + list(payload.items())
    for source, target in copies:
        install(source, target)
        # Per-object lookup avoids leaking private codecs into file managers opened by RustTorrent.
        locations = (media_bin, lib) if target.is_relative_to(media) else (lib,)
        search = [os.path.relpath(location, target.parent) for location in locations]
        rpath = ":".join("$ORIGIN" if p == "." else f"$ORIGIN/{p}" for p in search)
        subprocess.run(["patchelf", "--set-rpath", rpath, target], check=True)
    notices({src for src, _ in copies if src != binary}, share)

    schemas = share / "glib-2.0/schemas"
    schemas.mkdir(parents=True)
    for xml in Path("/usr/share/glib-2.0/schemas").glob("*.xml"):
        install(xml, schemas / xml.name)
    subprocess.run(["glib-compile-schemas", "--strict", schemas], check=True)

    desktop = share / "applications/RustTorrent.desktop"
    desktop.parent.mkdir(parents=True)
    config = json.loads((ROOT / "src-tauri/tauri.linux.conf.json").read_text())
    mime_types = ";".join(association["mimeType"] for association in config["bundle"]["fileAssociations"])
    desktop.write_text("[Desktop Entry]\nType=Application\nName=RustTorrent\nExec=rusttorrent %F\n"
                       "GenericName=BitTorrent client\nGenericName[es]=Cliente BitTorrent\nGenericName[fr]=Client BitTorrent\n"
                       "Comment=Download and play files from torrents\n"
                       "Comment[es]=Descarga y reproduce archivos de torrents\n"
                       "Comment[fr]=Télécharger et lire les fichiers des torrents\n"
                       "Icon=rusttorrent\nTerminal=false\nCategories=Network;FileTransfer;\n"
                       f"MimeType={mime_types};\n", encoding="utf-8")
    icon = share / "icons/hicolor/256x256/apps/rusttorrent.png"
    install(ROOT / "src-tauri/icons/128x128@2x.png", icon)
    for name, target in (("RustTorrent.desktop", desktop), ("rusttorrent.png", icon), (".DirIcon", icon)):
        (appdir / name).symlink_to(target.relative_to(appdir))
    launcher = appdir / "AppRun"
    launcher.write_text(
        '#!/bin/sh\nset -eu\n'
        'APPDIR=${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}\nexport APPDIR\n'
        f'export VLC_PLUGIN_PATH="$APPDIR/{media.relative_to(appdir).as_posix()}/plugins"\n'
        'export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"\n'
        'exec "$APPDIR/usr/bin/rusttorrent" "$@"\n'
    )
    launcher.chmod(0o755)
    subprocess.run(["desktop-file-validate", desktop], check=True)


def build(binary, destination):
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise SystemExit("Build the AppImage on x86_64 Linux.")
    destination.parent.mkdir(parents=True, exist_ok=True)
    # Build beside the final file so an interrupted run leaves the previous AppImage intact.
    with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
        scratch = Path(tmp)
        appdir = scratch / "AppDir"
        assemble(appdir, binary.resolve(strict=True))
        runtime = scratch / "runtime"
        with urllib.request.urlopen(RUNTIME_URL, timeout=90) as response, runtime.open("wb") as file:
            shutil.copyfileobj(response, file)
        if hashlib.sha256(runtime.read_bytes()).hexdigest() != RUNTIME_SHA256:
            raise RuntimeError("AppImage runtime SHA-256 mismatch")
        squash = scratch / "payload.squashfs"
        subprocess.run(["mksquashfs", appdir, squash, "-noappend", "-all-root", "-comp", "zstd",
                        "-b", "1M", "-no-progress"], check=True)
        with runtime.open("ab") as output, squash.open("rb") as source:
            shutil.copyfileobj(source, output)
        runtime.chmod(0o755)
        runtime.replace(destination)
    print(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/rusttorrent")
    parser.add_argument("--output", type=Path, default=ROOT / "target/release/bundle/appimage/RustTorrent-x86_64.AppImage")
    args = parser.parse_args()
    build(args.binary, args.output)
