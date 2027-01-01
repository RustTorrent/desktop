"""Recover a magnet from loopback sources and cancel its file preview without adding a transfer."""

import argparse
from contextlib import ExitStack
import hashlib
import http.server
import json
from pathlib import Path
import re
import shutil
import socket
import socketserver
import struct
import tempfile
import threading
from urllib.parse import parse_qs, urlencode, urlsplit

from smoke_linux_playback import bencode
from smoke_seek_fixture import LocalServer
from smoke_windows_desktop import run_desktop


NAME = "Estudio de metadatos"
FILENAME = "Cuaderno del taller.txt"
TRACKER_SECRET = "qa-private-tracker-text"
TRACKER_PATH = "/fixture-account-key/announce"


class MetadataPeer(socketserver.StreamRequestHandler):
    def handle(self):
        test = self.server.fixture
        self.request.settimeout(12)
        try:
            handshake = self.rfile.read(68)
            if (len(handshake) != 68 or handshake[:20] != b"\x13BitTorrent protocol"
                    or not handshake[25] & 16 or handshake[28:48] != test.digest):
                return
            if not test.accept_metadata.is_set():
                test.peer_unavailable.set()
                return
            flags = b"\0" * 5 + b"\x10\0\0"
            self.wfile.write(handshake[:20] + flags + test.digest + b"-RT0001-qa0123456789")

            def extension(kind, data):
                body = bytes((20, kind)) + data
                self.wfile.write(struct.pack("!I", len(body)) + body)

            extension(0, bencode({b"m": {b"ut_metadata": 4}, b"metadata_size": len(test.info)}))
            remote_id = None
            while prefix := self.rfile.read(4):
                size, = struct.unpack("!I", prefix)
                if size > 65536:
                    return
                frame = self.rfile.read(size)
                if frame[:2] == bytes((20, 0)):
                    ident = re.search(rb"11:ut_metadatai([0-9]+)e", frame[2:])
                    remote_id = int(ident[1]) if ident else None
                elif frame[:2] == bytes((20, 4)) and remote_id:
                    if b"8:msg_typei0e" not in frame or b"5:piecei0e" not in frame:
                        return
                    with test.request_lock:
                        test.request_count += 1
                    test.metadata_requested.set()
                    # UI Automation can take longer than the peer's read timeout on CI.
                    # Keep this socket alive until the window round trip is complete.
                    while not test.release_metadata.wait(2):
                        self.wfile.write(b"\0\0\0\0")
                    reply = bencode({b"msg_type": 1, b"piece": 0, b"total_size": len(test.info)})
                    extension(remote_id, reply + test.info)
                    test.metadata_sent.set()
                elif frame[:1] == b"\x06":
                    test.payload_requested.set()
                    return
        except (ConnectionError, TimeoutError, struct.error):
            return


