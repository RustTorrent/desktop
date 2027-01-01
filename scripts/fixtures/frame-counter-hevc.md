# HEVC frame counter

`frame-counter-hevc.mkv` is an original RustTorrent test pattern distributed under the project's [Apache 2.0 license](../../LICENSE). The committed file has SHA-256 `1990f4cc231ff402aa5bf28aae5803310fe3f92e9d1c1c4c9336f81599d49621`.

The top three quarters of each picture carry four registration stripes, then eight binary digits from most to least significant, each followed by its complement. This identifies every picture even if the player reports the wrong time. The 160 × 96 source runs at a nominal 12 frames per second and omits input IDs congruent to 1 modulo 5. HEVC B pictures exercise decode reordering. No ID repeats.

Regenerate the movie from the repository root with FFmpeg 7.1 and libx265. Matroska generates fresh segment and track identifiers on each write. The independent verification decodes all 153 pictures in presentation order and compares the stripes and timestamps with the source formula.

```sh
python scripts/fixtures/frame_counter.py --ffmpeg /path/to/ffmpeg
python scripts/fixtures/frame_counter.py --ffmpeg /path/to/ffmpeg --verify
```

The decoder integration test reads visible IDs from its frame mailbox. The separate Windows test exercises a paused incomplete transfer, then reads the IDs from screenshots while invoking the accessible Play button. It checks the held still, all sampled transitions and subsequent motion, including repeated and backward seeks. To keep the capture times and IDs for inspection, use:

```sh
python scripts/smoke_windows_frame_handoff.py /path/to/rusttorrent.exe --trace frames.tsv
```

The three TSV fields are trial (zero-based), milliseconds since requesting Play (−1 for the held still), and frame ID decoded from the window. The capture rate depends on the desktop. A missed intermediate picture creates a gap between observed IDs.
