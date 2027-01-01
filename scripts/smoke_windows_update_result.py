"""Check the installed client's response to simulated Windows installer receipts offline."""

import argparse
from pathlib import Path
import shutil
import tempfile

from smoke_windows_desktop import run_desktop


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("--capture-directory", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="rusttorrent-receipt-") as directory:
        work = Path(directory)
        options = ["-Capture"] if args.capture_directory else []
        try:
            run_desktop(args.app.resolve(strict=True), work, Path(__file__).with_suffix(".ps1"),
                        options, timeout=180)
        finally:
            if args.capture_directory:
                args.capture_directory.mkdir(parents=True, exist_ok=True)
                for frame in work.glob("receipt-*.png"):
                    shutil.copyfile(frame, args.capture_directory / frame.name)
    print("Verified update notices, recovery actions and receipt consumption on Windows.")


if __name__ == "__main__":
    main()