class ImportTracker(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        test = self.server.fixture
        url = urlsplit(self.path)
        params = parse_qs(url.query, encoding="latin1")
        if params.get("info_hash") != [test.digest.decode("latin1")]:
            self.send_error(404)
            return
        if url.path == TRACKER_PATH + "9":
            test.denied.set()
            self.send_error(403, TRACKER_SECRET)
            return
        if url.path != TRACKER_PATH:
            self.send_error(404)
            return
        # A successful empty announce and a denied one can coexist at one origin.
        has_peer = test.offer_peer.is_set()
        peer = socket.inet_aton("127.0.0.1") + struct.pack("!H", test.seed.server_address[1]) if has_peer else b""
        body = bencode({b"interval": 2, b"complete": int(has_peer), b"incomplete": 0, b"peers": peer})
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass


class MagnetFixture:
    def __init__(self, cleanup, direct=False):
        self.info = bencode({b"name": NAME.encode(), b"piece length": 16384,
                             b"pieces": hashlib.sha1(b"metadata\n").digest(),
                             b"files": [{b"path": [FILENAME.encode()], b"length": 9}]})
        self.digest = hashlib.sha1(self.info).digest()
        self.offer_peer = threading.Event()
        self.denied = threading.Event()
        self.metadata_requested = threading.Event()
        self.release_metadata = threading.Event()
        self.request_lock = threading.Lock()
        self.request_count = 0
        self.metadata_sent = threading.Event()
        self.payload_requested = threading.Event()
        self.accept_metadata = threading.Event()
        self.peer_unavailable = threading.Event()
        self.seed = cleanup.enter_context(LocalServer(("127.0.0.1", 0), MetadataPeer))
        servers = [self.seed]
        if not direct:
            self.accept_metadata.set()
            self.tracker = cleanup.enter_context(LocalServer(("127.0.0.1", 0), ImportTracker))
            servers.append(self.tracker)
        for server in servers:
            server.fixture = self
            threading.Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
        cleanup.callback(self.release_metadata.set)


def scenario(app, parallel):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-magnet-retry-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        fixture = MagnetFixture(cleanup)
        profile = work / "profile"
        profile.mkdir()
        (profile / "language.json").write_text('"es"', encoding="utf-8")
        (profile / "native-updates.json").write_text('{"check":false,"install":false}', encoding="utf-8")
        label = "magnet:?xt=urn:btih:" + fixture.digest.hex() + "&" + urlencode({"dn": NAME})
        origin = "http://127.0.0.1:" + str(fixture.tracker.server_address[1])
        denied = origin + TRACKER_PATH + "9"
        trackers = [("tr", denied)]
        if parallel:
            trackers.append(("tr", origin + TRACKER_PATH))
        else:
            fixture.offer_peer.set()
            fixture.release_metadata.set()
        (work / "case.json").write_text(json.dumps({
            "base": label, "magnet": label + "&" + urlencode(trackers), "bad": denied,
            "name": NAME, "file": FILENAME, "secret": TRACKER_SECRET, "tracker_path": TRACKER_PATH, "origin": origin,
        }, ensure_ascii=False), encoding="utf-8-sig")

        def watch():
            if (work / "continue").exists():
                fixture.offer_peer.set()
            if fixture.metadata_requested.is_set() and not (work / "requested").exists():
                (work / "requested").touch()
            if (work / "release-metadata").exists():
                fixture.release_metadata.set()
            if fixture.metadata_sent.is_set() and not (work / "metadata").exists():
                (work / "metadata").touch()

        run_desktop(app, work, Path(__file__).with_suffix(".ps1"), options=["-KeepSearching"] if parallel else [],
                    tick=watch, timeout=100)
        if not fixture.denied.is_set() or not fixture.metadata_sent.is_set() or fixture.payload_requested.is_set():
            raise RuntimeError("The wire trace must contain a rejected announce, BEP 9 metadata and no requested payload")
        if parallel and fixture.request_count != 1:
            raise RuntimeError(f"Moving the search should preserve its one metadata request, saw {fixture.request_count}")
        session = profile / "session/session.json"
        if session.exists() and json.loads(session.read_text(encoding="utf-8-sig")).get("torrents"):
            raise RuntimeError("Cancelling the file preview unexpectedly registered a transfer")
        for log in (profile / "diagnostics").glob("*.log"):
            contents = log.read_text(encoding="utf-8-sig")
            if any(value in contents for value in (TRACKER_PATH, TRACKER_SECRET, fixture.digest.hex(), NAME, FILENAME)):
                raise RuntimeError("Private magnet details appeared in the diagnostic log")


def retry_labels(language):
    labels = {
        "view": ("Ver archivos", "View files", "Voir les fichiers"),
        "edit": ("Editar fuentes…", "Edit sources…", "Modifier les sources…"),
        "retry": ("Reintentar", "Retry", "Réessayer"), "cancel": ("Cancelar", "Cancel", "Annuler"),
        "detach": ("Separar diálogo en una ventana", "Open dialog in a separate window", "Détacher la boîte de dialogue"),
        "magnet": ("Añadir magnet", "Add magnet link", "Ajouter un lien magnet"), "add": ("Añadir", "Add", "Ajouter"),
        "select": ("Seleccionar {0}", "Select {0}", "Sélectionner {0}"),
        "library": ("Abrir torrent", "Open torrent", "Ouvrir un torrent"),
        "searching": ("Buscando los archivos del magnet…", "Retrieving magnet metadata…", "Recherche des fichiers du lien magnet…"),
        "exhausted": ("Ningún par ha enviado la lista de archivos.", "No peer sent the file list.", "Aucun pair n’a envoyé la liste des fichiers."),
    }
    index = ("es", "en", "fr").index(language)
    return {key: choices[index] for key, choices in labels.items()}


def direct_peer_retry(app, language, captures):
    detached = language != "es"
    theme = "dark" if language == "en" else "light"
    mode = "detached" if detached else "attached"
    with tempfile.TemporaryDirectory(prefix="rusttorrent-direct-magnet-") as directory, ExitStack() as cleanup:
        work = Path(directory)
        fixture = MagnetFixture(cleanup, direct=True)
        profile = work / "profile"
        profile.mkdir()
        for name, value in (("language", language), ("native-updates", {"check": False, "install": False}),
                            ("library-view", {"theme": theme, "close_to_tray": False,
                                              "desktop_notifications": False})):
            (profile / (name + ".json")).write_text(json.dumps(value), encoding="utf-8")
        peer = f"127.0.0.1:{fixture.seed.server_address[1]}"
        magnet = "magnet:?" + urlencode({"xt": "urn:btih:" + fixture.digest.hex(), "dn": NAME, "x.pe": peer},
                                          safe=":")
        (work / "case.json").write_text(json.dumps(dict(magnet=magnet, address=peer, hash=fixture.digest.hex(),
                                                         file=FILENAME, labels=retry_labels(language),
                                                         detached=detached, capture=bool(captures)),
                                                   ensure_ascii=False), encoding="utf-8-sig")

        def watch():
            if fixture.peer_unavailable.is_set() and not (work / "refused").exists():
                (work / "refused").touch()
            if (work / "enable-peer").exists() and not fixture.accept_metadata.is_set():
                fixture.accept_metadata.set()
                (work / "ready").touch()
            if fixture.metadata_requested.is_set() and not (work / "requested").exists():
                (work / "requested").touch()
            if (work / "allow-reply").exists():
                fixture.release_metadata.set()

        try:
            run_desktop(app, work, Path(__file__).with_name("smoke_windows_magnet.ps1"),
                        options=["-PeerRetry"], helpers=("smoke_windows_magnet_retry.ps1",), tick=watch, timeout=120)
        finally:
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for item in (*work.glob("retry-*.png"), *work.glob("retry-footer.json")):
                    shutil.copyfile(item, captures / f"{mode}-{language}-{item.name}")
        if (not fixture.peer_unavailable.is_set() or fixture.request_count != 1
                or not fixture.metadata_sent.is_set() or fixture.payload_requested.is_set()):
            raise RuntimeError("Expected one recovered metadata request to the same peer and no payload")
        session = profile / "session/session.json"
        if session.exists() and json.loads(session.read_text(encoding="utf-8-sig")).get("torrents"):
            raise RuntimeError("Cancelling the recovered preview registered a transfer")
        for log in (profile / "diagnostics").glob("*.log"):
            content = log.read_text(encoding="utf-8-sig")
            if any(value in content for value in (peer, fixture.digest.hex(), NAME, FILENAME, "magnet:?")):
                raise RuntimeError("A private magnet identifier appeared in the diagnostic log")
    print(f"Verified retry from the {mode} {language} review, BEP 9 file list and cancellation.", flush=True)


if __name__ == "__main__":
    command = argparse.ArgumentParser(description=__doc__)
    command.add_argument("application", type=Path)
    command.add_argument("--retry", action="store_true", help="retry the same exhausted explicit peer in both review windows")
    command.add_argument("--capture-directory", type=Path, help="keep the synthetic retry and preview screenshots")
    args = command.parse_args()
    executable = args.application.resolve(strict=True)
    if args.retry:
        for language in ("es", "en", "fr"):
            direct_peer_retry(executable, language, args.capture_directory)
        raise SystemExit()
    scenario(executable, False)
    print("Verified HTTP 403, editing the tracker with the magnet intact, BEP 9 file preview and cancellation.", flush=True)
    scenario(executable, True)
    print("Verified the same pending metadata request across detach, library use and dock, followed by file preview.")
