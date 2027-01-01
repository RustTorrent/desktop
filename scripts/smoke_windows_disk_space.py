"""Exercise the disk space filter on four tiny trackerless, private transfers."""
import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_transfer_selection import NAMES, prepare


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--theme", choices=("light", "dark"), default="dark")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-space-filter-") as temp:
        work = Path(temp)
        # Different inspector file names help distinguish the library rows.
        rows, _ = prepare(work, limits=True, removal_theme=args.theme)
        profile = work / "profile"
        state = profile / "session/session.json"
        rows["0"]["is_paused"] = True
        for index in ("1", "3"):
            rows[index]["paused_for_space"] = True
        state.write_text(json.dumps({"torrents": rows}), encoding="utf-8")
        (profile / "language.json").write_text(json.dumps(args.language), encoding="utf-8")
        catalog = {}
        if args.language != "es":
            path = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{args.language}.tsv"
            catalog = dict(line.split("\t", 1) for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        labels = ["Espacio en disco", "Filtros", "Todas", "Reanudar ahora", "Ver todas las transferencias",
                  "No quedan transferencias pendientes por espacio.", "En pausa por espacio"]
        data = {"labels": {key: catalog.get(key, key) for key in labels}, "names": NAMES}
        (work / "case.json").write_text(json.dumps(data), encoding="utf-8")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"))
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                for source in work.glob("space-*.png"):
                    name = f"{args.language}-{args.theme}-{source.name}"
                    shutil.copyfile(source, args.capture_directory / name)
        saved = json.loads(state.read_text(encoding="utf-8"))["torrents"]
        assert set(saved) == set(rows)
        for key, row in saved.items():
            assert row["info_hash"] == rows[key]["info_hash"]
            assert row["is_paused"] == (key == "0") and not row.get("paused_for_space"), key
        print(f"Verified disk space recovery in {args.language} ({args.theme}), both layouts and saved states.")


if __name__ == "__main__":
    main()
