"""Check native library recovery when Windows cannot read or save a transfer's metainfo."""

import argparse
import hashlib
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import tempfile
import threading

from smoke_linux_playback import bencode
from smoke_windows_desktop import run_desktop
from smoke_windows_duplicate import Tracker, prepare as prepare_library
from smoke_windows_import_space import prepare as prepare_import


def run(app, work, tracker, damage, capture, forget):
    rows, _ = prepare_library(work, tracker.server_port)
    session = work / "profile/session"
    saved = session / "session.json"
    if damage == 'truncated':
        rows['1']['display_name'] = 'Registro de boyas'
        saved.write_text(json.dumps({'torrents': rows}), encoding='utf-8')
    category = work / 'profile/categories.json'
    catalog = {'names': ['Cartografia'], 'assignments': {rows['1']['info_hash']: 'Cartografia'}}
    category.write_text(json.dumps(catalog), encoding='utf-8')
    healthy = session / (rows['0']['info_hash'] + '.torrent')
    damaged = session / (rows['1']['info_hash'] + '.torrent')
    original = damaged.read_bytes()
    (work / 'original.torrent').write_bytes(original)
    info = {b'name': b'Planos ajenos', b'private': 1, b'piece length': 16384,
            b'files': [{b'path': [b'Ajeno.txt'], b'length': 4}, {b'path': [b'Otro.txt'], b'length': 4}],
            b'pieces': hashlib.sha1(b'abcdefgh').digest()}
    foreign = bencode({b'info': info})
    foreign_hash = hashlib.sha1(bencode(info)).hexdigest()
    damaged_bytes = {'mismatch': foreign, 'missing': None, 'truncated': original[:11]}[damage]
    if damaged_bytes is None:
        damaged.unlink()
    else:
        damaged.write_bytes(damaged_bytes)
    (work / 'foreign.torrent').write_bytes(foreign)
    payloads = {}
    for row in rows.values():
        folder = Path(row['output_folder'])
        for name, content in [('Lecturas.csv', b'1,18'), ('Notas.txt', b'Port')]:
            path = folder / name
            path.write_bytes(content)
            payloads[path] = content

    original_folder = Path(rows['1']['output_folder'])
    original_files = set(original_folder.iterdir())
    # A normal restore of the healthy entry must leave its known-good sidecar in place.
    healthy_bytes = healthy.read_bytes()
    os.utime(healthy, (1600000000, 1600000000))
    healthy_stat = healthy.stat()
    worker = Path(__file__).with_suffix('.ps1')

    def check(stage):
        removed = stage in ('Forget', 'Gone')
        current = json.loads(saved.read_text(encoding='utf-8'))['torrents']
        expected_rows = {'0': rows['0']} if removed else rows
        if current.keys() != expected_rows.keys():
            raise RuntimeError(f'{stage}: unexpected library IDs')
        expected_assignments = {} if removed else catalog['assignments']
        if json.loads(category.read_text(encoding='utf-8')).get('assignments', {}) != expected_assignments:
            raise RuntimeError(f'{stage}: unexpected category assignments')
        for index, expected in expected_rows.items():
            for key in ('info_hash', 'output_folder', 'only_files', 'file_priorities', 'trackers', 'is_paused'):
                if current[index][key] != expected[key]:
                    raise RuntimeError(f'{stage}: transfer {index} changed {key} from {expected[key]} to {current[index][key]}')
        if (session / (foreign_hash + '.torrent')).exists():
            raise RuntimeError(f'{stage}: a new torrent was saved for the foreign hash')
        expected_bytes = original
        if stage == 'Inspect':
            expected_bytes = damaged_bytes
        elif removed:
            expected_bytes = None
        actual_bytes = damaged.read_bytes() if damaged.exists() else None
        if actual_bytes != expected_bytes:
            raise RuntimeError(f'{stage}: unexpected contents at the original sidecar path')
        for path, content in payloads.items():
            if path.read_bytes() != content:
                raise RuntimeError(f'{stage}: existing payload changed')
        if set(original_folder.iterdir()) != original_files:
            raise RuntimeError(f'{stage}: the foreign torrent created files in the original destination')
        if healthy.read_bytes() != healthy_bytes or healthy.stat().st_mtime_ns != healthy_stat.st_mtime_ns:
            raise RuntimeError(f'{stage}: the healthy transfer rewrote its .torrent during restore')
        if tracker.contacted.is_set():
            raise RuntimeError(f'{stage}: a paused transfer contacted the loopback tracker')

    def check_tracker():
        if tracker.contacted.is_set():
            raise RuntimeError('The loopback tracker received a request while restoring a saved paused transfer')

    repair = 'Picker' if damage == 'truncated' else 'Repair'
    stages = ('Inspect', 'Forget', 'Gone') if forget else ('Inspect', repair, 'Restart')
    for stage in stages:
        options = ['-Stage', stage]
        if capture and stage == 'Inspect':
            options.append('-Capture')
        run_desktop(app, work, worker, options, tick=check_tracker, helpers=('smoke_windows_file_picker.ps1',))
        check(stage)
        if capture and stage == 'Inspect':
            shutil.copyfile(work / 'library.png', capture)
        print(f'{damage} / {stage}: expected library IDs, file choices and original payloads verified.', flush=True)


