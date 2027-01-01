"""Compare the Windows tray tooltip with a private, loopback-only transfer."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import traceback

from smoke_seek_fixture import Fixture
from smoke_windows_desktop import run_desktop
from smoke_windows_seek import verified_on_disk
from smoke_windows_tray import (activate, check_desktop, labels, limits_item, open_menu, start_test_notification_area,
                                user, wait_for, windows)
from smoke_windows_tray_activity import TIP_END, decode_tray_tip


def measure(app, work, peer):
    profile = peer.profile
    session = profile / "session"
    session.mkdir()
    digest = peer.digest.hex()
    shutil.copyfile(peer.torrent, session / f"{digest}.torrent")
    row = {"info_hash": digest, "output_folder": str(peer.file.parent), "is_paused": False,
           "trackers": [f"http://127.0.0.1:{peer.tracker.server_address[1]}/announce"]}
    for path, config in (
        (profile / "language.json", "es"),
        (profile / "library-view.json", {"close_to_tray": True, "desktop_notifications": False}),
        (profile / "native-updates.json", {"check": False, "install": False}),
        (session / "bandwidth.json", {"downloadKib": 160, "uploadKib": 0}),
        (session / "session.json", {"torrents": {"0": row}}),
    ):
        path.write_text(json.dumps(config), encoding="utf-8")
    packets = []
    start_test_notification_area(lambda packet: packets.append(packet[:TIP_END]))
    env = dict(os.environ, RUSTTORRENT_DATA_DIR=str(profile))
    idle = "RustTorrent\nBajada 0 B/s · Subida 0 B/s\nEn curso 1"
    active = re.compile(r"RustTorrent\nBajada [0-9]+(?:,[0-9])? (?:B|KiB|MiB)/s · Subida 0 B/s\nEn curso 1")
    with subprocess.Popen([str(app), "--startup-tray"], cwd=app.parent, env=env,
                          creationflags=subprocess.CREATE_NO_WINDOW) as process:
        try:
            manager = wait_for(lambda: next(iter(windows(process.pid, title="RustTorrent")), None),
                               "The tray manager did not start", 25)

            def updates():
                if process.poll() is not None or user.IsWindowVisible(manager):
                    raise AssertionError("The transfer must run in the tray for the entire test")
                result = []
                for packet in tuple(packets):
                    event = decode_tray_tip(packet, manager, muted=True)
                    if not event or event[0] == "DELETE":
                        continue
                    tip = event[1]
                    if tip != "RustTorrent" and not active.fullmatch(tip):
                        raise AssertionError("The tooltip included unexpected information (redacted)")
                    if result and event[0] == "MODIFY" and tip == result[-1]:
                        raise AssertionError("Identical rates refreshed the tooltip")
                    result.append(tip)
                return result

            wait_for(lambda: peer.requested.is_set() and idle in updates(),
                     "Waiting for the first piece should show zero speed", 30)
            peer.release()
            wait_for(lambda: any(active.fullmatch(tip) and tip != idle for tip in updates()),
                     "No live download speed appeared in the tray", 30)
            offered = peer.advertised & peer.missing
            wait_for(lambda: offered.issubset(peer.served_pieces) and verified_on_disk(peer, offered) == offered,
                     "The local peer did not deliver the advertised pieces", 55)
            wait_for(lambda: updates()[-1] == idle, "The speed did not settle to zero after the peer stopped", 45)
            result = {"verifiedPieces": len(offered), "sentBytes": peer.sent_bytes, "updates": updates()}
            popup, menu = open_menu(process.pid, manager)
            if labels(menu)[limits_item(menu)] != "Configurar límites…\tBajada 160 KiB/s · Subida Sin límite":
                raise AssertionError("The tray menu must show the configured limits even at zero live speed")
            activate(process.pid, popup, labels(menu).index("Salir"))
            if process.wait(timeout=15) != 0:
                raise AssertionError("Quit failed after the transfer")
            (work / "rates.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        finally:
            if process.poll() is None:
                process.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    if args.worker:
        try:
            check_desktop()
            with Fixture(args.worker, filename="Private fixture.avi") as fixture:
                measure(args.app, args.worker, fixture)
        except Exception:
            (args.worker / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            raise
    else:
        with tempfile.TemporaryDirectory(prefix="rusttorrent-tray-rates-") as folder:
            root = Path(folder)
            run_desktop(args.app.resolve(strict=True), root, Path(__file__), timeout=190)
            evidence = root / "rates.json"
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(evidence, args.capture_directory / evidence.name)
            result = json.loads(evidence.read_text(encoding="utf-8"))
            print(f"Tray speed rose from zero and returned to zero with the library hidden. "
                  f"Verified {result['verifiedPieces']} pieces on disk.")
