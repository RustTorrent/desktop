"""Verify native subtitle selection, decoded cues, and replay on Windows."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import shutil
import tempfile
import threading

from smoke_seek_fixture import LocalServer, PIECE, Seed, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import solid_video, write_playlist


TITLE = "Atlas de mareas"
VIDEO = "Videos/Atlas.S01E02.La.boya.avi"
SECOND_VIDEO = "Videos/Atlas.S02E02.El.muelle.avi"
SPANISH = "Subs/S01E02/es.srt"
ENGLISH = "Subs/1x02/English.SDH.srt"
MISSING = "Subs/S01E02/French.srt"
OTHER = "Subs/S02E02/English.SDH.srt"
HOMONYM = "Archivo/es.srt"
VERIFIED_PREFIX = PIECE // 4


def srt(colour, *lines):
    body = "\n".join(f'<font color="{colour}">{line}</font>' for line in lines)
    return f"1\n00:00:00,000 --> 00:02:30,000\n{body}\n\n".encode("utf-8")


class WithheldSubtitle(Seed):
    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        while not self.server.fixture.gate.wait(1):
            self.request.sendall(bytes(4))  # BitTorrent keepalive while UIA checks cancellation


class SubtitleSwarm:
    """Offer only the final SRT piece. The UI worker controls when its bytes arrive."""

    def __init__(self, cleanup):
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), WithheldSubtitle))
        self.tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), Tracker))
        self.announce = f"http://127.0.0.1:{self.tracker.server_address[1]}/announce"
        self.gate = threading.Event()
        self.requested = threading.Event()
        self.connected = threading.Event()
        self.announced = threading.Event()
        self.served_pieces = set()
        self.sent_bytes = 0
        self.mutex = threading.Lock()
        for server in (self.seed, self.tracker):
            server.fixture = self
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.gate.set)

    def offer_last(self, digest, files):
        self.digest = bytes.fromhex(digest)
        self.payload = b"".join(data for _, data in files)
        self.count = (len(self.payload) + PIECE - 1) // PIECE
        self.advertised = {self.count - 1}


def prepare(work, announce, paused):
    files = [
        (VIDEO, solid_video((28, 53, 78), seconds=150, width=320, height=180, fps=1)),
        (SECOND_VIDEO, solid_video((95, 67, 35), seconds=150)),
        (SPANISH, srt("#33ff66", "Una luz en la boya.", "Regresamos al puerto.")),
        (ENGLISH, srt("#ff4466", "The buoy flashes.")),
        (OTHER, srt("#44bbff", "Day breaks over the pier.")),
        (HOMONYM, srt("#ffdd33", "ARCHIVO", "Grabación anterior", "No es la pista elegida.")),
    ]
    # One verified piece spans a wanted file and the first bytes of the omitted
    # SRT. The peer alone holds the private tail needed to complete the SRT.
    name, data = files[-1]
    padding = (-sum(len(body) for _, body in files) - VERIFIED_PREFIX) % PIECE
    files[-1] = name, data + b"\n" * padding
    french = srt("#dd55ff", "La bouée brille.").ljust(VERIFIED_PREFIX + 195, b"\n")
    files.append((MISSING, french))
    digest = write_playlist(work, files, TITLE, piece=PIECE, announce=announce)
    profile = work / "profile"
    folder = profile / "downloads" / digest
    (folder / MISSING).write_bytes(french[:VERIFIED_PREFIX] + bytes(len(french) - VERIFIED_PREFIX))
    session = profile / "session"
    session.mkdir()
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    item = {"info_hash": digest, "is_paused": paused, "output_folder": str(folder), "trackers": [announce],
            "only_files": list(range(len(files) - 1))}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": item}}), encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false,"desktop_notifications":false}',
                                              encoding="utf-8")
    case = {"title": TITLE, "video": VIDEO, "secondVideo": SECOND_VIDEO, "spanish": SPANISH, "english": ENGLISH, "missing": MISSING,
            "other": OTHER, "homonym": HOMONYM, "verified": VERIFIED_PREFIX, "total": len(french)}
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    return digest, files


def check_selection(work, digest, expected, count):
    saved = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
    row, = saved.values()
    indices = row.get("only_files")
    included = set(range(count) if indices is None else indices)
    if row["info_hash"] != digest or included != set(expected):
        raise RuntimeError("The saved torrent identity or included file indices changed unexpectedly")
    return row


# The Spanish SRT exactly matches the second edition. The longer language
# suffix in the last name gives both editions the same score.
EDITIONS = {
    "title": "Dos ediciones", "video": "Videos/Pilot.avi", "secondVideo": "Videos/Pilot.es.avi",
    "spanish": "Subs/Pilot.es.srt", "french": "Subs/Pilot.fr.srt", "tie": "Subs/Pilot.es.en.sdh.srt",
}

# All five names share a resolution. Only the tags after it identify the
# episode. E02 lacks a season so it must stay unmarked on both videos.
RESOLUTION_TAGS = {
    "title": "Dos temporadas",
    "video": "Videos/Atlas.1920x1080.S01E02.avi",
    "secondVideo": "Videos/Atlas.1920x1080.S02E02.avi",
    "spanish": "Subs/Atlas.1920x1080.2x02.es.srt",
    "french": "Subs/Atlas.1920x1080.1x02.fr.srt",
    "tie": "Subs/Atlas.1920x1080.E02.srt",
}


def paused_fixture(work, files, case):
    """Use complete private files without starting a tracker or peer."""
    digest = write_playlist(work, files, case["title"])
    profile = work / "profile"
    folder = profile / "downloads" / digest
    session = profile / "session"
    session.mkdir()
    shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
    item = {"info_hash": digest, "is_paused": True, "output_folder": str(folder), "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": {"0": item}}), encoding="utf-8")
    (profile / "library-view.json").write_text('{"close_to_tray":false,"desktop_notifications":false}',
                                              encoding="utf-8")
    (work / "case.json").write_text(json.dumps(case), encoding="utf-8")
    return digest, folder


def verify_external_replay(work, args):
    case = {"title": TITLE, "video": VIDEO}
    video = solid_video((28, 53, 78), seconds=20, width=320, height=180, fps=1,
                        later_scene=(5, (110, 69, 24)))
    digest, folder = paused_fixture(work, [(VIDEO, video)], case)
    profile = work / "profile"
    (profile / "viewing.json").write_text('{"reopen":"beginning","keep_controls_visible":true}',
                                          encoding="utf-8")
    # Neither SRT belongs to the transfer. Their equal basenames must not
    # influence which native track is restored.
    # Give the decoder fresh cues after enabling a track halfway through
    # playback. A single cue starting at zero is already past the playhead.
    def captions(colour, *lines):
        body = "\n".join(f'<font color="{colour}">{line}</font>' for line in lines)
        return "".join(
            f"{i + 1}\n00:00:{start:02},000 --> 00:00:{start + 1:02},999\n{body}\n\n"
            for i, start in enumerate(range(0, 20, 2))
        ).encode("utf-8")

    first = captions("#33ff66", "Una luz en la boya.", "Regresamos al puerto.")
    second = captions("#dd55ff", "La bouée brille.")
    for name, payload in (("first", first), ("second", second)):
        (work / name).mkdir()
        (work / name / "caption.srt").write_bytes(payload)
    options = ["-ExternalReplay"]
    if args.capture:
        options.append("-Capture")
    if args.capture_cue:
        options.append("-CaptureCue")
    run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                options, helpers=("smoke_windows_file_picker.ps1",))
    row = check_selection(work, digest, [0], 1)
    if not row.get("is_paused") or row.get("trackers") or (folder / VIDEO).read_bytes() != video:
        raise RuntimeError("Replaying changed the paused local transfer")
    if ((work / "first/caption.srt").read_bytes() != first or (work / "second/caption.srt").exists()
            or (work / "second/moved.srt").read_bytes() != second):
        raise RuntimeError("The temporary subtitle files changed unexpectedly")
    if "caption.srt" in (profile / "reproductor.json").read_text(encoding="utf-8"):
        raise RuntimeError("The local subtitle filename entered playback history")
    for destination, name in ((args.capture, "notice.png"), (args.capture_cue, "cue.png")):
        if destination:
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / name, destination)
    print("Verified two external cues, replay with the selected file missing, subtitles off, "
          "and manual activation of the remaining file. The transfer stayed paused.")


def verify_local_pair(work, args):
    case = args.local_pair
    files = [
        (case["video"], solid_video((28, 53, 78), seconds=90, width=320, height=180, fps=1)),
        (case["spanish"], srt("#33ff66", "Una luz en la boya.", "Regresamos al puerto.")),
        (case["secondVideo"], solid_video((95, 67, 35), seconds=90)),
        (case["french"], srt("#dd55ff", "La bouée brille.")),
        (case["tie"], srt("#ffdd33", "A different cut.")),
    ]
    digest, folder = paused_fixture(work, files, case)
    options = ["-Editions"]
    if args.capture:
        options.append("-Capture")
    if args.capture_cue:
        options.append("-CaptureCue")
    try:
        run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                    options, timeout=180)
    finally:
        captures = [(args.capture_cue, "cue.png")]
        if args.capture:
            captures.extend([(args.capture, "picker.png"),
                             (args.capture.with_name(args.capture.stem + "-owner.png"), "owner.png"),
                             (args.capture.with_name(args.capture.stem + "-failed.png"), "failure.png")])
        for destination, name in captures:
            if destination and (work / name).is_file():
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / name, destination)
    saved = check_selection(work, digest, range(len(files)), len(files))
    if not saved.get("is_paused") or saved.get("trackers"):
        raise RuntimeError("Playing the local videos changed the paused state or tracker list")
    if any((folder / name).read_bytes() != data for name, data in files):
        raise RuntimeError("Playing a video changed the local fixture")
    print(f'Verified {case["title"]} with one recommendation per video, a manually selected two-line cue, '
          "and an ambiguous track left unmarked on both videos. The private torrent stayed paused.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the torrent subtitle picker or external replay notice")
    parser.add_argument("--capture-cue", type=Path, help="save the actual video displaying the chosen Spanish cue")
    parser.add_argument("--capture-wait", type=Path, help="save the picker while the subtitle is partially verified")
    parser.add_argument("--paused-only", action="store_true", help="verify and cancel the wait on a manually paused torrent")
    local = parser.add_mutually_exclusive_group()
    local.add_argument("--external-replay", action="store_true",
                       help="open two local SRTs, move the active one and replay without any peer or tracker")
    local.add_argument("--editions", dest="local_pair", action="store_const", const=EDITIONS,
                       help="use two local editions without a tracker or peer and save a second -owner.png with --capture")
    local.add_argument("--resolution-tags", dest="local_pair", action="store_const", const=RESOLUTION_TAGS,
                       help="verify episode tags after 1920x1080 across two local seasons without a tracker or peer")
    args = parser.parse_args()
    if (args.local_pair or args.external_replay) and (args.paused_only or args.capture_wait):
        parser.error("The local cases use complete files and cannot test a partial download")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-subtitles-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        if args.external_replay:
            return verify_external_replay(work, args)
        if args.local_pair:
            return verify_local_pair(work, args)
        swarm = SubtitleSwarm(cleanup)
        digest, files = prepare(work, swarm.announce, args.paused_only)
        swarm.offer_last(digest, files)
        count = len(files)

        def step_swarm():
            if (work / "selected-omitted").exists() and not (work / "checked-omitted").exists():
                check_selection(work, digest, range(count - 1), count)
                if swarm.requested.is_set():
                    raise RuntimeError("The client requested the omitted piece before explicit inclusion")
                (work / "checked-omitted").touch()
            if not args.paused_only and (work / "waiting-for-piece").is_file() and swarm.requested.is_set():
                swarm.gate.set()

        options = ["-PausedOnly"] if args.paused_only else []
        if args.capture:
            options.append("-Capture")
        if args.capture_cue:
            options.append("-CaptureCue")
        if args.capture_wait:
            options.append("-CaptureWait")
        try:
            run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                        options, tick=step_swarm, timeout=220)
        except RuntimeError:
            if args.capture_cue and (work / "failure.png").is_file():
                failed = args.capture_cue.with_name(args.capture_cue.stem + "-failed.png")
                shutil.copyfile(work / "failure.png", failed)
            raise
        if not (work / "checked-omitted").is_file():
            raise RuntimeError("The check before explicitly including the missing subtitle was skipped")
        saved = check_selection(work, digest, range(count), count)
        folder = work / "profile/downloads" / digest
        for name, data in files:
            if args.paused_only and name == MISSING:
                data = data[:VERIFIED_PREFIX] + bytes(len(data) - VERIFIED_PREFIX)
            if (folder / name).read_bytes() != data:
                raise RuntimeError(f"Unexpected downloaded bytes for {name}")
        if args.paused_only:
            if not saved.get("is_paused") or swarm.requested.is_set() or swarm.sent_bytes:
                raise RuntimeError("Selecting a partial subtitle resumed the manually paused transfer")
        elif swarm.served_pieces != swarm.advertised or swarm.sent_bytes < len(files[-1][1]) - VERIFIED_PREFIX:
            raise RuntimeError("The final subtitle piece did not arrive from the local BitTorrent peer")
        for destination, filename in ((args.capture, "picker.png"), (args.capture_cue, "cue.png"),
                                      (args.capture_wait, "wait.png")):
            if destination:
                shutil.copyfile(work / filename, destination)
    if args.paused_only:
        print(f"Verified {VERIFIED_PREFIX} on-disk subtitle bytes while paused. Cancellation kept the active track "
              "and the torrent remained manually paused without requesting its last piece.")
        return
    print("Verified the recommendations for episode 2 in two seasons, the selected Spanish cue and its removal "
          f"when disabled. The French SRT stayed unattached at {VERIFIED_PREFIX} verified bytes until the local peer "
          "delivered the final piece after the user included it, cancelled the wait and selected it again.")


if __name__ == "__main__":
    main()
