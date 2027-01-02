"""Exercise a packaged native Windows player with a real, partial BitTorrent download.

python scripts/smoke_windows_seek.py path/to/rusttorrent.exe [--capture waiting.png]
Use --bursts to send pieces below and above the player's verified buffer threshold.
Use --repeat-stall to test another stall shortly after a long interruption.
Add --previous-reserve only when comparing the earlier installer's 2.5 s target.
Use --trickle to keep sending small pieces while the reserve's deadline runs.
Use --buffer-speed to change playback speed while waiting for the same torrent pieces.
Use --buffer-sources to inspect the next missing piece while a verified prefix is held.
Use --remove-playing keep or --remove-playing delete to remove an active transfer after viewing it.
Use --baseline for v0.11 to supply the old read-ahead and omit the wait indicator check.
Use --keyboard-seek to exercise the time entry dialog on a local Windows desktop.
Use --return-seek [--paused] to return from two unavailable seeks with the local peer withholding every byte.
Add --library-scene to open both unavailable scenes from the library while the player is detached.
With --paused this also checks the compact statistics panel and the return action.
In both paused returns, read the second and frame marks in source coordinates so resizing
the window preserves the result. The white tick below the centre checks the orientation
of bottom-up AVI pictures. Use --from-stall --paused to test a scene supplied later.
Use --relative-seek to enter a signed time and return to the confirmed frame on a partial video.
Use --storage-hold [detached] to inspect a space-paused transfer without losing a pending seek.
Use --storage-hold compact [--theme light] to reach recovery under a pinned video and return to it.
Use --storage-hold shared to check the same path while another private download needs the free space.
Use --interrupted-seek close or crash to reopen the last viewed frame after leaving an unavailable seek.
Use --startup import or --startup library to time the first picture with only a short intro on disk.
Use --resume to reopen a partial video at a stored timestamp and check its first visible scene.
Add --paused to pause before the bookmarked scene arrives and verify the restored still frame.
"""

import argparse
import json
import math
from pathlib import Path
import shutil
import struct
import tempfile
import threading
import time

from smoke_windows_desktop import run_desktop
from smoke_seek_fixture import Fixture, PIECE, SECONDS, Seed, TARGET


def verified_on_disk(fixture, pieces):
    verified = set()
    with fixture.file.open("rb") as media:
        for index in pieces:
            offset = index * PIECE
            media.seek(offset - fixture.media_offset)
            if media.read(PIECE) == fixture.payload[offset:offset + PIECE]:
                verified.add(index)
    return verified


class SavedSceneSeed(Seed):
    """Keep the peer choked until the player has opened the unavailable saved position."""

    def message(self, kind, body):
        if kind == 1:
            start = time.monotonic()
            while not self.server.fixture.allow_requests.wait(2):
                if time.monotonic() - start >= 120:
                    raise TimeoutError("The saved scene was never selected")
                self.request.sendall(bytes(4))  # Wire keepalive while the peer stays choked.
            print(f"Unchoking the local peer after {time.monotonic() - start:.1f} s", flush=True)
        super().message(kind, body)


class WithholdingSeed(Seed):
    """Accept requests but never send a payload, even when the test closes the fixture."""

    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        while not self.server.fixture.gate.wait(2):
            self.request.sendall(bytes(4))
        raise ConnectionAbortedError("Test finished")


def restore_transfer(fixture, space_hold=False):
    session = fixture.profile / "session"
    session.mkdir(exist_ok=True)
    digest = fixture.digest.hex()
    tracker = f"http://127.0.0.1:{fixture.tracker.server_address[1]}/announce"
    row = {"info_hash": digest, "output_folder": str(fixture.folder),
           "is_paused": space_hold, "trackers": [tracker]}
    if space_hold:
        row["paused_for_space"] = True
    shutil.copyfile(fixture.torrent, session / f"{digest}.torrent")
    (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
    return session


def verify_resume(app, work, fixture, paused, probe_read, ready_range, capture):
    restore_transfer(fixture)
    key = f"{fixture.digest.hex()}/0"
    history = fixture.profile / "reproductor.json"
    history.write_text(json.dumps({"speed": 1, "volume": 85, "muted": True,
                                   "files": [[key, TARGET * 1000]]}), encoding="utf-8")
    (fixture.profile / "viewing.json").write_text('{"reopen":"continue"}', encoding="utf-8")
    fixture.allow_requests = threading.Event()
    if ready_range:
        # Reopening yesterday's verified scene requires no new network activity.
        with fixture.file.open("r+b") as media:
            for piece in sorted(fixture.missing & fixture.advertised):
                offset = piece * PIECE
                media.seek(offset)
                media.write(fixture.payload[offset:offset + PIECE])

    def deliver():
        if not ready_range and not fixture.gate.is_set() and (work / "waiting").exists():
            fixture.allow_requests.set()
            if not fixture.requested.is_set():
                return
            if fixture.sent_bytes or verified_on_disk(fixture, {fixture.target_piece}):
                raise RuntimeError("The saved scene was available before the player resumed")
            if probe_read:
                read = (work / "read-before-delivery.txt").read_text(encoding="utf-8")
                if read.isdecimal():
                    piece = int(read) // PIECE
                    unavailable = piece in fixture.missing and piece not in fixture.advertised
                    print(f"Before peer delivery, the player reported a read at {read} B, piece {piece}. "
                          f"Target piece {fixture.target_piece}; permanently unavailable: {unavailable}.", flush=True)
                else:
                    print("No pending byte offset in the player's statistics before delivery.", flush=True)
            fixture.release()

    try:
        options = ["-Resume", "-Paused"] if paused else ["-Resume"]
        if probe_read:
            options.append("-ProbeRead")
        if ready_range:
            options.append("-ReadyRange")
        if capture:
            options.append("-CaptureFrames")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=deliver,
                    helpers=("smoke_windows_transport.ps1",))
    except (RuntimeError, TimeoutError) as error:
        verified = verified_on_disk(fixture, fixture.advertised & fixture.missing)
        if capture:
            for name in ("failure", "paused-before", "paused-after"):
                if (work / f"{name}.png").exists():
                    shutil.copyfile(work / f"{name}.png", capture.with_suffix(f".{name}.png"))
        raise RuntimeError(f"{error}\nLocal peer delivered {fixture.sent_bytes} bytes. "
                           f"Target piece {fixture.target_piece} verified: {fixture.target_piece in verified}; "
                           f"{len(verified)} offered pieces verified.") from error
    finally:
        fixture.allow_requests.set()
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    saved = dict(json.loads(history.read_text(encoding="utf-8"))["files"])[key]
    final_clock = report["finalPosition"]
    if saved < TARGET * 1000 or abs(saved - final_clock * 1000) > 1500:
        raise RuntimeError(f"The saved timestamp {saved} ms disagrees with the final player clock {final_clock} s")
    if ready_range:
        if fixture.sent_bytes or fixture.target_piece not in verified_on_disk(fixture, {fixture.target_piece}):
            raise RuntimeError("The reopened scene should already be on disk with zero bytes sent by the peer")
    elif fixture.target_piece not in verified_on_disk(fixture, fixture.served_pieces):
        raise RuntimeError("The resumed scene did not come from a verified peer delivery")
    unavailable = fixture.missing - fixture.advertised
    if not unavailable or verified_on_disk(fixture, unavailable):
        raise RuntimeError("The peer should leave the intro-to-bookmark gap unavailable")
    if capture:
        shutil.copyfile(work / "resumed.png", capture)
    transport = "paused before delivery, then resumed on screen" if paused else "playing"
    origin = ("Reopened the bookmarked range directly from disk with zero bytes delivered"
              if ready_range else "Returned to the library while the bookmark was unavailable and reopened it")
    print(f"{origin} at {TARGET} s. "
          f"First observed picture was the blue scene, {transport}, clock {report['position']} s; "
          f"history saved at {saved} ms; {len(unavailable)} pieces still unavailable.")


