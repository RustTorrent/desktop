"""Open duplicate magnets and .torrent files in a private Windows library."""

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import tempfile
import threading
from urllib.parse import urlencode
from uuid import uuid4

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


PUBLIC = "Atlas de mareas"
PRIVATE = "Registro de boyas"


class Tracker(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.server.contacted.set()
        data = bencode({b"interval": 3600, b"peers": b""})
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def prepare(work, port, review_changes=False):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    for key, value in [("language", "es"), ("native-updates", {"check": False, "install": False}),
                       ("library-view", {"theme": "dark", "close_to_tray": False, "desktop_notifications": False})]:
        (profile / f"{key}.json").write_text(json.dumps(value), encoding="utf-8")
    origin = f"http://127.0.0.1:{port}"
    existing, new = [f"{origin}/{path}/announce?key=fixture-{path}" for path in ("survey", "export")]
    optional = f"http://localhost:{port}/alternate/announce?key=fixture-alternate"
    rows = {}
    for index, name in enumerate((PUBLIC, PRIVATE)):
        title = name.encode()
        files = [{b"path": [filename], b"length": len(content)}
                 for filename, content in [(b"Lecturas.csv", b"1,18"), (b"Notas.txt", b"Port")]]
        info = {b"name": title, b"piece length": 16384, b"pieces": hashlib.sha1(b"1,18Port").digest(),
                b"files": files}
        if index == 1:
            info[b"private"] = 1
        digest = hashlib.sha1(bencode(info)).hexdigest()
        (session / (digest + ".torrent")).write_bytes(bencode({b"info": info, b"announce": existing.encode()}))
        # These variants have identical info bytes and a different tracker envelope.
        (work / f"{index}.torrent").write_bytes(bencode({b"info": info, b"announce": new.encode(),
            b"announce-list": [[existing.encode(), new.encode()], [new.encode(), optional.encode()]]}))
        location = work / "Campañas del litoral" / digest
        location.mkdir(parents=True)
        (location / "Lecturas.csv").write_bytes(b"1,18")
        (location / "Notas.txt").write_bytes(b"Port")
        rows[str(index)] = {"info_hash": digest, "output_folder": str(location), "is_paused": True,
                            "only_files": [0], "file_priorities": {"0": "high"},
                            "trackers": [existing], "use_saved_trackers": True}
    def magnet(index, candidates):
        return "magnet:?" + urlencode([("xt", "urn:btih:" + rows[index]["info_hash"]), ("dn", "Unrelated copy"),
                                       *(("tr", url) for url in candidates)])

    candidates = [existing, new, new, optional]
    additional = [new]
    if review_changes:
        alternate = f"http://localhost:{port}"
        saved = [existing] + [f"{alternate}/survey/{i}/announce?key=fixture-survey-{i}" for i in range(253)]
        rows["0"]["trackers"] = saved
        candidates = [f"{alternate if i % 2 == 0 else origin}/station/{i}/announce?key=fixture-station-{i}"
                      for i in range(12)]
        additional = candidates
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    # The private transfer has an interrupted same-volume move. An occupied
    # destination must be reported separately from the original serving its data.
    private_hash = rows["1"]["info_hash"]
    pending = work / "Segunda campaña" / private_hash
    pending.mkdir(parents=True)
    (pending / "existing.txt").write_bytes(b"occupied")
    move = {"source": rows["1"]["output_folder"], "destination": str(pending), "token": str(uuid4())}
    (session / "folders.json").write_text(json.dumps({"moves": {private_hash: move}}), encoding="utf-8")
    case = {"name": PUBLIC, "private": PRIVATE, "magnet": magnet("0", candidates),
            "privateMagnet": magnet("1", candidates), "acceptedMagnet": magnet("0", [existing, new]),
            "file": str(work / "0.torrent"), "privateFile": str(work / "1.torrent"),
            "origin": origin, "publicFolder": rows["0"]["output_folder"], "privateFolder": rows["1"]["output_folder"],
            "pending": str(pending), "parallelAddition": additional[2] if review_changes else None}
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    return rows, additional


def check_session(work, original, public_trackers):
    rows = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
    if rows.keys() != original.keys():
        raise RuntimeError("Duplicate import changed the number or IDs of managed transfers")
    for index, previous in original.items():
        row = rows[index]
        trackers = public_trackers if index == "0" else previous["trackers"]
        if (row["trackers"] != trackers or not row["is_paused"] or row["only_files"] != previous["only_files"]
                or row["file_priorities"] != previous["file_priorities"]
                or row["info_hash"] != previous["info_hash"]
                or not Path(previous["output_folder"]).samefile(row["output_folder"])):
            raise RuntimeError(f"Unexpected managed state for transfer {index} after duplicate import")


def run(application, work, tracker, capture, review_changes):
    original, additions = prepare(work, tracker.server_port, review_changes)
    existing = original["0"]["trackers"]
    if review_changes:
        stages = {"freed": existing[1:], "added": [*existing[1:], additions[2]],
                  "merged": [*existing[1:], additions[2], additions[0], additions[4]]}
    else:
        stages = {"cancelled": existing, "shown": existing, "private": existing, "merged": existing + additions}
    confirmed = set()
    last_phase = None

    def observe():
        nonlocal last_phase
        # Both transfers are paused. Even reading the duplicate magnet must be local.
        if tracker.contacted.is_set():
            raise RuntimeError("A paused duplicate import contacted the loopback tracker")
        phase = work / "phase"
        if review_changes and phase.exists():
            current = phase.read_text(encoding="utf-8-sig")
            if current and current != last_phase:
                print(current, flush=True)
                last_phase = current
        for stage, expected in stages.items():
            if stage not in confirmed and (work / stage).exists():
                check_session(work, original, expected)
                confirmed.add(stage)
                (work / (stage + "-checked")).touch()
                if review_changes:
                    print(f"Verified the saved list at {stage}: {len(expected)} trackers.", flush=True)

    options = ["-Capture"] if capture else []
    helpers = ["smoke_windows_transfer_rows.ps1"]
    if review_changes:
        options.append("-ReviewChanges")
        helpers.append("smoke_windows_duplicate_changes.ps1")
    try:
        run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options,
                    tick=observe, timeout=260 if review_changes else 180, helpers=helpers)
    except (RuntimeError, TimeoutError):
        if capture and (work / "duplicate-failed.png").is_file():
            capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "duplicate-failed.png", capture.with_name(capture.stem + "-failed" + capture.suffix))
        raise
    if confirmed != set(stages) or tracker.contacted.is_set():
        raise RuntimeError("The duplicate review did not finish its local state checks")
    check_session(work, original, stages["merged"])
    pending_entry = json.loads((work / "profile/session/folders.json").read_text(encoding="utf-8"))["moves"][original["1"]["info_hash"]]
    target = Path(pending_entry["destination"])
    if (target / "existing.txt").read_bytes() != b"occupied" or pending_entry["source"] != original["1"]["output_folder"]:
        raise RuntimeError("Duplicate review changed the interrupted move or its destination")
    for log in (work / "profile/diagnostics").glob("*.log"):
        contents = log.read_bytes()
        if b"fixture-" in contents:
            raise RuntimeError("A duplicate tracker credential appeared in the diagnostic log")
    if capture:
        capture.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(work / "duplicate.png", capture)
        if not review_changes:
            for suffix in ("attached", "compact", "pending"):
                shutil.copyfile(work / f"duplicate-{suffix}.png", capture.with_name(capture.stem + "-" + suffix + capture.suffix))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the native duplicate review dialog")
    parser.add_argument("--review-changes", action="store_true", help="filter and reconcile a detached duplicate tracker review")
    args = parser.parse_args()
    # A Windows UIA provider can briefly retain the session marker while exiting.
    # Keep the test's original exception if that handle outlasts the isolated job.
    with tempfile.TemporaryDirectory(prefix="rusttorrent-duplicate-", ignore_cleanup_errors=True) as directory:
        with ThreadingHTTPServer(("127.0.0.1", 0), Tracker) as tracker:
            tracker.contacted = threading.Event()
            thread = threading.Thread(target=tracker.serve_forever, daemon=True)
            thread.start()
            try:
                run(args.application.resolve(strict=True), Path(directory), tracker, args.capture, args.review_changes)
            finally:
                tracker.shutdown()
                thread.join()
    if args.review_changes:
        print("Reopening kept the detached review and its draft. Filtered bulk choices respected two available slots. "
              "Removing a saved tracker made a third slot available. Adding one candidate in the tracker editor "
              "left exactly the two outstanding choices to merge. Show transfer restored the minimized manager. "
              "Verified exact order, redaction, pause, "
              "file choices and zero loopback tracker requests.")
    else:
        print("Verified duplicate .torrent and magnet shell handoff, explicit public tracker merging, "
              "private torrent protection, selected files, folders and paused state with zero tracker requests.")
