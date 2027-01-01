"""Move a download slot to a paused film in the packaged Windows player."""

import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_seek_fixture import Fixture, PIECE
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import FILES, PriorityFixture
from smoke_windows_seek import verified_on_disk


def prepare(work, film, atlas, seek_cycles):
    session = film.profile / "session"
    session.mkdir()
    rows = {}
    for index, (torrent, source) in enumerate(((atlas, atlas.metainfo), (film, film.torrent))):
        digest = torrent.digest.hex()
        tracker = f"http://127.0.0.1:{torrent.tracker.server_address[1]}/announce"
        rows[index] = {"info_hash": digest, "output_folder": str(torrent.folder),
                       "is_paused": torrent is film, "trackers": [tracker]}
        shutil.copyfile(source, session / f"{digest}.torrent")
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    policy = {"limit": 1, "order": [atlas.digest.hex(), film.digest.hex()], "active": [atlas.digest.hex()]}
    (session / "download-queue.json").write_text(json.dumps(policy), encoding="utf-8")
    (film.profile / "library-view.json").write_text(
        json.dumps({"theme": "dark", "desktop_notifications": False, "close_to_tray": False}), encoding="utf-8")
    (film.profile / "language.json").write_text('"es"', encoding="utf-8")
    (film.profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    settings = {"film": film.file.name, "atlas": "Atlas de costa", "cycles": seek_cycles,
                "missing_start": min(film.missing) * PIECE, "missing_end": (max(film.missing) + 1) * PIECE}
    (work / "files.json").write_text(json.dumps(settings), encoding="utf-8")
    return session


def file_digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").digest()


def atlas_digests(atlas):
    return {name: file_digest(atlas.folder / name) for name in FILES if (atlas.folder / name).is_file()}


def verify(app, work, film, atlas, capture, seek_cycles, baseline):
    session = prepare(work, film, atlas, seek_cycles)
    # The background transfer only needs to own a slot and download one real piece.
    # Seed its first piece on disk and serve its second, leaving the atlas incomplete.
    coast = atlas.folder / FILES[0]
    coast.write_bytes(atlas.payload[:PIECE])
    atlas.advertised = {0, 1}
    atlas.gate.set()
    kept = None
    phase = ""

    def tick():
        nonlocal kept, phase
        try:
            step = (work / "phase.txt").read_text(encoding="utf-8")
            if step and step != phase:
                print(step, flush=True)
                phase = step
        except (FileNotFoundError, PermissionError):
            pass
        if kept is None and atlas.sent_bytes >= PIECE:
            with coast.open("rb") as stream:
                if stream.read(2 * PIECE) == atlas.payload[:2 * PIECE]:
                    kept = atlas_digests(atlas)
                    (work / "active-piece").touch()
        if not film.gate.is_set() and (work / "promoted").exists() and film.requested.is_set():
            if film.sent_bytes or not film.announced.is_set():
                raise RuntimeError("The waiting film received data before taking its slot")
            with film.file.open("rb") as media:
                media.seek(film.target_piece * PIECE)
                if media.read(PIECE) != bytes(PIECE):
                    raise RuntimeError("The seek target already existed before the handoff")
            film.release()

    try:
        options = (["-Capture"] if capture else []) + (["-Baseline"] if baseline else [])
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                    tick=tick, timeout=160 + 35 * (seek_cycles - 1), helpers=("smoke_windows_transport.ps1",))
    except (RuntimeError, TimeoutError) as error:
        details = (f"{error}\nPhase: {phase}; atlas sent {atlas.sent_bytes} bytes; film sent {film.sent_bytes} bytes; "
                   f"film peer announced={film.announced.is_set()}, connected={film.connected.is_set()}, "
                   f"requested={film.requested.is_set()}, released={film.gate.is_set()}; "
                   f"target piece={film.target_piece}, verified={bool(verified_on_disk(film, {film.target_piece}))}.")
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            capture.with_suffix(".txt").write_text(details, encoding="utf-8")
        raise RuntimeError(details) from error
    finally:
        if capture:
            capture.parent.mkdir(parents=True, exist_ok=True)
            for source, suffix in (("queued", ""), ("pending", "-pending"), ("settled", "-settled"),
                                   ("failure", "-failure"), ("statistics", "-statistics")):
                if (work / f"{source}.png").is_file():
                    shutil.copyfile(work / f"{source}.png", capture.with_stem(capture.stem + suffix))
    if kept is None or atlas_digests(atlas) != kept:
        raise RuntimeError("Displacing the active transfer changed its partially downloaded files")
    if film.target_piece not in verified_on_disk(film, film.served_pieces):
        raise RuntimeError("The target frame's piece was not supplied and verified on disk")
    missing = film.missing - film.advertised
    if not missing or verified_on_disk(film, missing):
        raise RuntimeError("The peer must leave unavailable pieces missing from the film")
    policy = json.loads((session / "download-queue.json").read_text(encoding="utf-8"))
    expected = {"limit": 1, "order": [film.digest.hex(), atlas.digest.hex()], "active": [film.digest.hex()]}
    rows = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]
    if policy != expected or {r["info_hash"]: r["is_paused"] for r in rows.values()} != {
            atlas.digest.hex(): True, film.digest.hex(): False}:
        raise RuntimeError("The handoff was not preserved in the queue and library")
    seek_label = "seek" if seek_cycles == 1 else "seeks"
    print(f"Verified one download slot, the displaced transfer's {atlas.sent_bytes} downloaded bytes, "
          f"{seek_cycles} queued {seek_label}, the paused blue frame at 0:48, resumed playback and {len(missing)} missing pieces.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the queued player's window as a PNG")
    parser.add_argument("--seek-cycles", type=int, choices=range(1, 7), default=2,
                        help="visit the missing scene this many times before taking the download slot (default 2)")
    parser.add_argument("--baseline", action="store_true", help="compare a version before 0.123 without seek statistics")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-queued-playback-") as directory:
        work = Path(directory)
        with Fixture(work, center_marker=True) as film, ExitStack() as cleanup:
            atlas = PriorityFixture(work / "atlas", cleanup)
            verify(app, work, film, atlas, args.capture, args.seek_cycles, args.baseline)


if __name__ == "__main__":
    main()
