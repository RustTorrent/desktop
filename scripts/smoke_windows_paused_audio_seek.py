"""Check a paused seek into a missing WAV range with no peer or tracker."""
import argparse
import io
import json
from pathlib import Path
import shutil
import tempfile
import wave

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist


def run(application, capture):
    piece = 65_536
    sample_rate = 48_000
    bytes_per_second = sample_rate * 4
    stream = io.BytesIO()
    with wave.open(stream, "wb") as recording:
        recording.setparams((2, 2, sample_rate, 0, "NONE", "not compressed"))
        recording.writeframes(b"\x04\x00\x04\x00" * (sample_rate * 72))
    body = stream.getvalue()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-paused-audio-") as temp:
        work = Path(temp)
        name = "Lectura de mareas.wav"
        digest = write_playlist(work, [(name, body)], "Archivo de sonido", piece)
        profile = work / "profile"
        folder = profile / "downloads" / digest
        # The first eighteen seconds and the end are verified on disk. The
        # middle of the sparse file contains zeros instead of the original PCM.
        first = (44 + bytes_per_second * 18) // piece * piece
        end = (44 + bytes_per_second * 64) // piece * piece
        with (folder / name).open("wb") as partial:
            partial.write(body[:first])
            partial.seek(end)
            partial.write(body[end:])
        count = (len(body) + piece - 1) // piece
        (work / "verified.txt").write_text(f"{count - (end - first) // piece} de {count} piezas verificadas", encoding="utf-8")
        session = profile / "session"
        session.mkdir()
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        row = {"info_hash": digest, "output_folder": str(folder), "is_paused": True, "trackers": []}
        (session / "session.json").write_text(json.dumps({"torrents": {"0": row}}), encoding="utf-8")
        (profile / "library-view.json").write_text('{"close_to_tray":false}', encoding="utf-8")
        (profile / "reproductor.json").write_text('{"speed":1,"volume":0,"muted":true,"files":[]}', encoding="utf-8")
        try:
            run_desktop(application, work, Path(__file__).with_suffix(".ps1"),
                        helpers=("smoke_windows_transport.ps1", "smoke_windows_player_storage.ps1"), timeout=160)
        finally:
            if capture:
                capture.parent.mkdir(parents=True, exist_ok=True)
                for src in ("waiting", "compact", "returned", "compact-returned", "failure"):
                    target = capture if src == "waiting" else capture.with_suffix(f".{src}.png")
                    if (work / f"{src}.png").is_file():
                        shutil.copyfile(work / f"{src}.png", target)
        row = json.loads((session / "session.json").read_text(encoding="utf-8"))["torrents"]["0"]
        with (folder / name).open("rb") as result:
            result.seek(first)
            assert result.read(end - first) == bytes(end - first)
        assert row["is_paused"], "Returning to verified audio resumed the torrent"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    parser.add_argument("--capture", type=Path)
    args = parser.parse_args()
    run(args.application.resolve(strict=True), args.capture)
    print("A paused audio seek offered recovery at 0:48 and returned to the verified cursor without resuming the torrent.")
