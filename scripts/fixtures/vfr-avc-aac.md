# Variable-frame-rate AVC with AAC

RustTorrent generated `vfr-avc-aac.mkv` from FFmpeg’s `testsrc2` moving pattern and a 440 Hz sine wave. The fixture is distributed under the [project’s Apache 2.0 license](../../LICENSE). The checked-in file has SHA-256 `1c3cf60dd64e1bd4a6af4ab9f11cf4a469582461cd3033b6a799c1d37167656d`.

Run the following command from the repository root with FFmpeg 7.1 and libx264. The Windows reference build was FFmpeg 7.1 Essentials from the ImageIO FFmpeg 0.6.0 wheel. Matroska assigns new track and segment identifiers on regeneration, so compare the timestamps and decoded pictures when checking a new file.

```sh
ffmpeg -nostdin -f lavfi -i "testsrc2=size=160x96:rate=24:duration=4" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4.5" -map 0:v -map 1:a -vf "select=not(eq(mod(n\,5)\,1)),setpts=PTS+0.25/TB" -fps_mode:v vfr -threads:v 1 -pix_fmt yuv420p -c:v libx264 -x264-params "keyint=21:min-keyint=21:open-gop=0:bframes=3:b-adapt=0:scenecut=0" -c:a aac -threads:a 1 -map_metadata -1 scripts/fixtures/vfr-avc-aac.mkv
```

The audio starts at Matroska timestamp zero. Video starts at 250 ms. Dropping one frame in five leaves 77 pictures, including 54 B pictures. The AVC keyframes are at 250, 1375, 2458 and 3542 ms.

```sh
ffmpeg -copyts -i scripts/fixtures/vfr-avc-aac.mkv -map 0:v:0 -vf showinfo -fps_mode passthrough -f null -
```

`-copyts` preserves the original file timeline when checking a seek. With FFmpeg’s usual timestamp normalization, AAC encoder priming shifts the displayed video timestamps forward by 21 ms.
