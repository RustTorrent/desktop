"""Exercise the weekly bandwidth schedule and measure a loopback download across its boundary."""

import argparse
from datetime import datetime, timedelta
import json
from pathlib import Path
import shutil
import tempfile
import time

from smoke_seek_fixture import Fixture, PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_seek import verified_on_disk


def verify(app, work, peer, capture):
    profile = peer.profile
    session = profile / "session"
    session.mkdir()
    config = session / "bandwidth.json"
    config.write_text(json.dumps({"downloadKib": 0, "uploadKib": 0, "alternativeDownloadKib": 16,
                                  "alternativeUploadKib": 8, "alternative": False}), encoding="utf-8")
    for name, value in [("language", "es"), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"theme": "dark", "close_to_tray": False, "desktop_notifications": False})]:
        (profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
    worker = Path(__file__).with_suffix(".ps1")
    phase = ""

    def report():
        nonlocal phase
        try:
            current = (work / "phase").read_text(encoding="utf-8")
        except (FileNotFoundError, PermissionError):
            return
        if current and current != phase:
            print(current, flush=True)
            phase = current

    run_desktop(app, work, worker, ["-Capture"] if capture else [], tick=report, timeout=110,
                helpers=("smoke_windows_transfer_rows.ps1",))
    expected = json.loads((work / "expected.json").read_text(encoding="utf-8-sig"))
    schedule = {"enabled": True, "days": expected["days"], "startMinute": expected["startMinute"],
                "endMinute": expected["endMinute"]}
    saved = json.loads(config.read_text(encoding="utf-8"))
    if saved.get("schedule") != schedule or saved["alternativeDownloadKib"] != 16 or saved["downloadKib"] != 0:
        raise RuntimeError(f"The schedule or profile rates did not survive saving: {saved}")

    digest = peer.digest.hex()
    tracker = f"http://127.0.0.1:{peer.tracker.server_address[1]}/announce"
    row = {"info_hash": digest, "output_folder": str(peer.file.parent), "is_paused": False, "trackers": [tracker]}
    shutil.copyfile(peer.torrent, session / f"{digest}.torrent")
    (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
    offered = peer.missing & peer.advertised
    boundary = expected["boundary"]
    first = last = None
    finished = False
    peer.release()

    def measure():
        nonlocal first, last, finished
        report()
        now, received = time.time(), peer.sent_bytes
        if now < boundary and received:
            if first is None:
                first = (now, received)
            last = (now, received)
            elapsed = now - first[0]
            if received - first[1] > 16_384 * elapsed + 2 * 16_384:
                raise RuntimeError("The scheduled 16 KiB/s limit was exceeded before its end")
        if not finished and received >= len(offered) * PIECE:
            if now < boundary or not first or not last or last[0] - first[0] < 6 or last[1] < PIECE:
                raise RuntimeError(f"No sustained rate-limited interval observed: {first}, {last}, end {boundary}")
            if verified_on_disk(peer, offered) != offered:
                return
            after = received - last[1]
            if after < 512 * 1024 or after <= 32_768 * (now - last[0]):
                raise RuntimeError("The loopback transfer did not accelerate above the alternative limit")
            print(f"Before the boundary: {last[1]} bytes received at up to 16 KiB/s. "
                  f"After it: {after} more bytes within {now - last[0]:.1f} s; "
                  f"{len(offered)} pieces verified on disk.", flush=True)
            (work / "download-verified").touch()
            finished = True

    run_desktop(app, work, worker, ["-Reopen"], tick=measure, timeout=195,
                helpers=("smoke_windows_transfer_rows.ps1",))
    final = json.loads(config.read_text(encoding="utf-8"))
    if not finished or final.get("schedule") != schedule:
        raise RuntimeError("Resuming the schedule did not preserve its saved days and times")
    if capture:
        shutil.copyfile(work / "schedule.png", capture)


def verify_status(app, work, language, capture_directory, daytime=False):
    """Compare a saved daily schedule with its inverse without changing the system clock."""
    worker = Path(__file__).with_name("smoke_windows_schedule_status.ps1")
    catalogue = {}
    if language != "es":
        root = worker.resolve().parents[1] / "src-tauri" / "locales"
        for table in root.glob(f"*.{language}.tsv"):
            catalogue.update(line.split("\t", 1) for line in table.read_text(encoding="utf-8-sig").splitlines()
                             if "\t" in line)

    def tr(key):
        return key if language == "es" else catalogue[key]

    session = work / "profile" / "session"
    session.mkdir(parents=True)
    now = datetime.now()
    minute = now.hour * 60 + now.minute
    start, end = 22 * 60, 8 * 60
    # Keep the real boundary away from a slow test run.
    if min(abs(minute - start), abs(minute - end)) < 10:
        start, end = 21 * 60, 7 * 60
    if daytime:
        start, end = end, start
    active = (minute >= start or minute < end) if start > end else start <= minute < end
    next_minute = end if active else start

    def clock(minutes):
        return f"{minutes // 60:02}:{minutes % 60:02}"

    next_date = now.date() + timedelta(days=next_minute <= minute)
    today = tr("Cambiará a {0} hoy a las {1}")
    tomorrow = tr("Cambiará a {0} mañana a las {1}")
    pending_today = tr("Al guardar · {0} hasta las {1} de hoy")
    pending_tomorrow = tr("Al guardar · {0} hasta mañana a las {1}")
    schedule = dict(enabled=True, days=127, startMinute=start, endMinute=end)
    rates = dict(downloadKib=52, uploadKib=0, alternativeDownloadKib=0, alternativeUploadKib=52)
    (session / "bandwidth.json").write_text(json.dumps(dict(rates, alternative=False, schedule=schedule)), encoding="utf-8")
    for name, value in [("language", language), ("native-updates", {"check": False, "install": False}),
                        ("library-view", {"theme": "light" if language == "fr" else "dark", "close_to_tray": False})]:
        (session.parent / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")

    normal = (tr("Normal"), rates["downloadKib"], rates["uploadKib"])
    alternate = (tr("Alternativo"), rates["alternativeDownloadKib"], rates["alternativeUploadKib"])
    (actual, down, up), (other, other_down, other_up) = (alternate, normal) if active else (normal, alternate)
    # Inverting both endpoints and shifting by five minutes flips the current
    # profile and the next time while retaining the same local forecast date.
    edited = clock(next_minute + 5)
    original = clock(next_minute)
    clock_help = (tr("Hora local. Fuera de este horario se usa el perfil normal.") if daytime else
                  tr("Hora local. El perfil normal vuelve a activarse al día siguiente, a las {0}.").format(clock(end)))
    labels = dict(policy=tr("Horario · Alternativo" if active else "Horario · Normal"),
                  actual=tr("En uso · {0}").format(actual), normalInUse=tr("En uso · {0}").format(tr("Normal")),
                  forecastDate=next_date.isoformat(), forecastToday=today.format(other, original),
                  forecastTomorrow=tomorrow.format(other, original), forecastVerb=today.split("{0}")[0],
                  pendingVerb=pending_today.split("{0}")[0], pendingToday=pending_today.format(other, edited),
                  pendingTomorrow=pending_tomorrow.format(other, edited),
                  reenabledToday=pending_today.format(actual, original),
                  reenabledTomorrow=pending_tomorrow.format(actual, original),
                  editedStart=clock(end + 5), editedEnd=clock(start + 5),
                  start=tr("Hora de inicio"), end=tr("Hora de fin"), invalid=tr("Escribe la hora en formato HH:MM."),
                  other=other, currentDownload=down, currentUpload=up, otherDownload=other_down, otherUpload=other_up,
                  download=tr("Bajada"), upload=tr("Subida"), unit=tr(" KiB/s"), unlimited=tr("Sin límite"),
                  rateHelp=tr("Introduce un límite en KiB/s. Usa 0 para quitarlo."),
                  profileHelp=tr("El horario elige el perfil activo."), normal=tr("Normal"),
                  manual=tr("Perfil normal"), settings=tr("Ajustes"), connection=tr("Conexión"),
                  configure=tr("Configurar horario…"), edit=tr("Editar límites del perfil"), save=tr("Guardar"),
                  cancel=tr("Cancelar"), detach=tr("Separar diálogo en una ventana"),
                  schedule=tr("Programar el perfil alternativo"), follow=tr("Seguir horario"),
                  scheduleHelp=tr("Marca los días en que empieza el horario."), clockHelp=clock_help)
    (work / "labels.json").write_text(json.dumps(labels), encoding="utf-8")
    try:
        options = ["-Capture"] if capture_directory else []
        run_desktop(app, work, worker, options, timeout=210)
    except TimeoutError as exc:
        phase = work / "phase"
        raise RuntimeError(f"Windows did not finish {phase.read_text() if phase.exists() else 'starting the library'}") from exc
    finally:
        if capture_directory:
            capture_directory.mkdir(parents=True, exist_ok=True)
            prefix = f"{language}-daytime" if daytime else language
            for source in (*work.glob("*.png"), work / "help-layout.json"):
                if source.is_file():
                    shutil.copyfile(source, capture_directory / f"{prefix}-{source.name}")
    saved = json.loads((session / "bandwidth.json").read_text(encoding="utf-8"))
    if saved != dict(rates, alternative=False, schedule=schedule):
        raise RuntimeError(f"Restoring the saved policy changed the schedule or rates: {saved}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native settings window")
    parser.add_argument("--status", choices=("es", "en", "fr"), help="test the saved and draft profile status")
    parser.add_argument("--daytime", action="store_true", help="use the opposite saved interval with --status")
    parser.add_argument("--capture-directory", type=Path, help="save the full and detail images from --status")
    args = parser.parse_args()
    if args.daytime and not args.status:
        parser.error("--daytime requires --status")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-weekly-schedule-") as directory:
        work = Path(directory)
        app = args.application.resolve(strict=True)
        if args.status:
            verify_status(app, work, args.status, args.capture_directory, args.daytime)
            interval = "daytime" if args.daytime else "overnight"
            print(f"Verified the live {interval} profile, pending forecast, invalid time and cancellation in {args.status}.")
        else:
            with Fixture(work) as peer:
                verify(app, work, peer, args.capture)
            print("Verified weekly schedule editing, restart, background rate transition and manual profile selection.")
