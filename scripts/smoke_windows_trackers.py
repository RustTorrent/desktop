"""Exercise the private Windows tracker editor using paused, tracker-local fixtures."""

import argparse
from collections import Counter
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop


URLS = (
    "https://atlas.localhost/demo-north/announce?key=demo-alpha",
    "http://archivo.localhost:8080/demo-south/announce?key=demo-beta",
    "udp://costa.localhost:6969/demo-west/announce",
)
OTHER = "http://127.0.0.1:48084/demo-east/announce?key=demo-gamma"


def prepare(work, report_urls=(), other_url=OTHER, *, private_trackers=()):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    torrents = {}
    for index, (name, url) in enumerate((("Atlas del norte", URLS[0]), ("Costa sur", other_url))):
        payload = name.encode("ascii")
        info = {b"name": payload, b"private": 1, b"length": len(payload), b"piece length": 16384,
                b"pieces": hashlib.sha1(payload).digest()}
        trackers = [url]
        if index == 0 and report_urls:
            del info[b"private"]
            trackers = list(report_urls)
        elif index == 0 and private_trackers:
            trackers = list(private_trackers)
        digest = hashlib.sha1(bencode(info)).hexdigest()
        metainfo = {b"announce": trackers[0].encode(), b"info": info}
        if len(trackers) > 1:
            metainfo[b"announce-list"] = [[address.encode()] for address in trackers]
        (session / f"{digest}.torrent").write_bytes(bencode(metainfo))
        folder = profile / "downloads" / digest
        folder.mkdir(parents=True)
        torrents[str(index)] = {"info_hash": digest, "output_folder": str(folder), "is_paused": True,
                                "trackers": trackers}
    (session / "session.json").write_text(json.dumps({"torrents": torrents}), encoding="utf-8")
    (profile / "language.json").write_text('"es"', encoding="utf-8")
    (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
    (profile / "library-view.json").write_text(
        '{"theme":"light","desktop_notifications":false,"close_to_tray":false}', encoding="utf-8")
    (work / "case.json").write_text(json.dumps(URLS), encoding="utf-8")
    return torrents


def check_counts(application, work):
    fields = {"/zero": {b"complete": 0, b"incomplete": 8},
              "/six": {b"complete": 6, b"incomplete": 0},
              "/partial": {b"incomplete": 2}, "/unknown": {}}

    class Reports(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.partition("?")[0]
            if path not in fields:
                self.send_error(404)
                return
            payload = bencode({b"interval": 600, b"peers": b"", **fields[path]})
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Reports) as server:
        base = f"http://127.0.0.1:{server.server_port}"
        urls = [base + path for path in fields]
        prepare(work, urls)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), ["-Counts"])
        finally:
            server.shutdown()
            thread.join()
    print("The Windows tracker table distinguished zero from missing counts in four real announces, "
          "in ascending and descending order.")


def check_failures(application, work, baseline, capture):
    calls = Counter()
    lock = threading.Lock()
    paths = ["/sample-healthy", "/sample-denied", "/sample-refused"]
    corrected = "/sample-corrected"

    class Reports(BaseHTTPRequestHandler):
        def do_GET(self):
            path, _, query = self.path.partition("?")
            if "info_hash=" not in query:
                self.send_error(400)
                return
            with lock:
                calls[path] += 1
            status = 200
            if path == paths[1]:
                status, data = 403, b"private-fixture-reason"
            elif path == paths[2] and not (work / "recover").exists():
                data = bencode({b"failure reason": b"private-fixture-reason"})
            elif path in (paths[0], paths[2], corrected):
                seeds = {paths[0]: 9, paths[2]: 5, corrected: 23}[path]
                data = bencode({b"interval": 600, b"complete": seeds, b"incomplete": 2, b"peers": b""})
            else:
                self.send_error(404)
                return
            self.send_response(status)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Reports) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        urls = [f"{origin}{path}?passkey=fixture-{n}" for n, path in enumerate(paths)]
        fixed_url = f"{origin}{corrected}?passkey=fixture-new"
        other_url = origin + "/sample-other"
        original = prepare(work, urls, other_url)
        (work / "failures.json").write_text(json.dumps({
            "original": urls[1], "replacement": fixed_url, "origin": origin,
        }), encoding="utf-8")
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        options = ["-Failures"]
        if baseline:
            options.append("-Baseline")
        if capture:
            options.append("-Capture")
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options, timeout=200,
                        helpers=("smoke_windows_tracker_failures.ps1",))
        finally:
            server.shutdown()
            thread.join()
    expected = list(urls)
    if not baseline:
        expected[1] = fixed_url
    saved = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
    actual = {t["info_hash"]: (t["is_paused"], t["trackers"]) for t in saved.values()}
    if len(saved) != 2 or actual != {
        original["0"]["info_hash"]: (True, expected), original["1"]["info_hash"]: (True, [other_url]),
    }:
        raise AssertionError("The saved tracker order, transfer identity or pause state changed unexpectedly")
    if (calls[paths[0]] != 1 or calls[paths[1]] < 1 or calls[paths[2]] < (1 if baseline else 2)
            or calls[corrected] != (0 if baseline else 1) or calls["/sample-other"] != 0):
        raise AssertionError(f"Unexpected local tracker request counts: {calls}")
    if capture:
        capture.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(work / "failures.png", capture)
    if baseline:
        print("Two different announce failures were visible. A search for 403 only returned the denied tracker.")
    else:
        print("The live failure filter followed two same-origin failures down to one and then zero. "
              "Only the denied tracker URL changed. The healthy tracker received a single announce, "
              "and the other paused transfer received none.")


