"""Check embedded language choices across episodes in the native Windows player."""

import argparse
import json
from pathlib import Path
import shutil
import struct
import tempfile
from typing import NamedTuple
import zlib

from smoke_windows_desktop import run_desktop
from smoke_windows_playlist import write_playlist


SERIES = "Cuaderno de costa"
OTHER = "Cartas del canal"
EPISODES = ["01 - Mareas.mkv", "02 - Corrientes.mkv", "03 - Bajamar.mkv"]


class TrackPair(NamedTuple):
    language: str
    audio: str
    subtitle: str
    colour: str
    line: str
    default: bool = False


CAPTIONS = {
    "eng": TrackPair("eng", "Harbour voices", "Harbour captions", "#ff44dd", "The tide is rising.", True),
    "spa": TrackPair("spa", "Voces del puerto", "Cartelas del puerto", "#55ff66", "La marea sube despacio."),
    "fra": TrackPair("fra", "Voix du port", "Cartons du port", "#ff9944", "La marée monte."),
}


def element(tag, value):
    """Encode a single element in this fixed Matroska fixture."""
    if isinstance(value, int):
        value = value.to_bytes(max(1, (value.bit_length() + 7) // 8), "big")
    elif isinstance(value, str):
        value = value.encode()
    width = 1
    while len(value) >= (1 << (7 * width)) - 1:
        width += 1
    length = (len(value) | (1 << (7 * width))).to_bytes(width, "big")
    return bytes.fromhex(tag) + length + value


def picture(width, height, rgb=(20, 39, 55), *, compress_level=-1):
    def png_chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data)))

    # A blue-grey view of the water leaves the subtitle colours identifiable.
    pixels = bytearray()
    for y in range(height):
        pixels.append(0)
        shade = y * 22 // height
        pixels.extend(bytes(channel + shade for channel in rgb) * width)
    return (b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + png_chunk(b"IDAT", zlib.compress(pixels, compress_level)) + png_chunk(b"IEND", b""))


def episode(language_order, first_id, seconds=110, *, chapters=(), editions=b"", frame_at=None):
    """A decodable local episode with explicit container languages, IDs and defaults."""
    e = element
    width, height = 320, 180
    header = e("1A45DFA3", e("4286", 1) + e("42F7", 1) + e("42F2", 4) + e("42F3", 8)
               + e("4282", "matroska") + e("4287", 4) + e("4285", 2))
    info = e("1549A966", e("2AD7B1", 1_000_000) + e("4489", struct.pack(">d", seconds * 1000))
             + e("4D80", "RustTorrent tests") + e("5741", "RustTorrent tests"))

    def track(number, kind, language, name, codec, settings, default):
        return e("AE", e("D7", number) + e("73C5", number) + e("83", kind) + e("88", int(default))
                 + e("22B59C", language) + e("536E", name) + e("86", codec) + settings)

    bitmap = struct.pack("<IiiHH4sIiiII", 40, width, height, 1, 24, b"MPNG", width * height * 3, 0, 0, 0, 0)
    tracks = track(1, 1, "und", "Costa", "V_MS/VFW/FOURCC",
                   e("63A2", bitmap) + e("E0", e("B0", width) + e("BA", height)), True)
    pairs = [CAPTIONS[p] if isinstance(p, str) else p for p in language_order]
    ids = [(first_id + 2 * i, first_id + 2 * i + 1, pair) for i, pair in enumerate(pairs)]
    for audio, subtitle, pair in ids:
        tracks += track(audio, 2, pair.language, pair.audio, "A_PCM/INT/LIT",
                        e("E1", e("B5", struct.pack(">d", 8000)) + e("9F", 1) + e("6264", 8)), pair.default)
        tracks += track(subtitle, 17, pair.language, pair.subtitle, "S_TEXT/UTF8", b"", pair.default)

    # Every second is a seekable keyframe and a new caption. Selection during
    # playback therefore produces a visible cue without seeking to its start.
    def block(number, millis, payload, flags=0):
        return bytes((0x80 | number,)) + struct.pack(">hB", millis, flags) + payload

    frame = picture(width, height)
    prefix = info + e("1654AE6B", tracks)
    if chapters:
        atoms = b"".join(
            e("B6", e("73C4", index) + e("91", start * 1_000_000)
              + e("80", e("85", name) + e("437C", "spa")))
            for index, (start, name) in enumerate(chapters, 1)
        )
        editions = e("45B9", e("45BC", 1) + atoms)
    if editions:
        prefix += e("1043A770", editions)
    clusters = bytearray()
    cluster_offsets = []
    for second in range(seconds):
        if editions:
            cluster_offsets.append(len(clusters))
        data = e("E7", second * 1000) + e("A3", block(1, 0, frame_at(second) if frame_at else frame, 0x80))
        for _, subtitle, pair in ids:
            cue = f'<font color="{pair.colour}">{pair.line}</font>'.encode()
            data += e("A0", e("A1", block(subtitle, 0, cue)) + e("9B", 1000))
        for millis in range(0, 1000, 250):
            for audio, _, _ in ids:
                data += e("A3", block(audio, millis, b"\x80" * 2000, 0x80))
        clusters += e("1F43B675", data)
    if cluster_offsets:
        def cue_table(first_cluster):
            # Constant-width offsets make the table's size independent of its location.
            return e("1C53BB6B", b"".join(
                e("BB", e("B3", second * 1000) +
                  e("B7", e("F7", 1) + e("F1", (first_cluster + offset).to_bytes(8, "big"))))
                for second, offset in enumerate(cluster_offsets)
            ))
        # The player must be able to find a verified chapter beyond a missing middle cluster.
        prefix += cue_table(len(prefix) + len(cue_table(0)))
    return header + e("18538067", prefix + clusters)


