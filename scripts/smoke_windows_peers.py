"""Check a real peer's announced pieces and directional rates in the Windows inspector."""

import argparse
from collections import deque
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import select
import shutil
import socket
import struct
import tempfile
import threading
import time

from smoke_linux_playback import bencode
from smoke_seek_fixture import PIECE, LocalServer, Seed, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_priorities import FILES, PIECES_PER_FILE, PriorityFixture


class ExchangePeer(Seed):
    def handle(self):
        fixture = self.server.fixture
        try:
            self.exchange(fixture)
        except (ConnectionError, TimeoutError):
            return
        except Exception as exc:
            fixture.peer_error = exc

    def exchange(self, fixture):
        if fixture.disconnect_exchange.is_set():
            return
        hello = bytearray()
        while len(hello) < 68:
            part = self.request.recv(68 - len(hello))
            if not part:
                return
            hello.extend(part)
        if hello[:20] != b"\x13BitTorrent protocol" or hello[28:48] != fixture.digest:
            return
        extensions = bytes(5) + b"\x10\0\0" if fixture.follow else bytes(8)
        self.request.sendall(hello[:20] + extensions + fixture.digest + b"-RT0001-swarm0000001")
        # Fifteen real pieces (6..20) of thirty; the last two wire bits are
        # deliberately nonzero padding. Neither bit can identify a torrent piece.
        advertised = set(range(6, 21))
        bits = bytearray((fixture.count + 7) // 8)
        for i in advertised:
            bits[i // 8] |= 0x80 >> (i % 8)
        bits[-1] |= 0b11
        self.message(5, bits)
        if fixture.follow:
            self.message(20, b"\0" + bencode({b"m": {}, b"v": b"RustTorrent Test Peer"}))
        self.message(1, b"")  # unchoke
        self.message(2, b"")  # interested in RustTorrent's verified first file
        unchoked = False
        pending_downloads = deque()
        upload_blocks = deque((i, pos, 16_384) for i in range(PIECES_PER_FILE)
                              for pos in range(0, PIECE, 16_384))
        requested = set()
        buffer = bytearray()
        next_request = 0
        next_send = 0
        next_keepalive = time.monotonic() + 2
        while not fixture.finished.is_set() and not fixture.disconnect_exchange.is_set():
            if select.select([self.request], [], [], 0.1)[0]:
                packet = self.request.recv(65536)
                if not packet:
                    return
                buffer.extend(packet)
            while len(buffer) >= 4:
                size = struct.unpack_from("!I", buffer)[0]
                if size > PIECE:
                    raise ValueError("Invalid peer frame size")
                if len(buffer) < 4 + size:
                    break
                msg = buffer[4:4 + size]
                del buffer[:4 + size]
                if not msg:
                    continue
                if msg[0] in (0, 1):
                    unchoked = msg[0] == 1
                elif msg[0] == 6:
                    i, pos, length = struct.unpack("!III", msg[1:])
                    if i not in advertised or not 0 < length <= 16_384 or pos + length > PIECE:
                        raise ValueError("Request for unadvertised data")
                    pending_downloads.append((i, pos, length))
                elif msg[0] == 7:
                    i, pos = struct.unpack_from("!II", msg, 1)
                    block = (i, pos, len(msg) - 9)
                    start = i * PIECE + pos
                    if block not in requested or msg[9:] != fixture.payload[start:start + block[2]]:
                        raise ValueError("Uploaded payload did not match the requested verified piece")
                    requested.remove(block)
                    fixture.uploaded += block[2]
            now = time.monotonic()
            if fixture.activity and now >= next_keepalive:
                # Remain connected through a measured idle phase without changing payload counters.
                self.request.sendall(bytes(4))
                next_keepalive = now + 2
            if (now >= next_request and fixture.uploading.is_set() and unchoked and upload_blocks
                    and (not fixture.activity or not requested)):
                block = upload_blocks.popleft()
                if fixture.activity:
                    # A slow UI Automation runner can outlast an entire pass of the verified file.
                    upload_blocks.append(block)
                requested.add(block)
                self.message(6, struct.pack("!III", *block))
                next_request = now + 0.55
            if now >= next_send and fixture.downloading.is_set() and pending_downloads:
                i, pos, length = pending_downloads.popleft()
                start = i * PIECE + pos
                self.message(7, struct.pack("!II", i, pos) + fixture.payload[start:start + length])
                fixture.sent_bytes += length
                next_send = now + (0.55 if fixture.activity else 0.35)


class RoleTracker(Tracker):
    def announce(self, fixture):
        servers = fixture.role_peers
        if fixture.disconnect_seed.is_set():
            servers = [server for server in servers if server.role != "seed"]
        endpoints = (server.server_address for server in servers)
        peers = b"".join(socket.inet_aton(host) + struct.pack("!H", port) for host, port in endpoints)
        return {b"interval": 30, b"complete": 41, b"incomplete": 17, b"peers": peers}


class RolePeer(Seed):
    def send_missing_piece(self, fixture, piece):
        self.request.settimeout(90)
        self.message(4, struct.pack("!I", piece))
        self.message(1, b"")
        while not fixture.finished.is_set():
            prefix = self.rfile.read(4)
            if len(prefix) != 4:
                return
            size, = struct.unpack("!I", prefix)
            if size > PIECE:
                raise ValueError("Invalid peer frame size")
            data = self.rfile.read(size)
            if len(data) != size:
                return
            if not data or data[0] != 6:
                continue
            index, offset, length = struct.unpack("!III", data[1:])
            if index != piece or not 0 < length <= 16_384 or offset + length > PIECE:
                raise ValueError("Unexpected block request for a single advertised piece")
            fixture.requested.set()
            if not fixture.gate.wait(90) or fixture.finished.is_set():
                return
            start = index * PIECE + offset
            self.message(7, data[1:9] + fixture.payload[start:start + length])
            with fixture.mutex:
                fixture.sent_bytes += length

    def handle(self):
        fixture = self.server.fixture
        role = self.server.role
        prefix, name = {"seed": (b"-qB5140-", b"qBittorrent/5.1.4"), "partial": (b"-TR4040-", b"Transmission 4.0.4"),
                        "elsewhere": (b"-LT2000-", b"libtorrent/2.0"),
                        "changing": (b"-DE2110-", b"Deluge 2.1.1")}[role]
        try:
            self.request.settimeout(15)
            handshake = self.rfile.read(68)
            if (len(handshake) != 68 or handshake[:20] != b"\x13BitTorrent protocol" or handshake[28:48] != fixture.digest
                    or (role == "seed" and fixture.disconnect_seed.is_set())):
                return
            extensions = bytes(5) + b"\x10\x00\x00"
            self.request.sendall(handshake[:20] + extensions + fixture.digest + prefix + b"synthetic001")
            if role == "changing":
                with fixture.mutex:
                    fixture.changing_connections += 1
            else:
                available = range(fixture.count if role == "seed" else fixture.count // 2)
                if role == "elsewhere":
                    available = [*range(6), *range(24, 30)]
                elif role == "partial" and fixture.needed:
                    available = [*available, 24, 25]
                bits = bytearray((fixture.count + 7) // 8)
                for index in available:
                    bits[index // 8] |= 0x80 >> (index % 8)
                self.message(5, bits)
            self.message(20, b"\0" + bencode({b"m": {}, b"v": name}))
            announced = 0
            keep_alive = time.monotonic() + 2
            while not fixture.finished.is_set():
                if role == "seed" and fixture.disconnect_seed.is_set():
                    return
                if role == "changing":
                    if fixture.needed and fixture.first_piece.is_set():
                        self.send_missing_piece(fixture, 12)
                        return
                    wanted = fixture.count if fixture.complete.is_set() else int(fixture.first_piece.is_set())
                    while announced < wanted:
                        self.message(4, struct.pack("!I", announced))
                        announced += 1
                if time.monotonic() >= keep_alive:
                    self.request.sendall(bytes(4))
                    keep_alive = time.monotonic() + 2
                # Remain choked for the entire role test. Drain the local client's
                # control messages and detect disconnects without sending file data.
                if select.select([self.request], [], [], 0.1)[0] and not self.request.recv(65536):
                    return
        except (ConnectionError, TimeoutError):
            return
        except Exception as exc:
            fixture.peer_error = exc


def check_role_filters(app, work, cleanup, capture, capture_compact, needed):
    fixture = PriorityFixture(work, cleanup, tracker_handler=RoleTracker, seed_handler=RolePeer)
    # An independent paused torrent, used to prove the filter belongs to the selected transfer.
    info = {b"name": b"Cuaderno de mareas", b"length": 1, b"private": 1, b"piece length": PIECE,
            b"pieces": hashlib.sha1(b"x").digest()}
    digest = hashlib.sha1(bencode(info)).hexdigest()
    (fixture.session.parent / f"{digest}.torrent").write_bytes(bencode({b"info": info}))
    session = json.loads(fixture.session.read_text(encoding="utf-8"))
    session["torrents"]["1"] = {"info_hash": digest, "output_folder": str(fixture.folder.parent / digest),
                                 "is_paused": True, "trackers": []}
    fixture.session.write_text(json.dumps(session), encoding="utf-8")
    fixture.finished = threading.Event()
    fixture.first_piece = threading.Event()
    fixture.complete = threading.Event()
    fixture.changing_connections = 0
    fixture.disconnect_seed = threading.Event()
    fixture.needed = needed
    fixture.peer_error = None
    if needed:
        (fixture.folder / FILES[0]).write_bytes(fixture.payload[:PIECE * PIECES_PER_FILE])
    fixture.seed.role = "seed"
    fixture.role_peers = [fixture.seed]
    for role in (("partial", "changing", "elsewhere") if needed else ("partial", "changing")):
        server = cleanup.enter_context(LocalServer(("127.0.0.1", 0), RolePeer))
        server.role = role
        server.fixture = fixture
        fixture.role_peers.append(server)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        cleanup.callback(server.shutdown)
    cleanup.callback(fixture.finished.set)

    def advance():
        if fixture.peer_error:
            raise fixture.peer_error
        if (work / "first-piece").exists():
            fixture.first_piece.set()
        if (work / "remaining-pieces").exists():
            fixture.complete.set()
        if needed:
            if fixture.requested.is_set() and not (work / "request-in-flight").exists():
                (work / "request-in-flight").touch()
            if (work / "release-piece").exists():
                fixture.gate.set()
            if (work / "disconnect-seed").exists():
                fixture.disconnect_seed.set()

    ports = [str(server.server_address[1]) for server in fixture.role_peers]
    args = [ports[0], "-PartialPort", ports[1], "-ChangingPort", ports[2]]
    args.extend(["-Needed", "-ElsewherePort", ports[3]] if needed else ["-RoleFilters"])
    if capture:
        args.append("-Capture")
    if capture_compact:
        args.append("-CaptureCompact")
    run_desktop(app, work, Path(__file__).with_suffix(".ps1"), args, advance, timeout=180)
    if fixture.peer_error:
        raise fixture.peer_error
    if needed:
        if fixture.sent_bytes != PIECE or not fixture.disconnect_seed.is_set():
            raise RuntimeError("The test did not transfer the expected piece and disconnect the full seed")
        with (fixture.folder / FILES[2]).open("rb") as source:
            if source.read(PIECE) != fixture.payload[12 * PIECE:13 * PIECE]:
                raise RuntimeError("The verified piece did not match the original payload")
        torrents = json.loads(fixture.session.read_text(encoding="utf-8"))["torrents"].values()
        transfer, = (item for item in torrents if item["info_hash"] == fixture.digest.hex())
        if sorted(transfer["only_files"]) != [0, 2, 3, 4]:
            raise RuntimeError("The file selection was not committed")
    elif fixture.changing_connections != 1 or not fixture.complete.is_set():
        raise RuntimeError("The live role transitions did not take place on a single connection")
    panel = "peer-needed" if needed else "peer-roles"
    for output, source in ((capture, panel + ".png"), (capture_compact, panel + "-compact.png")):
        if output:
            output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / source, output)
    if needed:
        print("Four real peers reported full, partial, non-overlapping and unknown availability. "
              "Swapping two six-piece files changed useful counts, holding a request kept its piece missing, "
              "and verifying its payload reduced the denominator from 18 to 17. "
              "After the seeder disconnected, the remaining peers covered 8 distinct pieces out of 17.")
    else:
        print("Three local peers stayed connected. The same peer moved from unknown to leecher to seeder "
              "as it announced 1 then 30 pieces. Role filters combined with the address search, "
              "reset from an empty result, and retained their selection after a resize and a tab switch.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path, help="save the wide Windows inspector as a PNG")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--filters", action="store_true", help="filter three connected peers through real role changes")
    mode.add_argument("--needed", action="store_true", help="track missing selected pieces across four local peers")
    mode.add_argument("--activity", action="store_true", help="filter two local peers through idle, sending, receiving and simultaneous traffic")
    mode.add_argument("--follow", action="store_true", help="inspect a single live connection through traffic, disconnection and return")
    parser.add_argument("--disposable-clipboard", action="store_true", help="verify the copied endpoint on a disposable Windows runner; replaces its clipboard")
    parser.add_argument("--dark", action="store_true", help="use the dark theme for the activity or connection check")
    parser.add_argument("--capture-compact", type=Path, help="save the compact role filter inspector")
    args = parser.parse_args()
    controlled_exchange = args.activity or args.follow
    if args.capture_compact and not (args.filters or args.needed or controlled_exchange):
        parser.error("--capture-compact requires --filters, --needed, --activity or --follow")
    if args.dark and not controlled_exchange:
        parser.error("--dark requires --activity or --follow")
    if args.disposable_clipboard and not args.follow:
        parser.error("--disposable-clipboard requires --follow")
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="rusttorrent-peers-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        if args.filters or args.needed:
            check_role_filters(app, work, cleanup, args.capture, args.capture_compact, args.needed)
            return
        fixture = PriorityFixture(work, cleanup, seed_handler=ExchangePeer,
                                  tracker_handler=RoleTracker if controlled_exchange else Tracker)
        fixture.activity = controlled_exchange
        fixture.follow = args.follow
        fixture.disconnect_exchange = threading.Event()
        (fixture.folder / FILES[0]).write_bytes(fixture.payload[:PIECE * PIECES_PER_FILE])
        fixture.downloading = threading.Event()
        fixture.uploading = threading.Event()
        fixture.finished = threading.Event()
        fixture.uploaded = 0
        fixture.peer_error = None
        cleanup.callback(fixture.finished.set)
        opts = [str(fixture.seed.server_address[1])]
        if controlled_exchange:
            if args.dark:
                view_path = fixture.profile / "library-view.json"
                view = json.loads(view_path.read_text(encoding="utf-8"))
                view["theme"] = "dark"
                view_path.write_text(json.dumps(view), encoding="utf-8")
            # Full availability, no payload exchange. Its independent port must
            # stay visible in the idle filter while the other socket is busy.
            fixture.disconnect_seed = threading.Event()
            idle = cleanup.enter_context(LocalServer(("127.0.0.1", 0), RolePeer))
            idle.role = "seed"
            idle.fixture = fixture
            fixture.seed.role = "exchange"
            fixture.role_peers = [fixture.seed, idle]
            threading.Thread(target=idle.serve_forever, daemon=True).start()
            cleanup.callback(idle.shutdown)
            opts.extend(["-Follow" if args.follow else "-Activity", "-IdlePort", str(idle.server_address[1])])
            if args.disposable_clipboard:
                opts.append("-DisposableClipboard")
            if args.capture_compact:
                opts.append("-CaptureCompact")
        phase = "idle"
        observed = {}

        def sync():
            nonlocal phase
            if fixture.peer_error:
                raise fixture.peer_error
            if args.follow:
                if (work / "follow-moving").exists():
                    fixture.downloading.set()
                    fixture.uploading.set()
                if (work / "follow-idle").exists():
                    fixture.downloading.clear()
                    fixture.uploading.clear()
                if (work / "follow-disconnect").exists():
                    fixture.disconnect_exchange.set()
            elif args.activity:
                # Each marker is new and remains present after the UI advances.
                phases = ("send", "both", "receive", "stop")
                current = next((p for p in reversed(phases) if (work / f"activity-{p}").exists()), "idle")
                if current != phase:
                    observed[phase] = (fixture.sent_bytes, fixture.uploaded)
                    phase = current
                    if current in ("send", "both"):
                        fixture.downloading.set()
                    else:
                        fixture.downloading.clear()
                    if current in ("both", "receive"):
                        fixture.uploading.set()
                    else:
                        fixture.uploading.clear()
            elif (work / "start-up").exists():
                fixture.downloading.clear()
                fixture.uploading.set()
            elif (work / "start-down").exists():
                fixture.downloading.set()

        if args.capture:
            opts.append("-Capture")
        helpers = ("smoke_windows_peer_activity.ps1",) if controlled_exchange else ()
        if args.follow:
            helpers += ("smoke_windows_peer_follow.ps1", "smoke_windows_transfer_rows.ps1")
        try:
            run_desktop(app, work, Path(__file__).with_suffix(".ps1"), opts, sync,
                        timeout=200 if controlled_exchange else 120, helpers=helpers)
        except (RuntimeError, TimeoutError) as error:
            if not controlled_exchange:
                raise
            capture = args.capture_compact or args.capture
            if capture and (work / "failure.png").exists():
                capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "failure.png", capture.with_stem(capture.stem + "-failed"))
            raise RuntimeError(f"{error}\nTraffic phase: {phase}. Verified peer bytes: "
                               f"{fixture.sent_bytes} sent, {fixture.uploaded} received.") from error
        if fixture.peer_error:
            raise fixture.peer_error
        if not fixture.sent_bytes or not fixture.uploaded:
            raise RuntimeError("The fixture did not verify payload in both directions")
        if args.capture:
            args.capture.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / "peers.png", args.capture)
        if args.follow:
            if not fixture.disconnect_exchange.is_set():
                raise RuntimeError("The followed connection was never closed")
            totals = json.loads((work / "follow-observed.json").read_text(encoding="utf-8-sig"))
            for label, size in (("received", fixture.sent_bytes), ("sent", fixture.uploaded)):
                digits, unit = totals[label].split()
                scale = {"B": 1, "KiB": 1024, "MiB": 1024**2}[unit]
                if abs(float(digits.replace(",", ".")) * scale - size) > 0.05 * scale:
                    raise RuntimeError(f"The disconnected card retained {totals[label]} for {label}, expected {size} bytes")
            if args.capture_compact:
                args.capture_compact.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "follow-compact.png", args.capture_compact)
                shutil.copyfile(work / "follow-ended.png", args.capture_compact.with_stem(args.capture_compact.stem + "-ended"))
            for capture, source in ((args.capture, "peers-panel.png"), (args.capture_compact, "follow-compact-panel.png")):
                if capture:
                    shutil.copyfile(work / source, capture.with_stem(capture.stem + "-panel"))
            if args.capture_compact:
                shutil.copyfile(work / "follow-ended-panel.png", args.capture_compact.with_stem(args.capture_compact.stem + "-ended-panel"))
            capture = args.capture_compact or args.capture
            if capture:
                shutil.copyfile(work / "follow-geometry.jsonl", capture.with_suffix(".geometry.jsonl"))
            print(f"Followed one connection through {fixture.sent_bytes} bytes served and {fixture.uploaded} bytes "
                  "verified on receipt, both directions returning to zero and the socket closing while the other peer stayed connected.")
            return
        if args.activity:
            if phase != "stop" or set(observed) != {"idle", "send", "both", "receive"}:
                raise RuntimeError(f"Incomplete traffic phases: {observed}")
            if not (observed["send"][0] > 0 and observed["send"][1] == 0
                    and observed["both"][0] > observed["send"][0] and observed["both"][1] > 0
                    and observed["receive"][1] > observed["both"][1]):
                raise RuntimeError(f"The peer did not exchange verified payload in the required directions: {observed}")
            if args.capture_compact:
                args.capture_compact.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "activity-compact.png", args.capture_compact)
                shutil.copyfile(work / "activity-menu.png",
                                args.capture_compact.with_stem(args.capture_compact.stem + "-menu"))
            capture = args.capture_compact or args.capture
            if capture:
                shutil.copyfile(work / "activity.jsonl", capture.with_suffix(".geometry.jsonl"))
            print(f"Verified real peer activity with {fixture.sent_bytes} bytes served and {fixture.uploaded} checked on "
                  "receipt, an independent idle seeder, both filter directions and the return to idle.")
            return
        for observation in (work / "measurements.txt").read_text(encoding="utf-8-sig").splitlines():
            print(observation)
        print(f"Verified 15/30 advertised pieces, {fixture.sent_bytes} bytes downloaded, "
              f"{fixture.uploaded} bytes uploaded, and the compact peer inspector.")


if __name__ == "__main__":
    main()
