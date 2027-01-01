"""Exercise library counts, search recovery and keyboard selection on a private desktop."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop
from smoke_windows_transfer_menu import prepare as prepare_atlas
from smoke_windows_transfer_selection import check_files, check_session


# The first two transfers share an original title but have different local names.
# The second and third share a category. Each match must identify the right rows.
CASES = {
    "es": ("faros bahia", "litoral estudio", "bahia estudio", "Cartografía", "cartografia"),
    "en": ("bay beacon", "survey coastal", "beacon survey", "Côte d’Azur", "cote"),
    "fr": ("phares baie", "littoral etude", "etude phares", "Cartes côtières", "cotieres"),
}
SEARCH_LABELS = {
    "showing": "Mostrando {0} de {1}",
    "total": "{0} transferencias",
    "everywhere": "Buscar en toda la biblioteca ({0})",
    "showAll": "Ver todas las transferencias",
}
TRACKER_MARKER = "local-search-only"


def prepare(work, language, theme):
    states, files = prepare_atlas(work, language, theme, alias_actions=True)
    profile = work / "profile"
    session = profile / "session/session.json"
    data = json.loads(session.read_bytes())
    for row in data["torrents"].values():
        row["is_paused"] = True
        states[row["info_hash"]] = True
    session.write_text(json.dumps(data), encoding="utf-8")
    for path in session.parent.glob("*.torrent"):
        files[path] = path.read_bytes()

    fixture = json.loads((work / "menu.json").read_bytes())
    labels = SEARCH_LABELS
    if language != "es":
        source = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
        translations = dict(line.split("\t", 1) for line in source.read_text(encoding="utf-8-sig").splitlines()
                            if "\t" in line)
        labels = {key: translations[text] for key, text in SEARCH_LABELS.items()}
    fixture["labels"].update(labels)
    rows = fixture["rows"]
    local, original, mixed, category, term = CASES[language]
    categories = profile / "categories.json"
    catalog = json.loads(categories.read_bytes())
    catalog.update(names=[category], assignments={row["hash"]: category for row in rows[1:3]})
    categories.write_text(json.dumps(catalog), encoding="utf-8")
    digest = rows[3]["hash"].upper()
    # Reverse the library order. Search preserves the entered order in the
    # field, while keyboard selection must still follow the visible table.
    single = rows[1]["hash"]
    magnet = (f"magnet:?xt=urn:btih:{single.upper()}&dn=Wrong+title"
              f"&tr=https%3A%2F%2Ftracker.invalid%2F{TRACKER_MARKER}")
    fixture["queries"] = {
        "local": local, "original": original, "mixed": mixed, "category": term,
        "combined": f"{term} {local}", "digest": digest, "prefix": digest[:8],
        "scope": category, "noMatch": f"{term} {digest[:8]}",
        "pair": f'{rows[4]["hash"]} {rows[2]["hash"]}',
        "magnet": magnet, "canonical": single,
        "batch": f"{digest}\r\n{magnet}", "batchHashes": f"{digest.lower()} {single}",
        "conflict": f"{magnet}&xt=urn:btih:{digest}",
    }
    (work / "search.json").write_text(json.dumps(fixture), encoding="utf-8")
    return states, files, catalog


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=tuple(CASES), default="es")
    parser.add_argument("--theme", choices=("light", "dark"), default="dark")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-library-search-") as directory:
        work = Path(directory)
        states, files, catalog = prepare(work, args.language, args.theme)
        try:
            run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                        ["-SaveSearchFrames"] if args.capture_directory else [],
                        helpers=("smoke_windows_transfer_rows.ps1",), timeout=210)
            check_files(files, set())
            check_session(work, states)
            session = json.loads((work / "profile/session/session.json").read_bytes())
            if any(row.get("trackers") for row in session["torrents"].values()):
                raise RuntimeError("A search changed the tracker list")
            for file in (work / "profile").glob("*.json"):
                if TRACKER_MARKER.encode() in file.read_bytes():
                    raise RuntimeError("A search saved a tracker address in the profile")
            saved = json.loads((work / "profile/categories.json").read_bytes())
            if any(saved.get(key) != value for key, value in catalog.items()):
                raise RuntimeError("Searching changed categories or local transfer names")
        finally:
            if args.capture_directory:
                folder = args.capture_directory / f"{args.language}-{args.theme}"
                folder.mkdir(parents=True, exist_ok=True)
                for path in work.glob("search-*.png"):
                    shutil.copyfile(path, folder / path.name)
    print("Verified F3, name, category, hash groups, local magnet lookup, result counts, recovery, Down and scoped Ctrl+A "
          f"at 1120 and 680 px ({args.language}, {args.theme}).")


if __name__ == "__main__":
    main()