class BurstSeed(Seed):
    """Advertise a single missing piece, then send HAVE for the rest of the burst."""

    def setup(self):
        super().setup()
        self.write_lock = threading.Lock()

    def message(self, kind, body):
        with self.write_lock:
            super().message(kind, body)
        if kind == 5:
            fixture = self.server.fixture
            with fixture.mutex:
                fixture.peers.add(self)
                # A peer may have connected while the next burst was being advertised.
                late = tuple(fixture.advertised - fixture.initial_offer)
            self.announce(late)

    def announce(self, pieces):
        for piece in pieces:
            self.message(4, struct.pack("!I", piece))

    def keepalive(self):
        with self.write_lock:
            self.request.sendall(bytes(4))

    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        # Inspecting the Windows accessibility tree on a busy runner may exceed
        # the client's 10 s peer read timeout. This is a deliberately slow peer,
        # so send protocol keepalives while withholding all payload blocks.
        while not self.server.fixture.gate.wait(1):
            self.keepalive()

    def finish(self):
        fixture = self.server.fixture
        with fixture.mutex:
            fixture.peers.discard(self)
        super().finish()


def verify_trickle_release(first, released_bytes, target, sent_bytes, verified_times, released_at):
    if not PIECE < released_bytes < target or released_bytes > min(sent_bytes, 3 * PIECE):
        raise RuntimeError(f"Unexpected deadline prefix: {released_bytes} / {target} bytes; peer sent {sent_bytes}")
    # The timeout is tested before each disk read. It can split a piece that
    # has already been verified in full, including the last piece in the prefix.
    last = first + (released_bytes - 1) // PIECE
    if released_at is None or any(index not in verified_times or verified_times[index] > released_at
                                  for index in range(first, last + 1)):
        raise RuntimeError(f"The reported prefix did not match pieces verified before release: {verified_times}")
    since_first = released_at - verified_times[first]
    since_last = released_at - verified_times[last]
    # Allow the UI and disk observers scheduling slack. A timer restarted
    # when another piece arrives would miss one of these two windows.
    if not 7 <= since_first <= 11 or not 0 <= since_last < 7.8:
        raise RuntimeError(f"Unexpected partial release after {since_first:.2f}s from first piece, "
                           f"{since_last:.2f}s from last released piece")
    return since_first, since_last


