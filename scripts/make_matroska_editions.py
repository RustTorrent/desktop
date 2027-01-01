"""Build two cuts of the same Matroska movie for the packaged decoder test."""

import argparse
from pathlib import Path

from smoke_windows_track_languages import element, episode, picture


def chapter(uid, name, start, end):
    return element("B6", element("73C4", uid)
                   + element("91", start * 1_000_000_000) + element("92", end * 1_000_000_000)
                   + element("80", element("85", name) + element("437C", "eng")))


def edition(uid, ordered, default, chapters):
    return element("45B9", element("45BC", uid) + element("45DB", int(default))
                   + element("45DD", int(ordered)) + b"".join(chapters))


def movie():
    linear = edition(500, False, False, [chapter(501, "Linear red", 0, 6), chapter(502, "Linear blue", 6, 12)])
    cut = edition(600, True, True, [chapter(601, "First blue", 6, 10), chapter(602, "Then red", 0, 4)])
    red = picture(320, 180, (180, 25, 15))
    blue = picture(320, 180, (15, 27, 180))
    green = picture(320, 180, (15, 175, 22))
    frames = [red] * 6 + [blue] + [green] * 5
    return episode(("eng", "spa"), 9, seconds=12, editions=linear + cut,
                   frame_at=frames.__getitem__)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.write_bytes(movie())