def role_episodes():
    original = TrackPair("spa", "Sonido de sala", "Rótulos - Forced", "#ff44dd", "MUELLE NORTE", True)
    described = TrackPair("spa", "Narración - Audio-Description", "Ambiente - Forced SDH",
                          "#55ff66", "[Suenan las sirenas]")
    # Change both IDs and wording. A title or an ordinal saved verbatim cannot select B.
    yield episode((original, described), 2)
    yield episode((described._replace(audio="Voz guía - Audio description", subtitle="Sonidos - SDH / Forced"),
                   original._replace(audio="Mezcla original", subtitle="Lugares - Forced")), 11)
    yield episode((original._replace(audio="Diálogo del muelle", subtitle="Carteles - Forced"),), 21)


def many_track_episode():
    tracks = [
        ("eng", "Harbour master", "Harbour captions"), ("fra", "Quart du port", "Journal du quai"),
        ("deu", "Hafenwache", "Hafenchronik"), ("nld", "Mar del Norte", "Canales del norte"),
        ("ita", "Faro di ponente", "Diario del molo"), ("por", "Guarda do cais", "Livro de bordo"),
        ("swe", "Hamnens vakt", "Hamnboken"), ("fin", "Satamavahti", "Sataman päiväkirja"),
        ("jpn", "Minato", "Kiroku"), ("kor", "Hanggu", "Girok"),
        ("spa", "Radio de cabina", "Guardia de cabina"), ("spa", "Radio del faro", "Guardia del faro"),
    ]
    pairs = [TrackPair(code, audio, subtitle, "#55ff66" if subtitle == "Guardia del faro" else "#ff44dd",
                       subtitle, i == 0) for i, (code, audio, subtitle) in enumerate(tracks)]
    return episode(pairs, 2, seconds=90)


