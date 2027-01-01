"""Exercise Explorer and magnet handoff across real Windows processes."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from urllib.parse import urlencode

from smoke_linux_playback import bencode
from smoke_windows_desktop import powershell_command, run_desktop
from smoke_windows_tray import check_desktop, start_test_notification_area


SCENARIOS = ("review", "review-queue", "review-overflow", "takeover", "deferred", "restart", "restart-active", "maintenance", "locked-review", "tray-recovery")


def queue_labels(language):
    labels = dict(count="{0} en espera", waiting="Pendientes de revisión", skip="Omitir {0}", cancel="Cancelar",
                  detach="Separar diálogo en una ventana", dock="Acoplar diálogo a la biblioteca", magnet="Añadir magnet",
                  link="Enlace magnet", select="Seleccionar {0}", add="Añadir", open="Abrir torrent", view="Ver archivos")
    if language == "es":
        return labels
    path = Path(__file__).resolve().parents[1] / "src-tauri" / "locales" / f"desktop.{language}.tsv"
    catalogue = dict(line.split("\t", 1) for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    return {key: catalogue[value] for key, value in labels.items()}


def prepare(work, theme, language):
    profile = work / "profile"
    profile.mkdir()
    for name, value in (("language", language), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"theme": theme, "close_to_tray": False, "desktop_notifications": False})):
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
    name = "Cartas de navegación"
    data = b"Route A"
    info = {b"name": name.encode(), b"piece length": 16384, b"pieces": hashlib.sha1(data).digest(),
            b"files": [{b"path": [b"Ruta A.txt"], b"length": len(data)}], b"private": 1}
    path = work / "Entrada del puerto.torrent"
    path.write_bytes(bencode({b"info": info, b"announce": b"http://127.0.0.1:1/original"}))
    variant = work / "Entrada alternativa.torrent"
    variant.write_bytes(bencode({b"info": info, b"announce": b"http://127.0.0.1:1/alternate"}))
    digest = hashlib.sha1(bencode(info)).hexdigest()
    next_name = "Cuaderno del arrecife"
    next_data = b"Route B"
    next_info = {**info, b"name": next_name.encode(), b"pieces": hashlib.sha1(next_data).digest(),
                 b"files": [{b"path": [b"Ruta B.txt"], b"length": len(next_data)}]}
    next_file = work / "Segundo cuaderno.torrent"
    next_file.write_bytes(bencode({b"info": next_info, b"announce": b"http://127.0.0.1:1/restart"}))
    next_digest = hashlib.sha1(bencode(next_info)).hexdigest()
    # These are draft links. Neither one needs a tracker or peer to open for review.
    first = "magnet:?" + urlencode({"xt": f"urn:btih:{digest}", "dn": name})
    second = first + "&" + urlencode({"tr": "http://127.0.0.1:1/otra-fuente"})
    charts = []
    for index in range(1, 15):
        title = f"Carta del puerto {index:02}"
        chart_hash = hashlib.sha1(title.encode()).hexdigest()
        charts.append({"name": title, "url": "magnet:?" + urlencode({"xt": f"urn:btih:{chart_hash}", "dn": title})})
    (work / "case.json").write_text(json.dumps(dict(file=str(path), variant=str(variant), name=name, nextName=next_name,
                                                    nextFile=str(next_file), first=first, second=second, charts=charts,
                                                    review=queue_labels(language))), encoding="utf-8")
    return {"review": (digest, variant), "restart": (next_digest, next_file)}


def run(app, scenario, theme, language, capture_directory):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-shell-open-") as directory:
        work = Path(directory)
        expected = prepare(work, theme, language).get(scenario)
        last = None

        def progress():
            nonlocal last
            marker = work / "phase"
            if marker.exists():
                phase = marker.read_text(encoding="utf-8-sig")
                if phase and phase != last:
                    print(phase, flush=True)
                    last = phase

        try:
            run_desktop(app, work, Path(__file__), ("--case", scenario), tick=progress,
                        timeout=180 if scenario in {"restart-active", "review-overflow"} else 110)
        finally:
            if capture_directory:
                captures = [*work.glob("review-*.png"), work / "review-alignment.jsonl"]
                for capture in captures:
                    if capture.is_file():
                        capture_directory.mkdir(parents=True, exist_ok=True)
                        prefix = f"{language}-" if language != "es" else ""
                        name = "review-overflow-alignment.jsonl" if scenario == "review-overflow" and capture.suffix == ".jsonl" else capture.name
                        shutil.copyfile(capture, capture_directory / f"{prefix}{theme}-{name}")
        session = work / "profile/session/session.json"
        rows = json.loads(session.read_text(encoding="utf-8-sig")).get("torrents", {}) if session.exists() else {}
        if expected:
            digest, source = expected
            saved = session.parent / (digest + ".torrent")
            if (len(rows) != 1 or next(iter(rows.values()))["is_paused"] is not True
                    or saved.read_bytes() != source.read_bytes()):
                raise RuntimeError("The library did not retain exactly the confirmed paused offer and its tracker")
        elif rows:
            raise RuntimeError("Opening a draft registered an unconfirmed transfer")
        inbox = work / "profile/open-requests"
        if inbox.exists() and any(inbox.iterdir()):
            raise RuntimeError("The primary retained a request or checkpoint after the user finished its review")
        case = json.loads((work / "case.json").read_text(encoding="utf-8"))
        diagnostics = (work / "profile/diagnostics/debug.log").read_text(encoding="utf-8-sig").casefold()
        private = [Path(case[key]).name for key in ("file", "variant", "nextFile")]
        if any(value.casefold() in diagnostics for value in [*private, str(work), "magnet:?", case["first"], case["second"]]):
            raise RuntimeError("The diagnostic log disclosed a private shell path or magnet")
        print(f"Windows shell handoff passed ({scenario}).", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--case", choices=SCENARIOS)
    parser.add_argument("--theme", choices=("light", "dark"), default="light")
    parser.add_argument("--overflow-language", choices=("es", "en"), default="es", help="Language of the long-queue layout case.")
    parser.add_argument("--capture-directory", type=Path, help="Keep the native import review screenshots.")
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    application = args.application.resolve(strict=True)
    if args.worker:
        check_desktop()
        if args.case in {"review", "tray-recovery"}:
            start_test_notification_area()
        helpers = ("smoke_windows_review_queue.ps1",) if args.case in {"review-queue", "review-overflow"} else ()
        cmd = powershell_command(application, args.worker, Path(__file__).with_suffix(".ps1"), ("-Scenario", args.case), helpers)
        raise SystemExit(subprocess.run(cmd, creationflags=subprocess.CREATE_NO_WINDOW).returncode)
    for scenario in ((args.case,) if args.case else SCENARIOS):
        language = args.overflow_language if scenario == "review-overflow" else "es"
        run(application, scenario, args.theme, language, args.capture_directory)
