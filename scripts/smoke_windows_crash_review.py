"""Review a synthetic crash on an isolated Windows desktop without sending a report."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop


def run(application, theme, captures):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-crash-review-") as folder:
        work = Path(folder).resolve()
        profile = work / "profile"
        profile.mkdir()
        for name, value in {
            "language": "es",
            "library-view": {"theme": theme, "close_to_tray": False, "desktop_notifications": False},
            "native-updates": {"check": False, "install": False},
            "usage-consent": None,
        }.items():
            (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")

        # Exercise both dismissal paths, each at a different final window size.
        action = "Escape" if theme == "dark" else "Cancel"
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options=(action,), timeout=180)
            evidence = json.loads((work / "bounds.json").read_text(encoding="utf-8-sig"))
            if set(evidence["frames"]) != {"680x470", "1120x720"} or evidence["dismissal"] != action:
                raise RuntimeError("Missing crash review measurements")
            if (profile / "diagnostics/session.active").exists():
                raise RuntimeError("The clean restart left an active session marker")
            print(f"Crash review passed ({theme}, {action}, running {evidence['version']}).", flush=True)
        finally:
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for source in (*work.glob("*.png"), work / "bounds.json", work / "error.txt"):
                    if source.is_file():
                        shutil.copyfile(source, captures / f"{theme}-{source.name}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--theme", choices=("dark", "light"))
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    executable = args.application.resolve(strict=True)
    for theme in ("dark", "light"):
        if args.theme in (None, theme):
            run(executable, theme, args.capture_directory)
