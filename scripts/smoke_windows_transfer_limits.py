"""Measure two local torrents while changing per-transfer and global speed limits in Windows."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import tempfile
import time

from smoke_seek_fixture import Fixture, PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_seek import verified_on_disk


LABELS = (
    "Límites de velocidad…", "Límites de velocidad", "Bajada", "Subida", "Máximo actual",
    "Máximo al guardar", "Máximo de bajada", "Máximo de subida", "Esta transferencia", "Ambos límites",
    "Perfil alternativo", "Perfil normal", "Normal", "Alternativo", " KiB/s", "Sin límite",
    "El perfil se comparte entre las transferencias. Usa 0 para seguirlo.", "Guardar", "Cancelar",
    "Introduce un entero entre 0 y 976562 KiB/s.", "Separar diálogo en una ventana", "Quitar límites",
    "Límites de esta transferencia", "Reanudar",
)


def check_saved(session, peers, saved_limit):
    rows = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]
    by_hash = {row["info_hash"]: row for row in rows.values()}
    if set(by_hash) != {peer.digest.hex() for peer in peers}:
        raise RuntimeError("The transfers changed while saving speed limits")
    for peer, expected in zip(peers, [saved_limit, (0, 0)]):
        row = by_hash[peer.digest.hex()]
        limits = row.get("ratelimits") or {}
        actual = tuple(limits.get(key) or 0 for key in ("download_bps", "upload_bps"))
        if actual != expected:
            raise RuntimeError(f"Incorrect persisted byte limits on {peer.file.name}: {actual} vs {expected}")


def verify(app, work, peers, capture, capture_directory=None, language="es", preview_only=False):
    limited, sibling = peers
    profile = limited.profile
    session = profile / "session"
    session.mkdir()
    for key, value in [("language", language), ("native-updates", {"check": False, "install": False}),
                       ("library-view", {"theme": "light" if language == "fr" else "dark",
                                         "close_to_tray": False, "desktop_notifications": False})]:
        (profile / f"{key}.json").write_text(json.dumps(value), encoding="utf-8")
    (session / "bandwidth.json").write_text(json.dumps({
        "downloadKib": 0, "uploadKib": 0, "alternativeDownloadKib": 64, "alternativeUploadKib": 0,
        "alternative": False}), encoding="utf-8")
    rows = {}
    for index, peer in enumerate(peers):
        digest = peer.digest.hex()
        shutil.copyfile(peer.torrent, session / f"{digest}.torrent")
        rows[str(index)] = {"info_hash": digest, "output_folder": str(peer.file.parent), "is_paused": True,
                            "trackers": [f"http://127.0.0.1:{peer.tracker.server_address[1]}/announce"]}
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    worker = Path(__file__).with_suffix(".ps1")
    helpers = ("smoke_windows_transfer_rows.ps1",)
    catalogues = worker.resolve().parents[1] / "src-tauri" / "locales"
    translations = dict(line.split("\t", 1) for catalogue in catalogues.glob(f"*.{language}.tsv")
                        for line in catalogue.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    labels = {key: key if language == "es" else translations[key] for key in LABELS}
    (work / "labels.json").write_text(json.dumps(labels), encoding="utf-8")
    options = ["-Capture"] if capture or capture_directory else []

    def run_editor(reopen=False, tick=None):
        try:
            run_desktop(app, work, worker, options + (["-Reopen"] if reopen else []),
                        tick=tick, helpers=helpers, timeout=150)
        finally:
            if capture_directory:
                capture_directory.mkdir(parents=True, exist_ok=True)
                for picture in work.glob("limits*.png"):
                    shutil.copyfile(picture, capture_directory / f"{language}-{picture.name}")

    run_editor()
    check_saved(session, peers, (16 * 1024, 7 * 1024))
    if capture:
        shutil.copyfile(work / "limits.png", capture)
    if preview_only:
        return

    offered = [peer.missing & peer.advertised for peer in peers]
    targets = [len(pieces) * PIECE for pieces in offered]
    phase = 0
    start = baseline = 0

    def measure():
        nonlocal phase, start, baseline
        now, count = time.monotonic(), limited.sent_bytes
        if phase == 0 and all(peer.requested.is_set() for peer in peers):
            for peer in peers:
                peer.release()
            phase = 1
        elif phase == 1 and sibling.sent_bytes >= targets[1] and verified_on_disk(sibling, offered[1]) == offered[1]:
            if count >= targets[0] // 2:
                raise RuntimeError("The limited transfer advanced alongside the unlimited sibling")
            # Exclude the refill and any queued requests while the test peers were held.
            start, baseline, phase = now, count, 2
        elif phase == 2:
            elapsed, delta = now - start, count - baseline
            if delta > 16_384 * elapsed + 32_768:
                raise RuntimeError("The per-transfer limit was exceeded")
            if elapsed >= 7 and delta >= PIECE:
                print(f"Sibling delivered {targets[1]} verified bytes. Limited transfer delivered {delta} bytes "
                      f"in {elapsed:.2f} s with its 16 KiB/s cap.", flush=True)
                (work / "individual-verified").touch()
                phase = 3
        elif phase == 3 and (work / "combined").exists():
            start, baseline, phase = now, count, 4
        elif phase == 4:
            elapsed, delta = now - start, count - baseline
            if delta > 65_536 * elapsed + 2 * PIECE:
                raise RuntimeError("The higher individual limit bypassed the global profile")
            if elapsed >= 7 and delta >= 32_768 * elapsed:
                print(f"With 256 KiB/s per transfer and 64 KiB/s globally: {delta} bytes in {elapsed:.2f} s.", flush=True)
                phase = 5
                (work / "global-verified").touch()
        elif phase == 5:
            # Use the last sample before the click. UI automation speed and window
            # redraws between clearing the individual limit and restoring Normal vary.
            if (work / "restoring-normal").exists():
                phase = 6
            else:
                start, baseline = now, count
        elif phase == 6 and count >= targets[0] and verified_on_disk(limited, offered[0]) == offered[0]:
            elapsed, delta = now - start, count - baseline
            if delta < 512 * 1024 or delta <= 65_536 * elapsed + 2 * PIECE:
                raise RuntimeError("Restoring the unlimited profile did not accelerate the transfer")
            print(f"After restoring Normal: {delta} bytes in {elapsed:.2f} s, "
                  f"{len(offered[0])} pieces verified on disk.", flush=True)
            (work / "finished").touch()
            phase = 7

    try:
        run_editor(reopen=True, tick=measure)
    except (TimeoutError, RuntimeError) as error:
        stats = ", ".join(f"{peer.file.name}: requested={peer.requested.is_set()}, bytes={peer.sent_bytes}"
                          for peer in peers)
        raise RuntimeError(f"Transfer limit measurements stopped at stage {phase} ({stats}). {error}") from error
    if phase != 7:
        raise RuntimeError(f"Rate measurements did not finish (stage {phase})")
    check_saved(session, peers, (0, 0))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native per-transfer speed dialog")
    parser.add_argument("--capture-directory", type=Path, help="save whole-window and detail captures")
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--preview-only", action="store_true", help="check the open editor and persistence only")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-transfer-limits-") as directory, ExitStack() as stack:
        work = Path(directory)
        peers = [stack.enter_context(Fixture(work, filename="Costa norte.avi")),
                 stack.enter_context(Fixture(work / "other", filename="Costa sur.avi"))]
        verify(args.application.resolve(strict=True), work, peers, args.capture, args.capture_directory,
               args.language, args.preview_only)