def check_retry(application, work, baseline, theme, capture, *, toolbar_layout=False, captures=None):
    # These accounts share scheme, host, port AND path. Only the private query differs.
    accounts = ("fixture-healthy", "fixture-target", "fixture-sibling")
    calls = Counter()
    started = None
    elapsed = None
    original_counts = None
    lock = threading.Lock()
    release_response = threading.Event()

    class Reports(BaseHTTPRequestHandler):
        def do_GET(self):
            nonlocal elapsed
            query = parse_qs(urlsplit(self.path).query)
            account = query.get("passkey", [""])[0]
            if urlsplit(self.path).path != "/sample-announce" or "info_hash" not in query:
                self.send_error(404)
                return
            with lock:
                if query.get("event") != ["stopped"]:
                    calls[account] += 1
                recovered = account == accounts[1] and started is not None
                if recovered and elapsed is None:
                    elapsed = time.monotonic() - started
            status = 200
            if recovered:
                (work / "retry-on-wire").touch()
                if not release_response.wait(timeout=20):
                    self.send_error(503)
                    return
            if toolbar_layout and (work / "allow-toolbar-recovery").is_file():
                payload = bencode({b"interval": 600, b"complete": 9, b"peers": b""})
            elif account == accounts[1] and not recovered:
                status, payload = 403, b"private-fixture-reason"
            elif account == accounts[2]:
                payload = bencode({b"failure reason": b"private-fixture-reason"})
            else:
                payload = bencode({b"interval": 600, b"complete": 23 if recovered else 9,
                                   b"incomplete": 2, b"peers": b""})
            self.send_response(status)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_):
            pass

    def observe():
        nonlocal started, original_counts
        if (work / "observed-retrying").exists():
            release_response.set()
        arm = work / "retry-window"
        if started is None and arm.is_file() and arm.read_bytes():
            with lock:
                original_counts = calls.copy()
                started = time.monotonic()
            (work / "retry-ready").touch()
        if (work / "recovered").exists() and not (work / "checked-announce").exists():
            with lock:
                expected = original_counts.copy()
                expected[accounts[1]] += 1
                if elapsed is None or elapsed >= 8 or calls != expected:
                    raise AssertionError("The targeted retry did not make exactly one early request to its own account")
            (work / "checked-announce").touch()

    with ThreadingHTTPServer(("127.0.0.1", 0), Reports) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        urls = [f"{origin}/sample-announce?passkey={account}" for account in accounts]
        other = f"{origin}/sample-announce?passkey=fixture-paused"
        original = prepare(work, urls, other)
        settings = work / "profile/library-view.json"
        settings.write_text(json.dumps({**json.loads(settings.read_bytes()), "theme": theme}), encoding="utf-8")
        (work / "failures.json").write_text(json.dumps({"origin": origin}), encoding="utf-8")
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        options = ["-ToolbarLayout" if toolbar_layout else "-Retry"]
        if capture or captures:
            options.append("-Capture")
        if baseline:
            options.append("-Baseline")
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), options, tick=observe, timeout=160,
                        helpers=("smoke_windows_transfer_rows.ps1", "smoke_windows_tracker_failures.ps1",
                                 "smoke_windows_tracker_retry.ps1"))
        finally:
            release_response.set()
            server.shutdown()
            thread.join()
            if capture and (work / "retry-menu.png").is_file():
                capture.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(work / "retry-menu.png", capture)
                if (work / "retry-pending.png").is_file():
                    shutil.copyfile(work / "retry-pending.png", capture.with_stem(capture.stem + "-pending"))
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for artifact in work.glob("tracker-toolbar-*"):
                    shutil.copyfile(artifact, captures / f"{theme}-{artifact.name}")
    entries = json.loads((work / "profile/session/session.json").read_bytes())["torrents"].values()
    actual = {t["info_hash"]: (t["is_paused"], t["trackers"]) for t in entries}
    if (actual != {original["0"]["info_hash"]: (True, urls), original["1"]["info_hash"]: (True, [other])}
            or calls[accounts[0]] != 1 or calls["fixture-paused"] or set(calls) - set(accounts)):
        raise AssertionError("Retrying a tracker changed the saved addresses, order, pause state or healthy sibling")
    if toolbar_layout:
        print(f"Verified the tracker toolbar and both filtered empty-state baselines at "
              f"1040 and 640 pixels ({theme}).")
    elif baseline:
        print("The failed tracker had no manual retry action in the baseline context menu.")
    else:
        if not (work / "checked-announce").is_file():
            raise AssertionError("The controlled announce was not checked")
        print(f"Only the selected tracker returned 23 seeders after a manual retry ({elapsed:.2f} s). "
              "The healthy account shared its URL path and received one announce in total.")


