"""Shared build metadata for the packaged media engine."""

import json
from pathlib import Path, PurePosixPath


PROJECT = Path(__file__).resolve().parents[1] / "src-tauri"
MANIFEST = json.loads((PROJECT / "media-engine.json").read_text(encoding="utf-8"))
RUNTIME_DIR = PurePosixPath(MANIFEST["runtime_dir"])
LICENSE_DIR = PurePosixPath("licenses") / RUNTIME_DIR.name


def selects_plugin(relative, platform):
    """Match only native VLC modules used by the desktop player."""
    relative = PurePosixPath(relative)
    suffix = "_plugin.dll" if platform == "windows_x64" else "_plugin.so"
    if len(relative.parts) != 2 or not relative.name.startswith("lib") or not relative.name.endswith(suffix):
        return False
    shared = MANIFEST["plugins"]
    target = MANIFEST[platform]
    module = relative.as_posix().removesuffix(suffix)
    return (relative.parts[0] in shared["groups"] or relative.parts[0] in target["plugin_groups"]
            or module in shared["modules"] or module in target["plugin_modules"])