def verify_bursts(app, work, fixture, capture, trickle=False, buffer_speed=False, buffer_sources=False,
                  repeat_stall=False, previous_reserve=False):
    first = min(fixture.missing)
    # Keep all 81 pieces of the ordinary recovery run *after* the last
    # gap. Otherwise the first recovery consumes almost half of that video
    # and the decoder can hit a third gap before the transport clock moves.
    last_gap = first + 36 if repeat_stall else first
    burst = set(range(first + 1, last_gap + 81))
    if not burst.issubset(fixture.missing):
        raise ValueError("Burst fixture requires a missing contiguous range")
    fixture.initial_offer = {first}
    fixture.advertised = fixture.initial_offer
    fixture.peers = set()
    near = None
    crossing = False
    full = False
    verified_times = {}
    released_at = None
    sent_at_release = 0
    last_keepalive = 0
    preloaded = False
    if repeat_stall:
        normal = math.ceil(len(fixture.payload) * 2.5 / SECONDS)
        repeated = normal if previous_reserve else math.ceil(len(fixture.payload) * 5 / SECONDS)
        # Give the decoder enough runway to show two seconds of motion before the next gap.
        second = last_gap
        opening = set(range(first, second))
        # A candidate must remain stopped even with enough data for the old target.
        probe_count = math.ceil(normal / PIECE) - int(previous_reserve)
        probe = set(range(second, second + probe_count))
        # Stage the rest out of order. Until the first gap is filled, the reader
        # cannot start its eight-second partial delivery clock. A separate hole
        # stops the prefix exactly at the probe even on the earlier installer.
        required = burst - opening
        preload = required - {second, second + probe_count}

    def advertise(pieces):
        with fixture.mutex:
            added = pieces - fixture.advertised
            fixture.advertised = fixture.advertised | added
            peers = tuple(fixture.peers)
        for peer in peers:
            try:
                peer.announce(sorted(added))
            except ConnectionError:
                pass  # A reconnect receives the current bitfield.

    def tick():
        nonlocal full, near, crossing, released_at, sent_at_release, last_keepalive, preloaded
        if (buffer_sources or repeat_stall) and fixture.gate.is_set() and time.monotonic() - last_keepalive >= 2:
            # Keep the same peer connected between grants.
            with fixture.mutex:
                peers = tuple(fixture.peers)
            for peer in peers:
                try:
                    peer.keepalive()
                except ConnectionError:
                    pass
            last_keepalive = time.monotonic()
        if repeat_stall:
            if not fixture.gate.is_set() and fixture.requested.is_set() and (work / "first-burst").exists():
                if fixture.sent_bytes or verified_on_disk(fixture, opening):
                    raise RuntimeError("Received payload while the first gap was supposed to be empty")
                advertise(opening)
                fixture.release()
            if fixture.advertised == opening and (work / "repeat-ready").exists():
                if verified_on_disk(fixture, opening) != opening:
                    raise RuntimeError("The second stall did not follow the full first grant")
                advertise(preload)
            if not preloaded and preload.issubset(fixture.served_pieces):
                if verified_on_disk(fixture, required) == preload:
                    preloaded = True
                    (work / "repeat-preloaded").touch()
            if preloaded and second not in fixture.advertised and (work / "repeat-probe").exists():
                advertise({second})
            if not full and (work / "full-burst").exists():
                if (fixture.advertised != (opening | preload | probe)
                        or verified_on_disk(fixture, required) != (preload | probe)):
                    raise RuntimeError("The second reserve did not hold the verified prefix")
                advertise(burst | {first})
                full = True
            return
        if (work / "first-burst").exists() and fixture.requested.is_set():
            fixture.release()
        if fixture.gate.is_set() and not (work / "first-piece-verified").exists():
            if verified_on_disk(fixture, {first}) == {first}:
                verified_times[first] = time.monotonic()
                (work / "first-piece-verified").touch()
        if trickle and first in verified_times and not full:
            # Vary the time of the last arriving byte while keeping the same
            # short prefix. An eight-second idle timeout would keep waiting.
            for index, delay in ((first + 1, 2.5), (first + 2, 5.0)):
                if time.monotonic() - verified_times[first] < delay:
                    break
                if index not in fixture.advertised:
                    advertise({index})
                if index not in verified_times and index in verified_on_disk(fixture, {index}):
                    verified_times[index] = time.monotonic()
            if released_at is None and (work / "prefix-released").exists():
                released_at = time.monotonic()
                with fixture.mutex:
                    sent_at_release = fixture.sent_bytes
            if (work / "full-burst").exists():
                advertise(burst)
                full = True
            return
        if near is None and (work / "near-burst").is_file():
            digits = (work / "near-burst").read_text(encoding="ascii").strip()
            if not digits:
                return
            near = (int(digits) - 1) // PIECE
            if not 1 < near < len(burst):
                raise RuntimeError(f"Unexpected reserve goal from playback statistics: {digits}")
            advertise(set(range(first, first + near)))
        if near is not None and not crossing and (work / "full-burst").exists():
            if buffer_speed:
                # The UI has already confirmed a complete reserve at the slower speed.
                # Everything available up to this point must be the fixed, verified offer.
                prefix = set(range(first, first + near))
                if verified_on_disk(fixture, prefix) != prefix or fixture.advertised != prefix:
                    raise RuntimeError("The speed change did not release the existing verified prefix")
            # Grant just the piece that crosses the original threshold. The
            # player cannot fill a second, larger reserve from this prefix.
            advertise({first + near})
            crossing = True
        if crossing and not full and (work / "full-reserve-recorded").exists():
            advertise(burst | {first})
            full = True

    try:
        options = ["-Bursts"]
        if trickle:
            options.append("-Trickle")
        if buffer_speed:
            options.append("-BufferSpeed")
        if repeat_stall:
            options += ["-RepeatStall", "-FirstOffset", str(first * PIECE), "-SecondOffset", str(second * PIECE),
                        "-NormalTarget", str(normal), "-RepeatTarget", str(repeated), "-ProbeBytes", str(len(probe) * PIECE)]
            if capture:
                capture.parent.mkdir(parents=True, exist_ok=True)
        if buffer_sources:
            options.append("-BufferSources")
            (work / "first-offset").write_text(str(first * PIECE), encoding="ascii")
            if capture:
                capture.parent.mkdir(parents=True, exist_ok=True)
        helpers = ("smoke_windows_transport.ps1",)
        if buffer_sources:
            helpers += ("smoke_windows_buffer_sources.ps1", "smoke_windows_peer_activity.ps1", "smoke_windows_peer_follow.ps1")
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=tick,
                    timeout=210 if repeat_stall else 160 if buffer_sources else 130, helpers=helpers)
    except (RuntimeError, TimeoutError) as error:
        with fixture.mutex:
            complete = len(verified_on_disk(fixture, fixture.served_pieces))
        if capture and (work / "failure.png").exists():
            shutil.copyfile(work / "failure.png", capture.with_stem(capture.stem + "-failed"))
        if capture and (buffer_sources or repeat_stall):
            for name in ("waiting", "changed", "first-wait", "second-empty"):
                if (work / f"{name}.png").exists():
                    shutil.copyfile(work / f"{name}.png", capture.with_stem(f"{capture.stem}-{name}"))
        raise RuntimeError(f"{error}\nVerified pieces from this peer: {complete}; sent payload bytes: {fixture.sent_bytes}; "
                           f"first burst permitted: {fixture.gate.is_set()}, second burst permitted: {full}") from error
    if buffer_sources:
        report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
        if (fixture.served_pieces != {first} or verified_on_disk(fixture, {first, first + 1}) != {first}
                or report["nextOffset"] != (first + 1) * PIECE or report["piece"] != first + 2):
            raise RuntimeError(f"The inspected gap does not match the single verified peer piece: {report}")
        if capture:
            for name in ("waiting", "changed", "detail", "inspector", "inspector-idle", "followed-source"):
                dest = capture if name == "changed" else capture.with_stem(f"{capture.stem}-{name}")
                shutil.copyfile(work / f"{name}.png", dest)
        print(f"Verified {PIECE} bytes from one peer. Source actions and the timeline stayed in place "
              f"through {report['samples']} UI samples, at most {report['longestGap']} ms apart. "
              f"Inspected piece {report['piece']} at byte {report['nextOffset']} with the buffer at {report['percent']}%. "
              f"Painted extents (x × 3, y × 3): {report['edges']}. "
              "Returned twice from the waiting piece and restored the library's independent activity filter.")
        return
    if not full or not fixture.served_pieces.issubset(fixture.advertised):
        raise RuntimeError("The burst test skipped a phase or received data the peer did not advertise")
    complete = verified_on_disk(fixture, fixture.served_pieces)
    if first not in complete or not complete.intersection(burst) or not fixture.missing - fixture.advertised:
        raise RuntimeError("The player did not recover from the torrent's partial contiguous data")
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    end = first
    while end in complete:
        end += 1
    if capture:
        shutil.copyfile(work / "waiting.png", capture)
        if repeat_stall:
            shutil.copyfile(work / "first-wait.png", capture.with_stem(capture.stem + "-first"))
            shutil.copyfile(work / "second-empty.png", capture.with_stem(capture.stem + "-empty"))
        if buffer_speed:
            shutil.copyfile(work / "double-speed.png", capture.with_stem(capture.stem + "-2x"))
    if repeat_stall:
        if (report["firstWaitMs"] <= 31000 or not 0 < report["repeatMs"] < 30000
                or report["stillMs"] < 2000 or report["samples"] < 6
                or report["targetBytes"] != normal or report["secondTarget"] != repeated
                or (end - second) * PIECE < repeated):
            raise RuntimeError(f"Unexpected repeat recovery at verified byte {end * PIECE}: {report}")
        print(f"First gap at {first * PIECE} B held empty for {report['firstWaitMs']} ms. "
              f"Second gap at {second * PIECE} B reached {report['repeatMs']} ms after the first grant. "
              f"Stationary marker and clock for {report['stillMs']} ms across {report['samples']} samples. "
              f"Full reserves: {normal} B then {repeated} B. Held {len(probe) * PIECE} B before the final grant. "
              f"Moving picture and clock: {report['stalled']} to {report['recovered']} s, "
              f"{report['stalledAgain']} to {report['playing']} s.")
        return
    if buffer_speed:
        if near * PIECE != report["heldBytes"] or not report["slowBytes"] <= report["heldBytes"] < report["fastBytes"]:
            raise RuntimeError(f"The fixed peer offer does not match the native statistics: {report}")
        print(f"During one stall the live reserve changed from {report['normalBytes']} B at 1× "
              f"to {report['fastBytes']} B at 2× and {report['slowBytes']} B at 0.5×. "
              f"At the blocked offset {report['offset']}, lowering the speed released {report['deliveredBytes']} "
              f"of the {report['heldBytes']} verified bytes before another piece was offered. "
              f"With only that prefix the clock went from {report['stalled']} to {report['beforeMore']} s "
              f"and picture motion was {'observed' if report['movedBeforeMore'] else 'not observed'}. "
              f"After the rest was offered the moving video reached {report['playing']} s.")
        return
    if trickle:
        since_first, since_last = verify_trickle_release(
            first, report["releasedBytes"], report["targetBytes"], sent_at_release, verified_times, released_at)
        print(f"Windows playback statistics confirmed a deadline release of {report['releasedBytes']} / "
              f"{report['targetBytes']} bytes, observed {since_first:.2f}s from first verified piece "
              f"and {since_last:.2f}s from the last piece in that prefix. Reserve wait in the player: {report['elapsed']}. "
              f"The recovered clock advanced to {report['playing']}s.")
        return
    if report["nearBytes"] != near * PIECE or (end - first) * PIECE < report["targetBytes"]:
        raise RuntimeError("Verified contiguous bytes on disk did not match the reserve needed for recovery")
    paused, resumed = report["resumeTimes"]
    if not 0 < paused < resumed <= report["stalled"]:
        raise RuntimeError("The player did not resume inside the verified opening before stalling")
    print(f"After a voluntary pause the video resumed from {paused} to {resumed} s without a waiting notice.")
    print(f"Native player held the same frame at {report['stalled']} s through verified bursts of {PIECE} and "
          f"{report['nearBytes']} cumulative bytes (target {report['targetBytes']}), then advanced to "
          f"{report['playing']} s. Video bounds stayed within 3 px at {report['width']} x "
          f"{report['height']}. Read the statistics through the Image menu. "
          f"{len(complete)} pieces from the peer verified on disk.")