def blocked_import(app, work, stage):
    digest = prepare_import(work, 65536)
    session = work / 'profile/session'
    session.mkdir()
    sidecar = session / (digest + '.torrent')
    marker = b'previous incomplete metadata'
    sidecar.write_bytes(marker)
    (work / 'sidecar.txt').write_text(str(sidecar), encoding='utf-8')
    checked = False

    def verify_failed_import():
        nonlocal checked
        if checked or not (work / 'blocked').exists():
            return
        saved = session / 'session.json'
        if saved.exists() and json.loads(saved.read_text(encoding='utf-8'))['torrents']:
            raise RuntimeError('The failed import committed a transfer without its metadata')
        if sidecar.read_bytes() != marker:
            raise RuntimeError('The failed import overwrote the old metadata')
        checked = True
        (work / 'checked').touch()

    run_desktop(app, work, Path(__file__).with_suffix('.ps1'), ['-Stage', stage], tick=verify_failed_import)
    rows = json.loads((session / 'session.json').read_text(encoding='utf-8'))['torrents']
    if not checked or len(rows) != 1:
        raise RuntimeError('Expected exactly one committed transfer after releasing the lock')
    row = next(iter(rows.values()))
    if row['info_hash'] != digest or not row['is_paused'] or sorted(row['only_files']) != [1, 2]:
        raise RuntimeError('Retrying the failed import lost its original identity, pause or file selection')
    if sidecar.read_bytes() != (work / 'import.torrent').read_bytes():
        raise RuntimeError('The original .torrent was not saved after retrying')
    print(f'{stage}: Windows preserved the old metadata, the import draft and an empty library. '
          'Retrying the same selection once the file was writable committed one paused transfer.', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('application', type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--blocked-import', action='store_true', help='retry imports with locked and read-only metadata destinations')
    mode.add_argument('--damage', choices=('mismatch', 'missing', 'truncated'), default='mismatch',
                      help='select the damage to simulate before opening the library')
    mode.add_argument('--forget', action='store_true', help='remove an unavailable library entry while keeping its files')
    parser.add_argument('--capture', type=Path, help='save the library frame with the local repair action')
    args = parser.parse_args()
    app = args.application.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='rusttorrent-metainfo-') as directory:
        if args.blocked_import:
            for stage in ('Locked', 'ReadOnly'):
                blocked_import(app, Path(directory) / stage, stage)
            return
        with ThreadingHTTPServer(('127.0.0.1', 0), Tracker) as tracker:
            tracker.contacted = threading.Event()
            thread = threading.Thread(target=tracker.serve_forever, daemon=True)
            thread.start()
            try:
                run(app, Path(directory), tracker, 'missing' if args.forget else args.damage, args.capture, args.forget)
            finally:
                tracker.shutdown()
                thread.join()


if __name__ == '__main__':
    main()