def prepare(work, roles=False, many=False, theme=None, windowed_controls=False, replay=False):
    profile = work / "profile"
    session = profile / "session"
    session.mkdir(parents=True)
    rows = {}
    if replay:
        # A new decoded frame changes the blue channel every second. Both
        # episodes have identical track IDs, so a leaked selection is visible.
        frames = [picture(320, 180, (20, 39, blue)) for blue in (55, 145)]
        video = episode(("eng", "spa"), 2, seconds=13, frame_at=lambda sec: frames[sec % 2])
        other = episode(("eng", "spa"), 2, seconds=60)
        torrents = [(SERIES, [(EPISODES[0], video), (EPISODES[1], other)])]
    elif windowed_controls:
        caption = CAPTIONS["spa"]._replace(default=True, line="Guardia del faro")
        frames = [picture(320, 180, (20, 39, blue)) for blue in (55, 95)]
        video = episode((caption,), 2, seconds=180, frame_at=lambda sec: frames[sec % 2])
        torrents = [(SERIES, [(EPISODES[0], video)])]
    elif many:
        torrents = [(SERIES, [(EPISODES[0], many_track_episode())])]
    else:
        episodes = list(role_episodes()) if roles else [
            episode(("eng", "spa"), 2), episode(("spa", "eng"), 9), episode(("fra",), 16)
        ]
        torrents = [(SERIES, list(zip(EPISODES, episodes))), (OTHER, [(EPISODES[1], episodes[1])])]
    for title, files in torrents:
        digest = write_playlist(work, files, title)
        shutil.copyfile(work / "Season.torrent", session / f"{digest}.torrent")
        rows[str(len(rows))] = {"info_hash": digest, "output_folder": str(profile / "downloads" / digest),
                                "is_paused": False, "trackers": []}
    (session / "session.json").write_text(json.dumps({"torrents": rows}), encoding="utf-8")
    view = {"close_to_tray": False, "desktop_notifications": False}
    if theme:
        view["theme"] = theme
    (profile / "library-view.json").write_text(json.dumps(view), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--roles", action="store_true", help="test same-language audio and subtitle roles")
    mode.add_argument("--replay", action="store_true", help="verify track selections and timing after natural end and replay")
    mode.add_argument("--sync-panel", action="store_true", help="check unobstructed subtitles, timing controls and focus in both native players")
    mode.add_argument("--many-tracks", action="store_true", help="search and switch among twelve embedded audio and twelve subtitle tracks")
    mode.add_argument("--windowed-controls", action="store_true", help="check idle player controls and decoded subtitle pixels in both windowed players")
    parser.add_argument("--theme", choices=("dark", "light"), help="set the theme in the disposable library")
    parser.add_argument("--capture", type=Path, help="save the native track menu and any decoded subtitle frames")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-track-languages-") as directory:
        work = Path(directory)
        prepare(work, args.roles, args.many_tracks, args.theme, args.windowed_controls, args.replay)
        last = None
        reported_metrics = 0

        def progress():
            nonlocal last, reported_metrics
            marker = work / "step.txt"
            if marker.exists():
                phase = marker.read_text(encoding="utf-8-sig").strip()
                if phase and phase != last:
                    print(phase, flush=True)
                    last = phase
            metrics = work / "controls.jsonl"
            if (args.windowed_controls or args.sync_panel) and metrics.is_file():
                lines = metrics.read_text(encoding="utf-8-sig").splitlines()
                for line in lines[reported_metrics:]:
                    if not line.endswith("}"):
                        break
                    measurement = json.loads(line)
                    if args.sync_panel:
                        print(f"{measurement['view']} {measurement['width']}x{measurement['height']}, "
                              f"{measurement['visible']} / {measurement['green']} caption pixels visible, "
                              f"baselines {measurement['audio']['baselines']} and {measurement['subtitles']['baselines']}",
                              flush=True)
                    else:
                        print(f"{measurement['view']} {measurement['state']}: {measurement['width']}x{measurement['height']}, "
                              f"header {measurement['headerInk']}, footer {measurement['footerInk']}, "
                              f"peak subtitle green {measurement['peakGreen']}, {measurement['elapsedMs']} ms", flush=True)
                    reported_metrics += 1

        options = (["-Capture"] if args.capture else []) + (["-Roles"] if args.roles else [])
        helpers = ("smoke_windows_transport.ps1",)
        if args.replay or args.sync_panel:
            helpers += ("smoke_windows_replay.ps1",)
            if args.sync_panel:
                options.append("-SyncPanel")
                helpers += ("smoke_windows_windowed_controls.ps1", "smoke_windows_sync_panel.ps1")
            else:
                options.append("-Replay")
        elif args.many_tracks:
            options.append("-ManyTracks")
            helpers += ("smoke_windows_many_tracks.ps1", "smoke_windows_transfer_rows.ps1")
        elif args.windowed_controls:
            options.append("-WindowedControls")
            helpers += ("smoke_windows_windowed_controls.ps1",)
        try:
            run_desktop(args.application.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                        options, tick=progress, timeout=370, helpers=helpers)
            if args.capture and not (work / "tracks.png").is_file():
                raise RuntimeError("The requested native player capture is missing")
        finally:
            if args.capture:
                args.capture.parent.mkdir(parents=True, exist_ok=True)
                for image in work.glob("tracks*.png"):
                    suffix = image.stem.removeprefix("tracks")
                    shutil.copyfile(image, args.capture.with_name(args.capture.stem + suffix + args.capture.suffix))
                errors = work / "idle-problems.txt"
                if errors.is_file():
                    shutil.copyfile(errors, args.capture.with_suffix(".txt"))
                metrics = work / "controls.jsonl"
                if metrics.is_file():
                    shutil.copyfile(metrics, args.capture.with_suffix(".jsonl"))
    if args.sync_panel:
        print("Verified caption pixels, delay adjustments and resets, control alignment and focus after dismissal.")
    elif args.replay:
        print("Verified replay from the beginning, changing video frames, rendered subtitles, selected audio, "
              "audio and subtitle offsets, and independent defaults for the next episode.")
    elif args.windowed_controls:
        print("Verified idle windowed video, unobstructed subtitles, keyboard and pointer recovery, pause, statistics and track menus.")
    elif args.many_tracks:
        print("Verified a 24-track MKV with named audio choices, two colours of rendered subtitles, pause, search and keyboard navigation.")
    elif args.roles:
        print("Verified reordered same-language track roles, rendered captions, pause, fallback and process restart.")
    else:
        print("Verified reordered embedded audio and rendered subtitles, fallback, opt-out and per-torrent scope across a restart.")


if __name__ == "__main__":
    main()