class PacedSeed(Seed):
    def setup(self):
        super().setup()
        with self.server.fixture.mutex:
            self.server.fixture.live_peers += 1

    def finish(self):
        with self.server.fixture.mutex:
            self.server.fixture.live_peers -= 1
        super().finish()

    def block_requested(self, index, offset, size):
        super().block_requested(index, offset, size)
        time.sleep(.045)


def verify_removal(app, work, fixture, mode):
    fixture.live_peers = 0
    fixture.advertised = set(range(fixture.count))
    sentinel = fixture.file.with_name("nota-ajena.txt")
    sentinel.write_bytes(b"Not part of this torrent.")
    quiet_since = None

    def tick():
        nonlocal quiet_since
        if (work / "playing").exists():
            fixture.release()
        with fixture.mutex:
            active = fixture.live_peers
            sent = fixture.sent_bytes
            delivered = set(fixture.served_pieces)
        if active and sent >= 4 * PIECE and not (work / "receiving").exists():
            if verified_on_disk(fixture, delivered):
                (work / "receiving").touch()
        if (work / "confirming").exists() and not (work / "in-flight").exists():
            if not active or not 4 * PIECE <= sent < len(fixture.missing) * PIECE:
                raise RuntimeError("The scheduled removal was not an active partial download")
            (work / "in-flight").touch()
        if (work / "removed").exists():
            if active:
                quiet_since = None
            elif quiet_since is None:
                quiet_since = time.monotonic()
            elif time.monotonic() - quiet_since > .9:
                (work / "disconnected").touch(exist_ok=True)

    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), ["-RemovePlaying", mode], tick=tick,
                helpers=("smoke_windows_transport.ps1",))
    if sentinel.read_bytes() != b"Not part of this torrent.":
        raise RuntimeError("An unrelated file in the same folder changed")
    session = json.loads((fixture.profile / "session/session.json").read_text(encoding="utf-8"))
    if session["torrents"]:
        raise RuntimeError("The removed torrent is still in the persisted library")
    if mode == "delete":
        if fixture.file.exists():
            raise RuntimeError("The selected video was not deleted from disk")
    else:
        with fixture.file.open("rb") as media:
            prefix = PIECE * min(fixture.missing)
            if media.read(prefix) != fixture.payload[:prefix]:
                raise RuntimeError("The retained video lost its verified prefix")
        if not verified_on_disk(fixture, fixture.served_pieces):
            raise RuntimeError("The retained video did not contain newly downloaded pieces")
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    print(f"Removed the active torrent after playing its native video at {report['playing']} s. "
          f"Manager ready and dialog closed in {report['readyMs']} ms after confirming {mode}; "
          f"empty library observed at {report['removeMs']} ms. "
          "Local peer disconnected, torrent left the saved library, unrelated file unchanged.")


