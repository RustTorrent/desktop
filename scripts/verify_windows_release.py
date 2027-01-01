"""Verify a RustTorrent Windows installer using the public key in this checkout."""

import argparse
from base64 import b64decode
import hashlib
import json
from pathlib import Path
import re
import sys

from nacl.exceptions import BadSignatureError
from nacl.signing import VerifyKey


def verify(installer, manifest, public_key):
    version = manifest["version"]
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)", version):
        raise ValueError("Invalid release version")
    name = f"RustTorrent-{version}-windows-x64.msi"
    artifact = manifest["platforms"]["windows-x86_64"]
    url = f"https://github.com/RustTorrent/desktop/releases/download/v{version}/{name}"
    if installer.name != name or artifact["url"] != url:
        raise ValueError("The file and manifest must describe the same Windows release")
    key = b64decode(public_key.read_text(encoding="ascii").splitlines()[1], validate=True)
    if len(key) != 42 or key[:2] != b"Ed":
        raise ValueError("Invalid public key")
    signature = b64decode(artifact["signature"], validate=True).decode("ascii").splitlines()
    if len(signature) != 4 or not signature[2].startswith("trusted comment: "):
        raise ValueError("Malformed signature")
    packet = b64decode(signature[1], validate=True)
    if len(packet) != 74 or packet[:2] != b"ED" or packet[2:10] != key[2:10]:
        raise ValueError("Unexpected signature key or format")
    comment = signature[2].removeprefix("trusted comment: ")
    verifier = VerifyKey(key[10:])
    verifier.verify(packet[10:] + comment.encode("ascii"), b64decode(signature[3], validate=True))
    fields = comment.split("\t")
    if f"version:{version}" not in fields or f"file:{name}" not in fields:
        raise ValueError("The signed release information does not match this installer")
    with installer.open("rb") as stream:
        digest = hashlib.file_digest(stream, "blake2b").digest()
    verifier.verify(digest, packet[10:])
    return version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", type=Path)
    parser.add_argument("manifest", type=Path, help="latest.json from the same release")
    args = parser.parse_args()
    key = Path(__file__).resolve().parents[1] / "src-tauri" / "update.pub"
    try:
        version = verify(args.installer, json.loads(args.manifest.read_bytes()), key)
    except (OSError, ValueError, TypeError, BadSignatureError, IndexError, KeyError) as error:
        sys.exit(f"Verification failed. {error}")
    print(f"Verified RustTorrent {version} for Windows x64")


if __name__ == "__main__":
    main()
