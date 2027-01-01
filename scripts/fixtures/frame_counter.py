"""Build and verify RustTorrent's original frame-identification chart with FFmpeg."""

import argparse
from decimal import Decimal
from pathlib import Path
import re
import subprocess


CLIP = Path(__file__).with_name("frame-counter-hevc.mkv")
WIDTH, HEIGHT, RATE, COUNT = 160, 96, 12, 192
COLUMNS = tuple(range(4, WIDTH, 8))


def encoded_row(number):
    levels = [42, 83, 126, 171]
    for shift in range(7, -1, -1):
        bit = (number >> shift) & 1
        levels.extend((228, 25) if bit else (25, 228))
    return bytes(value for value in levels for _ in range(8))


def identify(levels):
    if len(levels) != 20 or not all(10 < b - a < 75 for a, b in zip(levels[:3], levels[1:4])):
        raise ValueError("Missing frame chart registration bars")
    number = 0
    for left, right in zip(levels[4::2], levels[5::2], strict=True):
        if min(left, right) > 60 or max(left, right) < 190:
            raise ValueError("Invalid complementary frame ID")
        number = number * 2 + (left > right)
    if number >= COUNT or number % 5 == 1:
        raise ValueError(f"Frame {number} is absent from the source")
    return number


def pts(number):
    return (number * 1000 + RATE // 2) // RATE


def frame_at(time_ms):
    return max(n for n in range(COUNT) if n % 5 != 1 and pts(n) <= time_ms)


def regenerate(ffmpeg):
    raw = bytearray()
    for n in range(COUNT):
        raw.extend(encoded_row(n) * 72)
        # The bottom quarter contains a moving texture so the verified growing
        # prefix and the trailing Cues occupy separate BitTorrent pieces.
        raw.extend((x * 17 + y * 31 + n * 11) % 200 + 20 for y in range(24) for x in range(WIDTH))
        raw.extend(bytes([128]) * (WIDTH * HEIGHT // 2))
    subprocess.run([ffmpeg, "-v", "error", "-y", "-nostdin", "-f", "rawvideo", "-video_size", "160x96",
                    "-pixel_format", "yuv420p", "-framerate", str(RATE), "-i", "pipe:0",
                    "-vf", r"select=not(eq(mod(n\,5)\,1))", "-fps_mode", "passthrough",
                    "-an", "-c:v", "libx265", "-threads", "1", "-crf", "23",
                    "-x265-params", "pools=none:frame-threads=1:keyint=18:min-keyint=18:"
                    "open-gop=0:bframes=3:b-adapt=0:scenecut=0:log-level=error",
                    "-map_metadata", "-1", "-write_crc32", "0", str(CLIP)], input=raw, check=True)
    # Match the plain HEVC VFR path exercised by the reported failure. The
    # generator uses square pixels and limited-range grayscale. FFmpeg also
    # writes nominal duration and display metadata for the raw input. Replace
    # those optional fields with same-size legal Void elements; all real seek
    # offsets, packet PTS and encoded pictures stay unchanged.
    movie = CLIP.read_bytes()
    for metadata in ("23e3838404f790d5", "54b28104", "55b08455b98101"):
        field = bytes.fromhex(metadata)
        if movie[:4096].count(field) != 1:
            raise ValueError(f"Unexpected FFmpeg track metadata: {metadata}")
        movie = movie.replace(field, bytes((0xec, 0x80 + len(field) - 2)) + bytes(len(field) - 2), 1)
    CLIP.write_bytes(movie)
    verify(ffmpeg)


def verify(ffmpeg):
    result = subprocess.run([ffmpeg, "-hide_banner", "-nostdin", "-copyts", "-i", str(CLIP),
                             "-vf", "showinfo", "-fps_mode", "passthrough", "-pix_fmt", "gray",
                             "-f", "rawvideo", "pipe:1"], capture_output=True, check=True)
    times = [int(Decimal(s) * 1000) for s in re.findall(r"\bpts_time:(\S+)", result.stderr.decode())]
    stride = WIDTH * HEIGHT
    ids = []
    for i in range(0, len(result.stdout), stride):
        ids.append(identify([result.stdout[i + 40 * WIDTH + x] for x in COLUMNS]))
    expected = [n for n in range(COUNT) if n % 5 != 1]
    if ids != expected or times != [pts(n) for n in ids] or len(result.stdout) != stride * len(times):
        raise ValueError("Decoded IDs or VFR presentation timestamps differ from the chart")
    print(f"FFmpeg independently identified all {len(ids)} pictures and presentation timestamps.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    (verify if args.verify else regenerate)(args.ffmpeg)