def verify(app, work, fixture, baseline, from_stall, paused, capture, keyboard_seek, saved_scene):
    def release_when_requested():
        if not fixture.gate.is_set() and (work / "waiting").exists():
            if saved_scene:
                fixture.allow_requests.set()
            if not fixture.announced.is_set() or not fixture.requested.is_set():
                return
            if fixture.sent_bytes:
                raise RuntimeError("The local peer did not hold the download at a genuine block request")
            with fixture.file.open("rb") as media:
                media.seek(fixture.target_piece * PIECE)
                if media.read(PIECE) != bytes(PIECE):
                    raise RuntimeError("The seek target was already available on disk")
            fixture.release()

    options = []
    if baseline:
        options.append("-Baseline")
    if from_stall:
        options.append("-FromStall")
    if paused:
        options.append("-Paused")
    if keyboard_seek:
        options.append("-KeyboardSeek")
    if saved_scene:
        # Restore the original transfer: importing the hash anew should discard old scenes.
        # A previously unchoked peer could time out its oldest request during the UI checks.
        fixture.allow_requests = threading.Event()
        session = restore_transfer(fixture)
        digest = fixture.digest.hex()
        marks = {"0": [{"at_ms": 48_000, "name": "Cambio de marea"}]}
        scenes_file = session / f"{digest}.scenes.json"
        scenes_file.write_text(json.dumps(marks), encoding="utf-8")
        options.append("-SavedScene")
    try:
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, tick=release_when_requested,
                    helpers=("smoke_windows_transport.ps1",))
    except RuntimeError as error:
        offered = fixture.missing & fixture.advertised
        verified = verified_on_disk(fixture, offered)
        raise RuntimeError(f"{error}\nLoopback peer delivered {fixture.sent_bytes} bytes; "
                           f"target piece {fixture.target_piece} sent: {fixture.target_piece in fixture.served_pieces}; "
                           f"verified on disk: {fixture.target_piece in verified} ({len(verified)}/{len(offered)} offered pieces).") from error
    finally:
        if saved_scene:
            fixture.allow_requests.set()
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    if not TARGET - 1 <= report["position"] <= TARGET + 5:
        raise RuntimeError("The player's clock did not match the blue scene")
    offered = fixture.missing & fixture.advertised
    if fixture.target_piece not in fixture.served_pieces or not fixture.served_pieces.issubset(offered):
        raise RuntimeError("Peer did not supply the expected subset of missing pieces")
    unavailable = fixture.missing - fixture.advertised
    if not unavailable:
        raise RuntimeError("The fixture made the entire movie available")
    verified_pieces = verified_on_disk(fixture, fixture.served_pieces)
    if fixture.target_piece not in verified_pieces:
        raise RuntimeError("The recovered target piece does not match the original frame data")
    empty_piece = bytes(PIECE)
    with fixture.file.open("rb") as media:
        for index in sorted(unavailable):
            media.seek(index * PIECE)
            if media.read(PIECE) != empty_piece:
                raise RuntimeError(f"Unadvertised piece {index} outside the scene changed")
    saved = json.loads((fixture.profile / "session/session.json").read_text(encoding="utf-8"))
    if [row["info_hash"] for row in saved["torrents"].values()] != [fixture.digest.hex()]:
        raise RuntimeError("Playback did not preserve the original torrent")
    if saved_scene and json.loads(scenes_file.read_text(encoding="utf-8")) != marks:
        raise RuntimeError("Recovering a missing scene changed the saved position")
    if capture:
        shutil.copyfile(work / "waiting.png", capture)
    outcome = "playing frame"
    if paused:
        outcome = "paused frame, then resumed with " + ("Space" if keyboard_seek else "the play control")
    scene = f"red scene and advancing clock at {report['nextScene']} s; " if not baseline else ""
    print(f"Native {outcome} at {report['position']} s, "
          f"{report['waitToFrameMs']} ms after enabling the local peer; "
          f"{scene}"
          f"{len(offered)} missing pieces advertised, "
          f"{fixture.sent_bytes} bytes sent across {len(fixture.served_pieces)} pieces, "
          f"{len(verified_pieces)} of them complete on disk; "
          f"{len(unavailable)} missing pieces remained unavailable.")


def prepare_partial_seeks(work, fixture, space_hold=False):
    # Only the opening, the blue scene around 48 s and the file's end are on disk.
    ready = fixture.missing & fixture.advertised
    with fixture.file.open("r+b") as video:
        for index in sorted(ready):
            offset = index * PIECE
            video.seek(offset - fixture.media_offset)
            video.write(fixture.payload[offset:offset + PIECE])
    fixture.advertised = set(range(fixture.count))
    session = restore_transfer(fixture, space_hold)
    count = fixture.count - len(fixture.missing - ready)
    total = fixture.count + fixture.extra_prefix_pieces
    (work / "verified-pieces.txt").write_text(f"{count} de {total} piezas verificadas", encoding="ascii")
    return ready, session