def check_session(work, original, expected):
    saved = json.loads((work / "profile/session/session.json").read_text(encoding="utf-8"))["torrents"]
    by_hash = {row["info_hash"]: (row["is_paused"], row["trackers"]) for row in saved.values()}
    if len(saved) != 2 or by_hash != {
        original["0"]["info_hash"]: (True, list(expected)),
        original["1"]["info_hash"]: (True, [OTHER]),
    }:
        raise RuntimeError("Tracker order, transfer identity or pause state differs from the expected session")


def configure_editor(work, language, theme):
    profile = work / "profile"
    (profile / "language.json").write_text(json.dumps(language), encoding="utf-8")
    view = profile / "library-view.json"
    view.write_text(json.dumps({**json.loads(view.read_text(encoding="utf-8")), "theme": theme}), encoding="utf-8")
    catalogues = Path(__file__).resolve().parents[1] / "src-tauri/locales"
    translations = dict(line.split("\t", 1) for file in catalogues.glob(f"*.{language}.tsv")
                        for line in file.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
    (work / "translations.json").write_text(json.dumps(list(translations.items())), encoding="utf-8")


EDITOR_HELPERS = ("smoke_windows_tracker_duplicates.ps1", "smoke_windows_transfer_rows.ps1")


def check_history(application, work, language, theme, captures):
    original = prepare(work, private_trackers=URLS)
    configure_editor(work, language, theme)
    promoted = [URLS[2], *URLS[:2]]
    worker = Path(__file__).with_suffix(".ps1")
    options = ["-History", *(["-Capture"] if captures else [])]

    def check_draft():
        for phase in ("removed", "promoted"):
            checked = work / (phase + "-checked")
            if (work / phase).is_file() and not checked.exists():
                check_session(work, original, URLS)
                checked.touch()

    try:
        run_desktop(application, work, worker, options, helpers=EDITOR_HELPERS, tick=check_draft, timeout=200)
        if not all((work / f"{phase}-checked").is_file() for phase in ("removed", "promoted")):
            raise RuntimeError("The tracker draft was not checked before saving")
        check_session(work, original, promoted)
        run_desktop(application, work, worker, [*options, "-Reopen"], helpers=EDITOR_HELPERS, timeout=80)
        check_session(work, original, promoted)
    finally:
        if captures:
            captures.mkdir(parents=True, exist_ok=True)
            for image in work.glob("*.png"):
                shutil.copyfile(image, captures / f"{language}-{theme}-{image.name}")
    print(f"Verified tracker removal, undo and redo, search isolation, filtered promotion and restart ({language}, {theme}).")


def check_duplicates(application, work, language, theme, captures, disposable_clipboard):
    original = prepare(work)
    configure_editor(work, language, theme)
    current = "HTTPS://ATLAS.LOCALHOST:443/demo-north/announce?key=demo-alpha"
    south = "http://sur.localhost/a?key=demo-sur"
    other_key = "http://sur.localhost/a?key=demo-dos"
    river = "http://rio.localhost/demo-r"
    malformed = "sin-protocolo"
    fixed = "udp://cabo.localhost:6969/demo-c"
    source = [current, "", south, malformed, "HTTP://SUR.LOCALHOST:80/a?key=demo-sur",
              other_key, river, "http://rio.localhost:80/demo-r"]
    # Both blank lines and the newline following the last surviving address stay intact.
    cleaned = ["", south, malformed, other_key, river, ""]
    expected = [URLS[0], south, fixed, other_key, river]
    case = {"source": source, "cleaned": cleaned, "bad": malformed, "fixed": fixed,
            "saved": expected, "existing": current}
    (work / "duplicates.json").write_text(json.dumps(case), encoding="utf-8")
    worker = Path(__file__).with_suffix(".ps1")
    options = ["-Duplicates", *(["-Capture"] if captures else []),
               *(["-DisposableClipboard"] if disposable_clipboard else [])]

    def check_uncommitted():
        for phase in ("cleaned", "applied"):
            checked = work / (phase + "-checked")
            if (work / phase).exists() and not checked.exists():
                check_session(work, original, URLS[:1])
                checked.touch()

    try:
        # Each input and geometry check has its own timeout. Allow the complete
        # route to run alongside other Windows release checks on the same host.
        run_desktop(application, work, worker, options, timeout=300, helpers=EDITOR_HELPERS, tick=check_uncommitted)
        check_session(work, original, expected)
        run_desktop(application, work, worker, [*options, "-Reopen"], timeout=80, helpers=EDITOR_HELPERS)
        check_session(work, original, expected)
    finally:
        if captures:
            captures.mkdir(parents=True, exist_ok=True)
            for artifact in (*work.glob("*.png"), *work.glob("bounds-*.json")):
                shutil.copyfile(artifact, captures / f"{language}-{theme}-{artifact.name}")
    print(f"Verified explicit duplicate removal, undo, correction and saved private tracker order ({language}, {theme}).")


def check_corrections(application, work, capture, primary_capture):
    original = prepare(work)
    addresses = [f"https://costa-{i:02}.localhost/announce" for i in range(1, 37)]
    # A blank line keeps the displayed line numbers distinct from tracker counts.
    lines = addresses.copy()
    lines.insert(3, "")
    invalid = 19
    duplicate = 32
    damaged = lines.copy()
    damaged[invalid] = "costa-sin-protocolo"
    damaged[duplicate] = lines[1]
    primary = addresses[31]
    case = {"lines": damaged, "invalid": invalid, "duplicate": duplicate, "correct": lines,
            "primary": primary, "saved": [primary, URLS[0], *(url for url in addresses if url != primary)]}
    (work / "corrections.json").write_text(json.dumps(case), encoding="utf-8")
    worker = Path(__file__).with_suffix(".ps1")
    options = ["-CorrectLines"]
    if capture:
        options.append("-Capture")
    if primary_capture:
        options.append("-CapturePrimary")

    def check_rejected_draft():
        if (work / "rejected").is_file() and not (work / "checked").exists():
            check_session(work, original, URLS[:1])
            (work / "checked").touch()

    try:
        run_desktop(application, work, worker, options, tick=check_rejected_draft, timeout=140)
    finally:
        for image, target in [("trackers.png", capture), ("primary.png", primary_capture)]:
            source = work / image
            if target and source.is_file():
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, target)
    check_session(work, original, case["saved"])
    run_desktop(application, work, worker, ["-CorrectLines", "-Reopen"], timeout=75)
    check_session(work, original, case["saved"])
    print("Corrected two off-screen lines in a 37-line draft and promoted a search result to primary. "
          "Restarting preserved all 37 saved trackers in order, both pause states and the other torrent.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument("--counts", action="store_true", help="sort reports with zero and omitted HTTP announce counts")
    scenario.add_argument("--failures", action="store_true", help="repair a same-origin tracker and watch real failures clear")
    scenario.add_argument("--retry", action="store_true", help="retry one failed tracker without contacting its healthy sibling")
    scenario.add_argument("--toolbar-layout", action="store_true", help="measure the painted tracker toolbar at regular and compact widths")
    parser.add_argument("--baseline", action="store_true", help="reproduce failure inspection before 0.77 or retry before 0.119")
    scenario.add_argument("--correct-lines", action="store_true", help="correct invalid entries in a long draft and reopen it")
    scenario.add_argument("--duplicates", action="store_true", help="remove equivalent URLs from a mixed draft and undo the edit")
    scenario.add_argument("--history", action="store_true", help="undo and redo draft tracker changes across windows")
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es", help="language for duplicate review or list history")
    parser.add_argument("--theme", choices=("light", "dark"), help="theme for list history, duplicate review, manual retry or toolbar (default checks both toolbar themes)")
    parser.add_argument("--capture-directory", type=Path, help="save tracker list history, duplicate reviews or toolbar measurements and captures")
    parser.add_argument("--disposable-clipboard", action="store_true",
                        help="paste the tracker draft with Windows line endings on a disposable runner; replaces its clipboard")
    parser.add_argument("--capture", type=Path, help="save the active editor with fictional tracker addresses")
    parser.add_argument("--capture-primary", type=Path, help="save the promoted tracker in the filtered editor")
    args = parser.parse_args()
    if args.baseline and not (args.failures or args.retry):
        parser.error("--baseline requires --failures or --retry")
    if args.disposable_clipboard and not args.duplicates:
        parser.error("--disposable-clipboard requires --duplicates")
    if args.capture_directory and not (args.history or args.duplicates or args.toolbar_layout):
        parser.error("--capture-directory requires --history, --duplicates or --toolbar-layout")
    with tempfile.TemporaryDirectory(prefix="rusttorrent-trackers-") as directory:
        work = Path(directory)
        if args.toolbar_layout:
            started = time.monotonic()
            for theme in ((args.theme,) if args.theme else ("light", "dark")):
                check_retry(args.application.resolve(strict=True), work / theme, False, theme, None,
                            toolbar_layout=True, captures=args.capture_directory)
            print(f"Tracker toolbar checks took {time.monotonic() - started:.1f} seconds.")
            return
        if args.retry:
            check_retry(args.application.resolve(strict=True), work, args.baseline, args.theme or "light", args.capture)
            return
        if args.history:
            check_history(args.application.resolve(strict=True), work, args.language,
                          args.theme or ("dark" if args.language == "es" else "light"), args.capture_directory)
            return
        if args.duplicates:
            check_duplicates(args.application.resolve(strict=True), work, args.language,
                             args.theme or ("dark" if args.language == "es" else "light"),
                             args.capture_directory, args.disposable_clipboard)
            return
        if args.failures:
            check_failures(args.application.resolve(strict=True), work, args.baseline, args.capture)
            return
        if args.correct_lines:
            check_corrections(args.application.resolve(strict=True), work, args.capture, args.capture_primary)
            return
        if args.counts:
            check_counts(args.application.resolve(strict=True), work)
            return
        original = prepare(work)
        previous = None

        def check_progress():
            nonlocal previous
            if (work / "phase").is_file():
                current = (work / "phase").read_text(encoding="utf-8")
                if current and current != previous:
                    print(current, flush=True)
                    previous = current
            if (work / "cancelled").is_file() and not (work / "checked").exists():
                check_session(work, original, URLS[:1])
                (work / "checked").touch()

        options = ["-Capture"] if args.capture else []
        run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                    options, tick=check_progress, timeout=140)
        if not (work / "checked").exists():
            raise RuntimeError("Cancellation was not verified")
        check_session(work, original, (URLS[0], URLS[2], URLS[1]))
        if args.capture:
            shutil.copyfile(work / "trackers.png", args.capture)
    print("Verified bulk tracker entry, cancellation, redaction, editor navigation, and saved order "
          "after reopening. Both transfers remained paused and the other transfer kept its original tracker.")


if __name__ == "__main__":
    main()
