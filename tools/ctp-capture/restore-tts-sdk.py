#!/usr/bin/env python3
"""Restore the two historically measured TTS 6.7.11 Linux runtime libraries.

No network, SDK loading, header changes, or overwrite of different files.
"""
import argparse
import hashlib
from io import BytesIO
import os
from pathlib import Path
import zipfile

ROOT = Path(__file__).resolve().parents[2]
DEST = ROOT / "test_data/local/sdk/tts/6.7.11/lib"
LEGACY = ROOT / "target/test-environments/tts/6.7.11/lib"
ARCHIVE_HASH = "f9d4aec4aa3b3d1ec9f0587d37a447f6bfe4158745226279cc078257faa3a6ee"
# ENV-PREP-001, immutable historical record.
LIBS = {
    "thostmduserapi_se.so": "c81a6fdb0c70110190fa6a64d138c0fcb13c33cca076a3dde9f479af6c45a887",
    "thosttraderapi_se.so": "6f4b31f178be5433d12deb8533f9cb3876f5429e8bbd76ed0d4e64fadb1486ad",
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def checked(data, expected, name):
    if digest(data) != expected:
        raise ValueError(f"SHA256 mismatch: {name}")
    return data


def from_archive(path):
    raw = checked(path.read_bytes(), ARCHIVE_HASH, "historical TTS archive")
    with zipfile.ZipFile(BytesIO(raw)) as archive:
        return {name: checked(archive.read(f"tts_6.7.11/lin64/{name}"), expected, name)
                for name, expected in LIBS.items()}


def restore(archive=None, source_dir=None):
    content = {}
    # Validate every existing destination before writing either library.
    for name, expected in LIBS.items():
        path = DEST / name
        if path.is_symlink():
            raise ValueError(f"Refusing destination symlink: {name}")
        if path.exists():
            content[name] = checked(path.read_bytes(), expected, name)

    if archive is not None:
        content.update(from_archive(archive))
        source = "HISTORICAL_ARCHIVE_HASH_MATCH"
    elif source_dir is not None:
        content.update({name: checked((source_dir / name).read_bytes(), expected, name)
                        for name, expected in LIBS.items()})
        source = "EXPLICIT_SOURCE_LIBRARY_HASH_MATCH"
    else:
        source = "ALREADY_PRESENT"
        if len(content) != len(LIBS):
            for name, expected in LIBS.items():
                path = LEGACY / name
                if name not in content and path.is_file():
                    content[name] = checked(path.read_bytes(), expected, name)
                    source = "LEGACY_LIBRARY_HASH_MATCH"
        if len(content) != len(LIBS):
            candidates = (Path.home() / "Downloads/tts_6.7.11.zip",
                          ROOT / "target/test-environments/tts_6.7.11.zip")
            path = next((p for p in candidates if p.is_file()), None)
            if path is None:
                raise ValueError("Missing historical TTS libraries/archive; supply --archive or --source-dir")
            content.update(from_archive(path))
            source = "HISTORICAL_ARCHIVE_HASH_MATCH"

    os.umask(0o077)
    DEST.mkdir(parents=True, exist_ok=True)
    for name, data in content.items():
        path = DEST / name
        if not path.exists():
            with path.open("xb") as file:
                file.write(data)
    for name, expected in LIBS.items():
        checked((DEST / name).read_bytes(), expected, name)
    print(f"PASS source={source} libraries={len(LIBS)} destination={DEST}")
    print("Both runtime library hashes match ENV-PREP-001; no SDK loaded.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--archive", type=Path, help="exact historical tts_6.7.11.zip")
    group.add_argument("--source-dir", type=Path, help="directory containing the two historical libraries")
    args = parser.parse_args()
    try:
        restore(args.archive, args.source_dir)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        raise SystemExit(f"BLOCKED: {error}") from None


if __name__ == "__main__":
    main()
