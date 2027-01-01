"""Regenerate the RGB references with python scripts/fixtures/matroska_frames.py [--ffmpeg PATH]."""

import argparse
import base64
from decimal import Decimal
import hashlib
from pathlib import Path
import re
import subprocess


CLIP = Path(__file__).with_name("color-bars-hevc.mkv")
REFERENCE = CLIP.with_suffix(".frames")
WIDTH, HEIGHT = 160, 96
COLUMNS = range(3, WIDTH, 5)
# On the native player the reference and captured profiles differ by about one
# RGB level per channel. Some source frames deliberately repeat the same bars.
MAX_RGB_ERROR = 3


def regenerate(ffmpeg):
    decoded = subprocess.run(
        [ffmpeg, "-hide_banner", "-nostdin", "-i", str(CLIP), "-map", "0:v:0", "-vf", "showinfo",
         "-fps_mode", "passthrough", "-pix_fmt", "rgb24", "-f", "rawvideo", "pipe:1"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    log = decoded.stderr.decode(errors="replace")
    if decoded.returncode:
        raise RuntimeError(log)
    times = [int(Decimal(seconds) * 1000) for seconds in
             re.findall(r"\bn:\s*\d+\s+pts:\s*\d+\s+pts_time:(\S+)", log)]
    frame_bytes = WIDTH * HEIGHT * 3
    if len(times) != 46 or sorted(set(times)) != times or len(decoded.stdout) != len(times) * frame_bytes:
        raise ValueError("Unexpected frame dimensions, count or timestamps from the HEVC fixture")
    lines = [hashlib.sha256(CLIP.read_bytes()).hexdigest()]
    for index, pts in enumerate(times):
        row = index * frame_bytes + (HEIGHT // 2) * WIDTH * 3
        profile = b"".join(decoded.stdout[row + x * 3:row + x * 3 + 3] for x in COLUMNS)
        lines.append(f"{pts} {base64.b64encode(profile).decode('ascii')}")
    REFERENCE.write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")


def read_reference(clip):
    digest, *rows = REFERENCE.read_text(encoding="ascii").splitlines()
    if hashlib.sha256(clip).hexdigest() != digest:
        raise ValueError("The RGB reference belongs to a different HEVC fixture")
    reference = {}
    for row in rows:
        pts, data = row.split()
        rgb = base64.b64decode(data, validate=True)
        if len(rgb) != len(COLUMNS) * 3:
            raise ValueError(f"Invalid RGB reference at {pts} ms")
        reference[int(pts)] = rgb
    return reference


def frame_at(reference, target):
    return max(pts for pts in reference if pts <= target)


def compare(reference, target, actual):
    expected = frame_at(reference, target)
    scores = {pts: sum(abs(a - b) for a, b in zip(actual, profile, strict=True)) / len(profile)
              for pts, profile in reference.items()}
    matching = sorted(pts for pts, error in scores.items() if error <= MAX_RGB_ERROR)
    return expected, matching, min(scores.values())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    regenerate(parser.parse_args().ffmpeg)
