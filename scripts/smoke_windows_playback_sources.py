"""Check which of two real loopback peers announces the piece behind a blocked video read."""

import argparse
from contextlib import ExitStack
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import tempfile
import threading

from smoke_seek_fixture import Fixture, LocalServer, PIECE, Seed, Tracker
from smoke_windows_desktop import run_desktop
from smoke_windows_seek import restore_transfer, verified_on_disk


class AnnouncingPeer(Seed):
    def message(self, kind, body):
        if kind != 5:
            return super().message(kind, body)
        fixture = self.server.fixture
        # Complete the handshake immediately, then let the UI observe unknown,
        # known absent and finally an exact HAVE on this same connection.
        for event in (fixture.inventory, fixture.offer, fixture.gate):
            while not event.wait(0.5):
                if fixture.finished.is_set():
                    return
                self.request.sendall(bytes(4))
            if event is fixture.inventory:
                super().message(5, bytes(len(body)))
            elif event is fixture.offer:
                super().message(4, struct.pack("!I", fixture.pending_piece))
        for index in sorted(fixture.advertised - {fixture.pending_piece}):
            super().message(4, struct.pack("!I", index))


class ElsewherePeer(Seed):
    def handle(self):
        fixture = self.server.fixture
        self.request.settimeout(15)
        try:
            hello = self.rfile.read(68)
            if len(hello) != 68 or hello[:20] != b"\x13BitTorrent protocol" or hello[28:48] != fixture.digest:
                return
            self.request.sendall(hello[:20] + bytes(8) + fixture.digest + b"-RT0002-qa0123456789")
            bits = bytearray((fixture.count + 7) // 8)
            for index in fixture.initial:
                bits[index // 8] |= 0x80 >> (index % 8)
            self.message(5, bits)
            while not fixture.finished.wait(1):
                self.request.sendall(bytes(4))
        except (ConnectionError, TimeoutError):
            return


class SourceTracker(Tracker):
    def announce(self, fixture):
        reply = super().announce(fixture)
        reply[b"peers"] += socket.inet_aton("127.0.0.1") + struct.pack("!H", fixture.elsewhere_port)
        return reply


class EmptyTracker(Tracker):
    def announce(self, fixture):
        return {b"interval": 30, b"complete": 0, b"incomplete": 0, b"peers": b""}


def case_labels(language, count, missing):
    catalog = {}
    if language != "es":
        locales = Path(__file__).resolve().parents[1] / "src-tauri" / "locales"
        for group in ("player", "guide", "desktop"):
            rows = (locales / f"{group}.{language}.tsv").read_text(encoding="utf-8-sig").splitlines()
            catalog.update(row.split("\t", 1) for row in rows if "\t" in row)

    def tr(key):
        return catalog[key] if language != "es" else key

    def pattern(key, field):
        before, after = tr(key).split("{0}")
        return "^" + re.escape(before) + field + re.escape(after) + "$"

    return {
        "waiting": tr("Esperando piezas del torrent"), "unavailable": tr("Ningún par ha anunciado la pieza pendiente."),
        "offered": tr("Un par anuncia esta pieza."), "unknown": tr("Esperando información de los pares conectados."),
        "action": tr("Ver pares"), "viewTrackers": tr("Ver trackers"),
        "editTrackers": tr("Editar trackers…"), "noPeers": tr("Aún no hay pares conectados."),
        "position": tr("Posición de reproducción"), "seek": tr("Salto a {0}").format("0:48"),
        "backPattern": pattern("Volver a {0}", r"\d+:\d\d"),
        "clockPattern": pattern("Ir a un momento (Ctrl+G) · {0}", r"\d+:\d\d"),
        "bytePattern": pattern("Lectura pendiente en el byte {0} del archivo.", r"(\d+)"),
        "all": tr("Todas"), "pieces": tr("Piezas"), "files": tr("Archivos"), "completed": tr("Completadas"),
        "fileSearch": tr("Buscar en el torrent"), "peerSearch": tr("Buscar un par"), "play": tr("Reproducir"),
        "verified": tr("{0} de {1} piezas verificadas").format(count - missing, count),
        "coverage": tr("{0} de {1} piezas pendientes anunciadas").format(1, missing),
        "address": tr("Dirección"), "peers": tr("Pares"), "pieceTitle": tr("Pieza {0}"),
        "sortPiece": tr("Ordenar por {0}").format(tr("Esta pieza")),
        "pieceColumn": tr("Esta pieza"), "yes": tr("Anunciada"), "no": tr("No anunciada"), "noData": tr("Sin datos"),
        "only": tr("Solo quienes la anuncian"), "backToPeers": tr("Volver a la lista de pares"),
        "localPiece": tr("La pieza ya está verificada en este equipo."),
        "pauseSpace": tr("Pausar (Espacio)"), "playSpace": tr("Reproducir (Espacio)"),
        "picture": tr("Imagen"), "surface": tr("Superficie de vídeo"),
        "stats": tr("Estadísticas de reproducción"), "closeStats": tr("Cerrar estadísticas"),
        "read": tr("Lectura pendiente"), "playbackPiece": tr("Pieza de reproducción"), "showFile": tr("Ver archivo en la biblioteca"),
        "waitingSeconds": tr("Esperando · {0} s").format("*"),
    }


def verify(app, work, capture, language="es", opening=False):
    with Fixture(work, initial_seconds=0 if opening else 22, seed_handler=AnnouncingPeer, nested_video=True) as fixture, ExitStack() as cleanup:
        restore_transfer(fixture)
        fixture.tracker.RequestHandlerClass = EmptyTracker if opening else SourceTracker
        if not opening:
            fixture.initial = (set(range(fixture.count)) - fixture.missing) | {max(fixture.missing) - 2}
            fixture.advertised = set(range(fixture.count)) - {max(fixture.missing)}
            fixture.offer = threading.Event()
            fixture.inventory = threading.Event()
            fixture.finished = threading.Event()
            fixture.pending_piece = None
            elsewhere = cleanup.enter_context(LocalServer(("127.0.0.1", 0), ElsewherePeer))
            elsewhere.fixture = fixture
            fixture.elsewhere_port = elsewhere.server_address[1]
            threading.Thread(target=elsewhere.serve_forever, daemon=True).start()
            cleanup.callback(elsewhere.shutdown)
            cleanup.callback(fixture.finished.set)
        theme = "light" if language == "fr" else "dark"
        for name, value in (("language", language), ("native-updates", {"check": False, "install": False}),
                            ("library-view", {"theme": theme, "close_to_tray": False, "desktop_notifications": False})):
            (fixture.profile / f"{name}.json").write_text(json.dumps(value), encoding="utf-8")
        case = {"port": fixture.seed.server_address[1], "trackerPort": fixture.tracker.server_address[1],
                "fileOffset": fixture.media_offset, "pieceBytes": PIECE,
                "labels": case_labels(language, fixture.count, len(fixture.missing))}
        if not opening:
            case["elsewherePort"] = fixture.elsewhere_port
        (work / "case.json").write_text(json.dumps(case), encoding="utf-8")

        def advance():
            if (work / "send-inventory").exists():
                fixture.inventory.set()
            offset_file = work / "pending-byte"
            if not fixture.offer.is_set() and offset_file.exists():
                offset = offset_file.read_text(encoding="ascii").strip()
                if not offset:
                    return
                index = (fixture.media_offset + int(offset)) // PIECE
                if index in fixture.initial or index not in fixture.missing or index not in fixture.advertised:
                    raise RuntimeError(f"Player waited at unexpected torrent piece {index} for byte {offset}")
                fixture.pending_piece = index
                fixture.offer.set()
            if not fixture.gate.is_set() and fixture.sent_bytes:
                raise AssertionError("The peer sent payload before the inspector observed the HAVE.")
            if (work / "allow-data").exists():
                fixture.release()

        worker = Path(__file__).with_suffix(".ps1")
        try:
            options = (["-Capture"] if capture else []) + (["-Opening"] if opening else [])
            run_desktop(app, work, worker, options, tick=None if opening else advance, timeout=220,
                        helpers=("smoke_windows_transport.ps1", "smoke_windows_player_storage.ps1"))
        finally:
            if capture:
                capture.mkdir(parents=True, exist_ok=True)
                for path in work.glob("*.png"):
                    shutil.copyfile(path, capture / path.name)
        if opening:
            if not fixture.announced.is_set() or fixture.connected.is_set() or fixture.sent_bytes:
                raise AssertionError("Expected a real tracker reply and no peer connection during the opening read.")
            print("The player opened the transfer’s tracker while waiting for its first picture with no peers.")
            return
        if not fixture.gate.is_set() or fixture.pending_piece not in verified_on_disk(fixture, fixture.served_pieces):
            raise AssertionError("The requested piece never reached verified local storage.")
        print(f"The paused seek regained its verified frame. Only 127.0.0.1:{case['port']} announced piece "
              f"{fixture.pending_piece + 1} before delivery. The other peer announced missing pieces elsewhere.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en", "fr"), default="es")
    parser.add_argument("--capture-directory", type=Path)
    parser.add_argument("--opening", action="store_true", help="hold the first video piece with no peers")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-playback-sources-") as directory:
        verify(args.application.resolve(strict=True), Path(directory), args.capture_directory, args.language, args.opening)
