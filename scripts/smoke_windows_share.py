"""Export paused torrents through the Windows client and reimport them in fresh profiles."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import tempfile

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


PUBLIC = "Atlas de corrientes.pdf"
PRIVATE = "Cuaderno de bajamar.pdf"
TRACKERS = ("http://127.0.0.1:48142/field/announce?key=fixture-public",
            "udp://127.0.0.1:48143/announce")
PRIVATE_TRACKER = "http://127.0.0.1:48144/tide/announce?key=fixture-private"
ORIGINAL_TRACKER = b"http://127.0.0.1:48145/retired?key=fixture-old"


def profile(path):
    (path / "session").mkdir(parents=True)
    settings = {"language": "es", "native-updates": {"check": False, "install": False},
                "library-view": {"theme": "light", "desktop_notifications": False,
                                 "close_to_tray": False, "add_paused": True}}
    for key, value in settings.items():
        (path / (key + ".json")).write_text(json.dumps(value), encoding="utf-8")


def prepare(work):
    original = work / "source"
    profile(original)
    profile(work / "clean")
    profile(work / "with-trackers")
    (work / "exports").mkdir()
    rows = {}
    samples = {}
    for index, (title, trackers, private) in enumerate(((PUBLIC, TRACKERS, 0), (PRIVATE, (PRIVATE_TRACKER,), 1))):
        payload = title.encode("utf-8")
        # Keep the original order of keys: sorting/re-encoding this dictionary would change the torrent.
        fields = [(b"name", payload), (b"piece length", 16384), (b"pieces", hashlib.sha1(payload).digest()),
                  (b"length", len(payload)), (b"private", private), (b"source", b"Coastal survey")]
        info = b"d" + b"".join(bencode(k) + bencode(v) for k, v in fields) + b"e"
        digest = hashlib.sha1(info).hexdigest()
        samples[title] = (digest, info)
        extras = {b"announce": ORIGINAL_TRACKER, b"comment": b"private-field-notes",
                  b"url-list": [b"http://127.0.0.1:48146/fixture-web/key"],
                  b"nodes": [[b"127.0.0.1", 48147]]}
        raw = b"d" + b"".join(bencode(k) + (info if k == b"info" else bencode(extras[k]))
                              for k in sorted([*extras, b"info"])) + b"e"
        (original / "session" / (digest + ".torrent")).write_bytes(raw)
        folder = original / "downloads" / digest
        folder.mkdir(parents=True)
        rows[str(index)] = {"info_hash": digest, "output_folder": str(folder), "is_paused": True,
                            "trackers": list(trackers), "use_saved_trackers": True}
    (original / "session/session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    case = {name: {"title": title, "hash": samples[title][0]}
            for name, title in (("public", PUBLIC), ("private", PRIVATE))}
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    return samples


def check_export(folder, filename, info, trackers):
    raw = (folder / filename).read_bytes()
    # Construct the expected fields around the original bytes, independent of the export writer.
    fields = {b"info": info}
    if trackers:
        fields[b"announce"] = bencode(trackers[0].encode())
        if len(trackers) > 1:
            fields[b"announce-list"] = bencode([[s.encode()] for s in trackers])
    expected = b"d" + b"".join(bencode(key) + fields[key] for key in sorted(fields)) + b"e"
    if raw != expected:
        raise RuntimeError(f"{filename} did not contain exactly the selected trackers and original info bytes")


def check_session(path, expected):
    rows = json.loads((path / "session/session.json").read_text(encoding="utf-8"))["torrents"]
    actual = {r["info_hash"]: (r["is_paused"], tuple(r["trackers"])) for r in rows.values()}
    if actual != {digest: (True, trackers) for digest, trackers in expected.items()}:
        raise RuntimeError(f"Unexpected restored torrent hash, pause state or tracker order in {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the sharing dialog with private addresses hidden")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-sharing-") as directory:
        work = Path(directory)
        samples = prepare(work)
        public, public_info = samples[PUBLIC]
        private, private_info = samples[PRIVATE]
        exports = work / "exports"
        last_phase = None
        def tick():
            nonlocal last_phase
            if (work / "phase").is_file():
                phase = (work / "phase").read_text(encoding="utf-8-sig")
                if phase and phase != last_phase:
                    print(phase, flush=True)
                    last_phase = phase
            if (work / "exported").is_file() and not (work / "validated").exists():
                if {p.name for p in exports.iterdir()} != {"public.torrent", "tracked.torrent", "private.torrent"}:
                    raise RuntimeError("Cancelling the picker created an extra file")
                check_export(exports, "public.torrent", public_info, ())
                check_export(exports, "tracked.torrent", public_info, TRACKERS)
                check_export(exports, "private.torrent", private_info, (PRIVATE_TRACKER,))
                (work / "validated").touch()
        run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                    ["-Capture"] if args.capture else [], tick=tick, timeout=180,
                    helpers=("smoke_windows_transfer_rows.ps1", "smoke_windows_file_picker.ps1"))
        check_session(work / "source", {public: TRACKERS, private: (PRIVATE_TRACKER,)})
        check_session(work / "clean", {public: (), private: (PRIVATE_TRACKER,)})
        check_session(work / "with-trackers", {public: TRACKERS})
        if args.capture:
            shutil.copyfile(work / "sharing.png", args.capture)
    print("Verified sharing from the library and keyboard, the detached window, native Save As, cancellation, "
          "protected folders, tracker consent and exact info bytes. Fresh libraries restored the original hashes "
          "and selected trackers.")


if __name__ == "__main__":
    main()
