"""Review a batch of offline magnet links on an isolated Windows desktop."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop


def labels(language, compatibility=False):
    names = dict(open="Abrir torrent", title="Añadir magnet", single="Enlace magnet",
                 multiple="Varios enlaces", back="Un enlace", links="Enlaces magnet", review="Revisar enlaces",
                 invalid="Revisa el enlace de la línea {0}.", result="Para revisar: {0} · Repetidos: {1}",
                 detach="Separar diálogo en una ventana", dock="Acoplar diálogo a la biblioteca",
                 cancel="Cancelar", view="Ver archivos", count="{0} en espera",
                 waiting="Pendientes de revisión", skip="Omitir {0}")
    if compatibility:
        names.update(v2="Línea {0} · Solo v2. Usa un magnet v1 o híbrido.",
                     conflict="Línea {0} · El enlace tiene dos hashes distintos.")
    if language == "es":
        return names
    catalogue = Path(__file__).resolve().parents[1] / "src-tauri/locales" / f"desktop.{language}.tsv"
    text = dict(line.split("\t", 1) for line in catalogue.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    return {key: text[value] for key, value in names.items()}


def correction_case():
    # More than a viewport between the errors and after the first one. A byte
    # offset would miss the selection after the accented display names.
    lines, errors = [], []
    for index in range(1, 17):
        if index in (2, 5, 9, 15):
            lines.append("")
        link = f"magnet:?xt=urn:btih:{index:040x}&dn=Río-{index}"
        if index in (3, 12):
            invalid = f"magnet:?xt=urn:btih:inválido-{index}"
            errors.append(dict(line=len(lines) + 1, invalid=invalid, replacement=link))
            link = f"  {invalid}   "
        lines.append(link)
    return dict(lines=lines, errors=errors, distinct=len(set(lines) - {""}), repeated=0)


def compatibility_case():
    # These two complete links differ only in their trackers. Coalescing the
    # whole batch by hash would silently discard the second source.
    v1 = "urn:btih:" + "1" * 40
    v2 = "urn:btmh:1220" + "ab" * 32
    hybrid = f"magnet:?xt={v1}&xt={v2}&dn=Río&tr=https%3A%2F%2F"
    first = hybrid + "a.invalid%2Fannounce"
    second = hybrid + "b.invalid%2Fannounce"
    lines = [first, ""]
    errors = []
    for kind, invalid, replacement in (
        ("v2", "magnet:?%78t=" + v2.replace(":", "%3A"), second),
        ("invalid", f"magnet:?xt={v2[:-1]}", first),
        ("conflict", f"magnet:?xt={v1}&xt=urn:btih:" + "2" * 40, second),
    ):
        lines.append(f"  {invalid}  ")
        errors.append(dict(line=len(lines), invalid=invalid, replacement=replacement, kind=kind))
    return dict(lines=lines, errors=errors, distinct=2, repeated=2, first=first, second=second)


def run(application, language, theme, mode, captures, compatibility=False):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-batch-", ignore_cleanup_errors=True) as directory:
        work = Path(directory)
        profile = work / "profile"
        profile.mkdir()
        settings = {
            "language": language,
            "native-updates": {"check": False, "install": False},
            "library-view": {"theme": theme, "close_to_tray": False, "desktop_notifications": False},
        }
        for key, value in settings.items():
            (profile / f"{key}.json").write_text(json.dumps(value), encoding="utf-8")
        captions = labels(language, compatibility)
        case = compatibility_case() if compatibility else correction_case()
        for error in case["errors"]:
            error["status"] = captions[error.get("kind", "invalid")].format(error["line"])
        (work / "labels.json").write_text(json.dumps(captions), encoding="utf-8")
        (work / "corrections.json").write_text(json.dumps(case), encoding="utf-8")
        options = ["-Mode", mode]
        if compatibility:
            options.append("-Compatibility")
        if captures:
            options.append("-Capture")
        print(f"Checking magnet drafts ({language}, {theme}, {mode})", flush=True)
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options,
                        helpers=("smoke_windows_transfer_rows.ps1",), timeout=180)
        finally:
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                prefix = "compatibility-" if compatibility else ""
                for image in work.glob("*.png"):
                    shutil.copyfile(image, captures / f"{language}-{theme}-{prefix}{image.name}")
        session = profile / "session/session.json"
        if session.is_file() and json.loads(session.read_text(encoding="utf-8-sig")).get("torrents"):
            raise RuntimeError("A draft registered a transfer without confirmation")
        if compatibility:
            print("Passed v2, malformed and conflicting links, then reviewed both hybrid sources.", flush=True)
        else:
            print("Passed two offscreen corrections, exact duplicate removal and both manual reviews.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), help="Default: all three languages")
    parser.add_argument("--theme", choices=("light", "dark"), help="Default: both themes")
    parser.add_argument("--mode", choices=("attached", "detached", "both"), default="both")
    parser.add_argument("--compatibility", action="store_true",
                        help="Correct v2-only, malformed and conflicting links and cancel both hybrid reviews.")
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    for language in ([args.language] if args.language else ("es", "en", "fr")):
        for theme in ([args.theme] if args.theme else ("dark", "light")):
            run(args.application.resolve(strict=True), language, theme, args.mode, args.capture_directory,
                args.compatibility)
