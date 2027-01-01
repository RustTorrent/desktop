"""Repeat the committed HEVC chart with a genuine seek index at the end of the movie."""

import struct

from smoke_windows_track_languages import element

CHART_PERIOD_MS = 6000


def elements(data):
    """Read the finite EBML elements from the fixed test fixture."""
    def integer(start, size):
        width = 1
        while width <= 8 and not data[start] & (0x80 >> (width - 1)):
            width += 1
        if width > 8 or start + width > len(data):
            raise ValueError("Invalid EBML header in the HEVC fixture")
        value = int.from_bytes(data[start:start + width], "big")
        return (value & ((1 << (7 * width)) - 1) if size else value), start + width

    offset = 0
    while offset < len(data):
        tag, offset = integer(offset, False)
        size, offset = integer(offset, True)
        if offset + size > len(data):
            raise ValueError("Truncated element in the HEVC fixture")
        yield f"{tag:X}", data[offset:offset + size]
        offset += size


def seek_head(info_at, tracks_at, cues_at):
    entries = (("1549A966", info_at), ("1654AE6B", tracks_at), ("1C53BB6B", cues_at))
    return element("114D9B74", b"".join(
        element("4DBB", element("53AB", bytes.fromhex(tag)) + element("53AC", offset.to_bytes(8, "big")))
        for tag, offset in entries))


def long_ebml_header(source, padding):
    tag, header = next(elements(source))
    original = element(tag, header)
    segment = source[len(original):]
    if tag != "1A45DFA3" or not source.startswith(original) or not segment.startswith(bytes.fromhex("18538067")):
        raise ValueError("The fixture must start with a finite EBML header followed by Segment")
    # All Matroska seek entries are relative to Segment. Preserve every byte of
    # Segment, including its original size field, index, packets and timestamps.
    return element(tag, header + element("EC", bytes(padding))) + segment


def partial_movie(source, repeats=800, duration=None, padding_at_ms=None):
    header, segment = elements(source)
    parts = list(elements(segment[1]))
    if duration is None:
        duration = repeats * CHART_PERIOD_MS - 84
    info, = (value for tag, value in parts if tag == "1549A966")
    info = element("1549A966", b"".join(
        element(tag, struct.pack(">d", duration) if tag == "4489" else value)
        for tag, value in elements(info) if tag != "BF"))  # Replacing Duration invalidates the original CRC.
    tracks, = (element(tag, value) for tag, value in parts if tag == "1654AE6B")
    templates = []
    for tag, value in parts:
        if tag != "1F43B675":
            continue
        children = list(elements(value))
        timestamp, = (int.from_bytes(v, "big") for tag, v in children if tag == "E7")
        blocks = [v for tag, v in children if tag == "A3"]
        keys = [struct.unpack_from(">h", b, 1)[0] for b in blocks if b[3] & 0x80]
        templates.append((timestamp, b"".join(element("A3", b) for b in blocks), keys))

    head_length = len(seek_head(0, 0, 0))
    clusters_at = head_length + len(info) + len(tracks)
    clusters = bytearray()
    cues = bytearray()
    for copy in range(repeats):
        for timestamp, blocks, keys in templates:
            at = copy * CHART_PERIOD_MS + timestamp
            if padding_at_ms is not None and at >= padding_at_ms:
                # Ensure a short clip can satisfy the player's initial read
                # reserve while leaving genuine later clusters and Cues missing.
                clusters.extend(element("EC", b"\x5a" * (512 * 1024)))
                padding_at_ms = None
            for key in keys:
                position = element("F7", 1) + element("F1", clusters_at + len(clusters))
                cues.extend(element("BB", element("B3", at + key) + element("B7", position)))
            clusters.extend(element("1F43B675", element("E7", at) + blocks))
    tail = element("1C53BB6B", bytes(cues))
    index = seek_head(head_length, head_length + len(info), clusters_at + len(clusters))
    movie = element(*header) + element("18538067", index + info + tracks + clusters + tail)
    return movie, duration, len(movie) - len(tail)


if __name__ == "__main__":
    from argparse import ArgumentParser
    from pathlib import Path

    parser = ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    chart = Path(__file__).with_name("color-bars-hevc.mkv")
    movie, _, _ = partial_movie(chart.read_bytes())
    with args.output.open("xb") as output:
        output.write(movie)
