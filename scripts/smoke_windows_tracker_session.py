"""Verify tracker-assigned IDs and redirect privacy with the packaged Windows client."""

import argparse
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Thread
from urllib.parse import unquote_to_bytes, urlsplit

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_trackers import prepare
from smoke_windows_tray import check_desktop, post, wait_for, windows


def launch(app, work):
    check_desktop()
    env = {**os.environ, "RUSTTORRENT_DATA_DIR": str(work / "profile"), "NO_PROXY": "127.0.0.1"}
    process = subprocess.Popen([app], cwd=app.parent, env=env)
    try:
        manager = wait_for(lambda: next(iter(windows(process.pid, title="RustTorrent")), None),
                           "The test library did not open", timeout=35)
        wait_for(lambda: (work / "received").is_file(), "The two trackers did not receive four announces", timeout=40)
        post(process.pid, manager, 0x10)
        if process.wait(timeout=20):
            raise RuntimeError("The test client failed during shutdown")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)


def check(app, work, baseline):
    first, rotated, sibling, foreign = b"\xff+&/source", b"\x00%#rotated", b"\xfe=sibling", b"redirect-only"
    streams = {"/one": [], "/two": []}
    redirects = []

    class Announce(BaseHTTPRequestHandler):
        def do_GET(self):
            url = urlsplit(self.path)
            if self.server is destination:
                if url.path != "/reply":
                    self.send_error(404)
                    return
                redirects.append((bool(self.headers.get("Referer")), "passkey=" in self.headers.get("Referer", ""),
                                  bool(url.query)))
                issued = foreign
            elif url.path in streams:
                ids = [unquote_to_bytes(pair.partition("=")[2]) for pair in url.query.split("&")
                       if pair.partition("=")[0] == "trackerid"]
                history = streams[url.path]
                history.append(ids)
                number = len(history)
                if url.path == "/one" and number == 2:
                    self.send_response(302)
                    self.send_header("Location", f"http://127.0.0.1:{destination.server_port}/reply")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                if url.path == "/one":
                    issued = {1: first, 3: rotated}.get(number)
                    expected = rotated
                else:
                    issued = sibling if number == 1 else None
                    expected = sibling
                if number >= 4 and ids != [expected]:
                    self.send_error(403)
                    return
            else:
                self.send_error(404)
                return
            fields = {b"interval": 1, b"peers": b""}
            if issued is not None:
                fields[b"tracker id"] = issued
            body = bencode(fields)
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    with ExitStack() as services:
        origin, destination = [services.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), Announce))
                               for _ in range(2)]
        for server in (origin, destination):
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            services.callback(thread.join)
            services.callback(server.shutdown)
        base = f"http://127.0.0.1:{origin.server_port}"
        prepare(work, [base + "/one?passkey=local-only", base + "/two"])
        session = work / "profile/session/session.json"
        state = json.loads(session.read_text(encoding="utf-8"))
        state["torrents"]["0"]["is_paused"] = False
        session.write_text(json.dumps(state), encoding="utf-8")

        def finish_when_observed():
            if all(len(history) >= 4 for history in streams.values()):
                (work / "received").touch()

        run_desktop(app, work, Path(__file__), tick=finish_when_observed, timeout=100)
    expected = {"/one": [[], [first], [first], [rotated]], "/two": [[], [sibling], [sibling], [sibling]]}
    for path, sequence in expected.items():
        if streams[path][:4] != ([[], [], [], []] if baseline else sequence):
            raise AssertionError(f"Tracker session ID sequence differed at {path}")
    if redirects != [(baseline, baseline, False)]:
        raise AssertionError("The redirected request had an unexpected referrer or query")
    print("Observed missing IDs and a referrer containing the configured passkey on 0.76.0."
          if baseline else "Verified eight announces, binary ID rotation and isolation, and a redirect without a referrer.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--baseline", action="store_true", help="reproduce the 0.76.0 behavior")
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    if args.worker:
        launch(app, args.worker)
    else:
        with tempfile.TemporaryDirectory(prefix="rusttorrent-tracker-session-") as scratch:
            check(app, Path(scratch), args.baseline)
