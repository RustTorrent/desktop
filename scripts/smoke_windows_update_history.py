"""Read saved release notes across a failed catalogue check and a real Windows restart."""

import argparse
from datetime import datetime, timedelta
import json
from pathlib import Path
import shutil
import socketserver
import tempfile
import threading
import time

from smoke_windows_desktop import run_desktop


LABELS = {
    "settings": "Ajustes", "updates": "Actualizaciones", "detach": "Separar diálogo en una ventana", "search": "Buscar un ajuste",
    "installed": "Versión instalada", "check": "Buscar actualización", "cancel": "Cancelar",
    "save": "Guardar", "checking": "Consultando versiones…", "saved": "Notas guardadas de la versión {0}",
    "stamp": "Consultado el {0} a las {1}", "more": "Ver las {0} notas", "less": "Ver menos notas",
    "failure": "No se pudo conectar con rusttorrent.com. Comprueba tu conexión y vuelve a intentarlo.",
    "latest": "Tienes la versión más reciente.", "available": "Versión {0} disponible",
    "signed": "Paquete firmado disponible para la versión {0}.", "install": "Instalar {0}",
    "github": "Ver versión en GitHub", "automaticInstall": "Instalar en segundo plano al dejar RustTorrent en la bandeja",
}
NOTES = {
    "en": [
        "Open the list of waiting documents without closing the current magnet link.",
        "Two local torrents with the same filename show their respective folders.",
        "The last file remains visible above the review window buttons.",
        "A detached editor retains the selected download folder.",
        "Read the transfer priority beside each selected file.",
        "Keeping downloaded files leaves their contents in the destination folder.",
        "A cancelled review stays closed when the library restarts.",
        "Use the arrow keys to return to the selected folder.",
    ],
    "es": [
        "Abre los documentos en espera sin cerrar el magnet que estás revisando.",
        "Dos torrents con el mismo nombre muestran sus respectivas carpetas.",
        "El último archivo queda a la vista por encima de los botones.",
        "La ventana separada conserva la carpeta de destino seleccionada.",
        "Consulta la prioridad de transferencia junto a cada archivo.",
        "Al conservar los archivos descargados, su contenido sigue en la carpeta de destino.",
        "Una revisión cancelada permanece cerrada al reiniciar la biblioteca.",
        "Usa las flechas para volver a la carpeta seleccionada.",
    ],
}


class OfflineProxy(socketserver.StreamRequestHandler):
    """Hold an HTTPS CONNECT until the UI has been inspected. Never connect upstream."""

    def handle(self):
        self.request.settimeout(3)
        first = self.rfile.readline(1024).split()
        phase = self.server.work / "active-check"
        attempt = phase.read_text(encoding="ascii") if phase.exists() else ""
        valid = len(first) == 3 and first[0] == b"CONNECT" and first[2] == b"HTTP/1.1"
        catalogue = valid and first[1].lower() == b"rusttorrent.com:443"
        # The endpoint of a configured signing channel may be private.
        self.server.requests.append((attempt, valid, catalogue))
        for _ in range(48):
            if self.rfile.readline(4096) in (b"\r\n", b"\n", b""):
                break
        if attempt in {"1", "2"}:
            if catalogue:
                (self.server.work / f"request-{attempt}").touch()
            deadline = time.monotonic() + 11
            while not (self.server.work / f"disconnect-{attempt}").exists() and time.monotonic() < deadline:
                time.sleep(.04)
        self.wfile.write(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")


def prepare(work, language, theme, port):
    # A fixed minute within local daytime makes it possible to check the rendered time.
    prior = (datetime.now() - timedelta(days=2)).replace(hour=11, minute=37, second=0, microsecond=0)
    versions = {"en": "19.4.1", "es": "19.4.2"}
    other = "en" if language == "es" else "es"
    expected = {}
    for folder, locales in (("profile", (language, other)), ("other-only", (other,))):
        profile = work / folder
        profile.mkdir()
        write_json(profile / "language.json", language)
        write_json(profile / "library-view.json", {"theme": theme, "close_to_tray": False, "desktop_notifications": False})
        write_json(profile / "native-updates.json", {"check": False, "install": False})
        for locale in locales:
            edition = {"platform": "Windows x64", "version": versions[locale], "channel": "stable", "notes": NOTES[locale]}
            cache = profile / f"release-catalogue-{locale}.json"
            write_json(cache, {"schema": 1, "language": locale, "checked_at": int(prior.timestamp()), "edition": edition})
            expected[cache] = cache.read_bytes()
    labels = LABELS
    if language != "es":
        path = Path(__file__).resolve().parents[1] / "src-tauri" / "locales" / f"desktop.{language}.tsv"
        translations = dict(line.split("\t", 1) for line in path.read_text(encoding="utf-8-sig").splitlines() if "\t" in line)
        labels = {key: translations[value] for key, value in labels.items()}
    write_json(work / "case.json", {"labels": labels, "notes": NOTES[language], "otherNotes": NOTES[other],
                                    "version": versions[language], "otherVersion": versions[other],
                                    "year": str(prior.year), "clock": prior.strftime("%H:%M"),
                                    "proxy": f"http://127.0.0.1:{port}"})
    return expected


def run(application, language, theme, captures):
    with tempfile.TemporaryDirectory(prefix="rusttorrent-release-notes-") as tmp, socketserver.ThreadingTCPServer(("127.0.0.1", 0), OfflineProxy) as proxy:
        work = proxy.work = Path(tmp)
        proxy.requests = []
        expected = prepare(work, language, theme, proxy.server_address[1])
        thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        thread.start()
        last = ""

        def progress():
            nonlocal last
            phase = work / "phase"
            if phase.is_file():
                current = phase.read_text(encoding="utf-8-sig")
                if current and current != last:
                    print(f"{language}/{theme}: {current}", flush=True)
                    last = current
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"), tick=progress, timeout=160)
        finally:
            proxy.shutdown()
            thread.join()
            if captures:
                captures.mkdir(parents=True, exist_ok=True)
                for source in (*work.glob("*.png"), work / "bounds.json", work / "error.txt"):
                    if source.is_file():
                        shutil.copyfile(source, captures / f"{language}-{theme}-{source.name}")
        if any(not valid or phase not in {"1", "2"} for phase, valid, _ in proxy.requests):
            raise RuntimeError("A network request did not belong to an explicit update check")
        for phase in ("1", "2"):
            requests = [catalogue for which, _, catalogue in proxy.requests if which == phase]
            channels = int((work / f"channels-{phase}").read_text(encoding="ascii"))
            if len(requests) != channels or not any(requests):
                raise RuntimeError(f"Manual check {phase} did not reach all {channels} configured channels")
        for cache, content in expected.items():
            if cache.read_bytes() != content:
                raise RuntimeError(f"A failed check changed {cache.name}")
        if (work / "other-only" / f"release-catalogue-{language}.json").exists():
            raise RuntimeError("The failing first check wrote a localized edition")
        for profile in (work / "profile", work / "other-only"):
            log = (profile / "diagnostics/debug.log").read_text(encoding="utf-8-sig")
            if any(note in log for notes in NOTES.values() for note in notes):
                raise RuntimeError("Release note contents appeared in the private diagnostic log")
        print(f"Windows offline release notes passed ({language}/{theme}).", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--language", choices=("es", "en"))
    parser.add_argument("--theme", choices=("light", "dark"))
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    application = args.application.resolve(strict=True)
    for locale, theme in (("es", "dark"), ("en", "light")):
        if args.language is None or args.language == locale:
            run(application, locale, args.theme or theme, args.capture_directory)