def shared_prefix(work):
    from smoke_windows_shared_space import available_bytes

    free = available_bytes(work)
    if not 128 * 1024**2 <= free < 2 * 1024**4:
        raise RuntimeError("Use a temporary volume with 128 MiB to 2 TiB free for --storage-hold shared")
    # Keep this 64 KiB piece map below 20 MiB even on very large volumes.
    return min(free // (2 * PIECE), 1_000_000)


def add_stalled_sibling(work, session, fixture):
    import hashlib
    from smoke_windows_shared_space import available_bytes, identity
    from smoke_linux_playback import bencode

    # Only the metadata describes a large transfer. It has neither a peer
    # nor a tracker, so it cannot write download data or consume this space.
    free = available_bytes(work)
    pending = fixture.extra_prefix_pieces * PIECE
    if free <= pending + len(fixture.payload):
        raise RuntimeError("The temporary volume no longer fits the film by itself")
    length = free - pending // 2
    piece = 8 * 1024**2
    info = {b"name": b"Volumen privado.bin", b"length": length, b"private": 1, b"piece length": piece,
            b"pieces": bytes(20 * ((length + piece - 1) // piece))}
    other = hashlib.sha1(bencode(info)).hexdigest()
    (session / f"{other}.torrent").write_bytes(bencode({b"info": info}))
    folder = fixture.profile / "downloads" / other
    folder.mkdir()
    file = session / "session.json"
    saved = json.loads(file.read_text(encoding="utf-8"))
    saved["torrents"]["1"] = {"info_hash": other, "output_folder": str(folder), "is_paused": False, "trackers": []}
    file.write_text(json.dumps(saved), encoding="utf-8")
    film = fixture.digest.hex()
    policy = {"limit": 2, "order": [other, film], "active": [other], "space_guards": {film: identity(fixture.folder)}}
    (session / "download-queue.json").write_text(json.dumps(policy), encoding="utf-8")
    return policy


def verify_storage_hold(app, work, fixture, start_mode, capture):
    ready, session = prepare_partial_seeks(work, fixture, space_hold=True)
    shared = start_mode == "shared"
    expected_queue = add_stalled_sibling(work, session, fixture) if shared else None
    (work / "destination.txt").write_text(str(fixture.folder), encoding="utf-8")
    options = ["-StorageHold", start_mode]
    if capture:
        options.append("-CaptureFrames")
    try:
        # This scenario opens the player and library, edits and discards the
        # selection twice, then seeks back. Individual UI waits stay bounded.
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, timeout=240,
                    helpers=("smoke_windows_transport.ps1", "smoke_windows_seek_return.ps1",
                             "smoke_windows_player_storage.ps1"))
    except TimeoutError as error:
        first = work / "error.txt"
        checkpoints = ("waiting", "inspector", "editor", "film-only", "files", "repinned", "menu")
        reached = [step for step in checkpoints if (work / f"{step}.png").is_file()]
        detail = first.read_text(encoding="utf-8-sig").splitlines()[:3] if first.is_file() else []
        raise TimeoutError(f"{start_mode} storage check timed out. Captured {reached}. {detail}") from error
    finally:
        if capture and (work / "waiting.png").is_file():
            shutil.copyfile(work / "waiting.png", capture)
        for screen in ("inspector", "editor", "film-only", "menu", "files", "repinned", "failure"):
            if capture and (work / f"{screen}.png").is_file():
                shutil.copyfile(work / f"{screen}.png", capture.with_stem(f"{capture.stem}-{screen}"))
    row = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]["0"]
    if row["info_hash"] != fixture.digest.hex() or not row["is_paused"] or not row.get("paused_for_space"):
        raise RuntimeError("Showing the transfer cleared its storage hold")
    if shared:
        queue = json.loads((session / "download-queue.json").read_text(encoding="utf-8"))
        if any(queue.get(key) != value for key, value in expected_queue.items()):
            raise RuntimeError("Inspecting a stalled film changed the shared-space queue or its guard")
    if fixture.requested.is_set() or fixture.sent_bytes or verified_on_disk(fixture, fixture.missing) != ready:
        raise RuntimeError("Inspecting the transfer resumed a piece request or changed the verified file data")
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    layout = report["layout"]
    path = fixture.file.relative_to(fixture.folder).as_posix()
    if start_mode in ("compact", "shared"):
        if not report.get("repinned") or report["pending"] != 32:
            raise RuntimeError("The compact inspection did not restore the pinned pending seek")
        route = (f"The 680x470 library showed the selected title ({layout['transferInkRows']} px of text), "
                 "exposed recovery and restored the pinned player.")
        if shared:
            route += " Shared capacity blocked Download now. The film alone fit and cancellation kept the queue guard."
    else:
        route = "The video context menu revealed the same file without losing the paused frame."
    print(f"Opened {path} in the {start_mode} player's storage inspector and file editor. "
          f"Cancelling preserved both files and the pending seek at 0:32. "
          f"Returned to the confirmed paused scene at {report['returned']} s. "
          f"{route} "
          f"At {layout['width']}x{layout['height']} px the aligned actions were {layout['actionHeight']} px "
          f"high, {layout['timelineGap']} px above the timeline. The space hold persisted; zero pieces requested.")


def verify_interrupted_seek(app, work, fixture, exit_mode, capture):
    ready, _ = prepare_partial_seeks(work, fixture)
    worker = Path(__file__).with_suffix(".ps1")
    helpers = ("smoke_windows_transport.ps1", "smoke_windows_seek_return.ps1")
    options = ["-InterruptedSeek", exit_mode]
    if capture:
        options.append("-CaptureFrames")
    run_desktop(app, work, worker, options, helpers=helpers)
    if capture:
        shutil.copyfile(work / "waiting.png", capture)
    result = work / "result.json"
    before = json.loads(result.read_text(encoding="utf-8-sig"))
    key = f"{fixture.digest.hex()}/0"
    history = json.loads((fixture.profile / "reproductor.json").read_text(encoding="utf-8"))
    saved = dict(history["files"]).get(key)
    origin = before["sourceMs"]
    if not fixture.requested.is_set() or fixture.sent_bytes:
        raise RuntimeError("The peer must receive a request and withhold all payload before restart")
    if not TARGET * 1000 <= origin < (TARGET + 1) * 1000 or saved != origin:
        raise RuntimeError(f"After {exit_mode} at an unavailable 1:00, the profile saved {saved} ms; "
                           f"the last presented frame was at {origin} ms (marker {before['marker']} px)")
    reopen = ["-InterruptedSeek", "reopen"]
    if capture:
        reopen.append("-CaptureFrames")
    if exit_mode == "close":
        reopen.append("-DetachedContinue")
        helpers += ("smoke_windows_detached_continue.ps1",)
    run_desktop(app, work, worker, reopen, helpers=helpers)
    if capture:
        shutil.copyfile(work / "resumed.png", capture.with_stem(capture.stem + "-restored"))
    after = json.loads(result.read_text(encoding="utf-8-sig"))
    for marker in ("marker", "exactFrame"):
        if abs(after[marker] - before[marker]) > 2:
            raise RuntimeError(f"Reopened {marker} was {after[marker]} px, expected {before[marker]} px")
    if fixture.sent_bytes or fixture.gate.is_set() or verified_on_disk(fixture, fixture.missing) != ready:
        raise RuntimeError("The peer must withhold all payload and the verified ranges must stay unchanged")
    print(f"After {exit_mode} at the unavailable 1:00, reopened the same transfer at {saved} ms. "
          f"Blue scene marker before/after restart: {before['marker']}/{after['marker']} px. "
          f"Decoded frame marker in pause at {saved} ms: {before['exactFrame']}/{after['exactFrame']} px. "
          "Peer delivered zero bytes across both launches.")


def verify_partial_seeks(app, work, fixture, paused, capture, relative=False, library_scene=False):
    ready, session = prepare_partial_seeks(work, fixture)
    options = ["-RelativeSeek"] if relative else ["-ReturnSeek"]
    helpers = ["smoke_windows_transport.ps1", "smoke_windows_seek_return.ps1"]
    library_bookmarks = [{"at_ms": 32_000, "name": "Primera espera"}, {"at_ms": 60_000, "name": "Segunda espera"}]
    if library_scene:
        (session / f"{fixture.digest.hex()}.scenes.json").write_text(json.dumps({"0": library_bookmarks}), encoding="utf-8")
        options.append("-LibraryScene")
    if relative:
        helpers.extend(["smoke_windows_relative_seek.ps1", "smoke_windows_transfer_rows.ps1"])
    if paused:
        options.append("-Paused")
    if capture:
        options.append("-CaptureFrames")
    try:
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options, helpers=helpers)
    finally:
        if capture and (work / "waiting.png").is_file():
            shutil.copyfile(work / "waiting.png", capture)
        if capture and (work / "compact.png").is_file():
            shutil.copyfile(work / "compact.png", capture.with_stem(capture.stem + "-compact"))
    if fixture.gate.is_set() or fixture.sent_bytes or not fixture.requested.is_set():
        raise RuntimeError("The return must work while a real peer request is pending, before it delivers any bytes")
    if verified_on_disk(fixture, fixture.missing) != ready:
        raise RuntimeError("The verified ranges of the incomplete film changed during the return")
    if paused or relative or library_scene:
        scene_file = session / f"{fixture.digest.hex()}.scenes.json"
        saved = json.loads(scene_file.read_text(encoding="utf-8"))["0"]
        if library_scene:
            for bookmark in library_bookmarks:
                if bookmark not in saved:
                    raise RuntimeError("Selecting a saved scene altered its bookmark")
                saved.remove(bookmark)
        if (paused or relative) and (len(saved) != 1 or not 48_000 <= saved[0]["at_ms"] < 49_000):
            raise RuntimeError(f"Expected a single bookmark on the paused blue scene, got {saved}")
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    if relative:
        print(f"Entered -0:16 from 0:48, sought to {report['requested']} s and returned to the paused "
              f"frame at {report['returned']} s. The real peer delivered zero bytes. "
              f"Bookmark and seek position {report['savedMs']} ms. "
              f"Frame marker before/during/after seek: {report['sourceMarker']}/{report['heldMarker']}/{report['returnedMarker']} px.")
        return
    state = "paused" if paused else "playing"
    print(f"Returned from 0:32 then 1:00 to the {state} scene at {report['origin']} s. "
          f"The held frame showed {report['pictured']} s, slider sample {report['before']} s. "
          f"Verified the decoded picture and an advancing clock at {report['playing']} s. "
          f"The peer sent zero bytes; {len(fixture.missing - ready)} pieces stayed missing.")


def verify_startup(app, work, fixture, entry, prefix_seconds, diagnostics, capture):
    fixture.advertised = set(range(fixture.count))
    local_pieces = fixture.advertised - fixture.missing
    if verified_on_disk(fixture, fixture.advertised) != local_pieces:
        raise RuntimeError("Prepared AVI differs from the expected partial file")
    if entry == "library":
        restore_transfer(fixture)
        (work / "verified-pieces.txt").write_text(
            f"{len(local_pieces)} de {fixture.count} piezas verificadas", encoding="ascii")
    options = ["-Startup", entry]
    if prefix_seconds >= 8:
        options.append("-RequireClock")
    if diagnostics:
        options.append("-StartupDiagnostics")
    if capture:
        options.append("-CaptureFrames")
    try:
        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options,
                    helpers=("smoke_windows_transport.ps1", "smoke_windows_picture_opening.ps1"))
    finally:
        print(f"{entry}: {min(fixture.missing) * PIECE} verified prefix bytes; "
              f"{fixture.sent_bytes} bytes delivered by peer; "
              f"request observed: {fixture.requested.is_set()}.", flush=True)
        if fixture.sent_bytes or fixture.gate.is_set() or verified_on_disk(fixture, fixture.advertised) != local_pieces:
            raise RuntimeError("The original pieces must stay on disk and the peer must withhold all media data")
    if capture:
        shutil.copyfile(work / "first-picture.png", capture)
    report = json.loads((work / "result.json").read_text(encoding="utf-8-sig"))
    print(f"First red frame visible {report['firstFrameMs']} ms after {entry} playback activation; "
          f"confirmed visible motion at {report['motionMs']} ms. "
          f"Clock displayed {report['clock']} s after {report['clockMs']} ms.")
    if diagnostics:
        print(f"Native diagnostics from opening the input: first GET at {report['requestMs']} ms, "
              f"first decoded picture at {report['decoderMs']} ms.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the player as PNG; --buffer-speed also saves the 2× state")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--baseline", action="store_true")
    modes.add_argument("--from-stall", action="store_true", help="seek after playback has visibly stalled on its original range")
    modes.add_argument("--bursts", action="store_true", help="exhaust a playing stream, offer one piece, then a contiguous reserve")
    modes.add_argument("--repeat-stall", action="store_true", help="wait over 31 s with no bytes and verify a second recovery within 30 s")
    parser.add_argument("--previous-reserve", action="store_true", help="expect the previous 2.5 s second target with --repeat-stall")
    modes.add_argument("--trickle", action="store_true", help="offer three timed pieces and check the partial reserve deadline")
    modes.add_argument("--buffer-speed", action="store_true", help="change speed during a real stall and release the same verified prefix")
    modes.add_argument("--buffer-sources", action="store_true", help="follow the missing piece while a real read buffer fills")
    modes.add_argument("--resume", action="store_true", help="check the first visible scene after resuming a saved position")
    modes.add_argument("--return-seek", action="store_true", help="return from two unavailable seeks to the last viewed scene")
    modes.add_argument("--relative-seek", action="store_true", help="seek from a confirmed paused frame with a signed time and return to it")
    modes.add_argument("--storage-hold", nargs="?", choices=("integrated", "detached", "compact", "shared"), const="integrated",
                       help="inspect a transfer paused for space while a local seek is waiting")
    parser.add_argument("--theme", choices=("light", "dark"), help="library theme for --storage-hold compact or shared")
    modes.add_argument("--interrupted-seek", choices=("close", "crash"), help="restart during an unavailable seek and verify the saved scene")
    modes.add_argument("--startup", choices=("import", "library"), help="measure first playback from an incomplete AVI")
    parser.add_argument("--startup-diagnostics", action="store_true",
                        help="read and check the first GET and first decoded frame in playback statistics")
    parser.add_argument("--startup-prefix-seconds", type=int, choices=range(2, 23), metavar="2..22",
                        help="length of the prepared opening in seconds for --startup (default: 4)")
    modes.add_argument("--remove-playing", choices=("keep", "delete"), help="return from active video playback and remove the torrent")
    parser.add_argument("--paused", action="store_true", help="pause before the target frame arrives and verify it stays still")
    parser.add_argument("--keyboard-seek", action="store_true", help="enter the seek time using the keyboard instead of the accessible timeline")
    parser.add_argument("--library-scene", action="store_true", help="with --return-seek, replace the blocked target from the library")
    parser.add_argument("--saved-scene", action="store_true",
                        help="jump from a missing paused frame to a saved scene before its pieces arrive")
    parser.add_argument("--probe-read", action="store_true",
                        help="with --resume, inspect the player's pending byte offset before releasing target pieces")
    parser.add_argument("--ready-range", action="store_true",
                        help="with --resume, open an already verified saved scene without receiving data from the peer")
    args = parser.parse_args()
    if args.previous_reserve and not args.repeat_stall:
        parser.error("--previous-reserve requires --repeat-stall")
    if args.library_scene and not args.return_seek:
        parser.error("--library-scene requires --return-seek")
    if (args.startup_prefix_seconds or args.startup_diagnostics) and not args.startup:
        parser.error("--startup-prefix-seconds and --startup-diagnostics require --startup")
    if args.startup and (args.paused or args.keyboard_seek):
        parser.error("--startup observes regular playback without seeking or pausing")
    if args.return_seek and args.keyboard_seek:
        parser.error("--return-seek uses the playback slider")
    if args.storage_hold and (args.paused or args.keyboard_seek):
        parser.error("--storage-hold pauses the movie and seeks using the playback slider")
    if args.theme and args.storage_hold not in ("compact", "shared"):
        parser.error("--theme requires --storage-hold compact or shared")
    if args.relative_seek and (args.paused or args.keyboard_seek):
        parser.error("--relative-seek exercises signed time entry in a paused video")
    if args.interrupted_seek and (args.paused or args.keyboard_seek):
        parser.error("--interrupted-seek pauses the confirmed frame and uses the playback slider")
    if args.saved_scene and (not args.paused or not args.from_stall or args.keyboard_seek):
        parser.error("--saved-scene requires --from-stall --paused and uses the saved scene list")
    if args.probe_read and not args.resume:
        parser.error("--probe-read requires --resume")
    if args.ready_range and (not args.resume or args.paused or args.probe_read):
        parser.error("--ready-range requires --resume on its own")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-seek-") as directory:
        # Match the native folder label even if Windows returns an 8.3 TEMP path.
        work = Path(directory).resolve(strict=True)
        bursts = args.bursts or args.trickle or args.buffer_speed or args.buffer_sources or args.repeat_stall
        if (args.paused or args.keyboard_seek) and (bursts or args.remove_playing):
            parser.error("--paused and --keyboard-seek are only supported when seeking")
        if args.resume and args.keyboard_seek:
            parser.error("--resume opens the persisted position and cannot take --keyboard-seek")
        if args.remove_playing and args.capture:
            parser.error("--capture records a waiting video frame and cannot be used with --remove-playing")
        seed_handler = BurstSeed if bursts else PacedSeed if args.remove_playing else None
        if args.saved_scene or args.resume:
            seed_handler = SavedSceneSeed
        elif args.return_seek or args.relative_seek or args.interrupted_seek or args.startup or args.storage_hold:
            seed_handler = WithholdingSeed
        initial_seconds = 10 if args.from_stall or bursts or args.resume else 22
        if args.startup:
            initial_seconds = args.startup_prefix_seconds or 4
        center_marker = bool(bursts or args.return_seek or args.relative_seek or args.interrupted_seek or args.startup or args.storage_hold)
        with Fixture(work, previous_lookahead=args.baseline, initial_seconds=initial_seconds, seed_handler=seed_handler,
                     center_marker=center_marker, mark_resume_scene=bool(args.interrupted_seek),
                     nested_video=bool(args.storage_hold), mark_seconds=args.return_seek,
                     extra_prefix_pieces=shared_prefix(work) if args.storage_hold == "shared" else 0) as fixture:
            (fixture.profile / "language.json").write_text('"es"', encoding="utf-8")
            (fixture.profile / "library-view.json").write_text(json.dumps({
                "theme": args.theme or "dark", "desktop_notifications": False, "close_to_tray": False,
            }), encoding="utf-8")
            (fixture.profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
            if args.startup:
                verify_startup(app, work, fixture, args.startup, initial_seconds, args.startup_diagnostics, args.capture)
            elif bursts:
                verify_bursts(app, work, fixture, args.capture, trickle=args.trickle, buffer_speed=args.buffer_speed,
                              buffer_sources=args.buffer_sources, repeat_stall=args.repeat_stall,
                              previous_reserve=args.previous_reserve)
            elif args.resume:
                verify_resume(app, work, fixture, args.paused, args.probe_read, args.ready_range, args.capture)
            elif args.interrupted_seek:
                verify_interrupted_seek(app, work, fixture, args.interrupted_seek, args.capture)
            elif args.return_seek or args.relative_seek:
                verify_partial_seeks(app, work, fixture, args.paused, args.capture, args.relative_seek, args.library_scene)
            elif args.storage_hold:
                verify_storage_hold(app, work, fixture, args.storage_hold, args.capture)
            elif args.remove_playing:
                verify_removal(app, work, fixture, args.remove_playing)
            else:
                verify(app, work, fixture, args.baseline, args.from_stall, args.paused, args.capture,
                       args.keyboard_seek, args.saved_scene)


if __name__ == "__main__":
    main()
