"""Collect Goldminer facts and generate a planned adapter calendar."""
import argparse
import io
import json
import os
import tarfile
from datetime import datetime
from pathlib import Path
from zoneinfo import ZoneInfo

from generate import evidence, generate
from goldminer import download


def save(data, path):
    with tarfile.open(path, "x:gz") as archive:
        for key, rows in sorted(data.items()):
            payload = json.dumps(rows, ensure_ascii=False).encode()
            entry = tarfile.TarInfo(key + ".json")
            entry.size = len(payload)
            archive.addfile(entry, io.BytesIO(payload))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--year", type=int, default=datetime.now(ZoneInfo("Asia/Shanghai")).year)
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--config", type=Path)
    source.add_argument("--from-archive", type=Path)
    parser.add_argument("--save-archive", type=Path)
    parser.add_argument("--archive-as-of", type=lambda s: datetime.strptime(s, "%Y-%m-%d").date(),
                        help="explicit collection date for legacy archives only")
    parser.add_argument("--output", type=Path, help="planned calendar output directory")
    args = parser.parse_args()
    os.umask(0o077)
    if args.output is None and args.save_archive is None:
        parser.error("provide --save-archive or --output")
    if args.save_archive is not None and args.save_archive.exists():
        parser.error("archive already exists")
    if args.output is not None and args.output.exists():
        parser.error("output directory already exists")
    if args.from_archive:
        if args.save_archive:
            parser.error("use --save-archive only with online collection")
        data = evidence(args.from_archive)
        if "metadata" not in data and args.archive_as_of:
            data["metadata"] = {"as_of": str(args.archive_as_of)}
        elif args.archive_as_of:
            parser.error("archive already contains collection metadata")
        elif "metadata" not in data:
            parser.error("legacy archive requires --archive-as-of")
    else:
        if args.archive_as_of:
            parser.error("--archive-as-of requires --from-archive")
        config = args.config or Path("config/goldminer.local.toml")
        if not config.is_file():
            parser.error(f"provide --config or configure {config}")
        data = download(config, args.year)
        if args.save_archive:
            save(data, args.save_archive)
    if args.output is not None:
        generate(data, args.year, args.output)
        print("Planned calendar generated; review special arrangements before deployment.")
    else:
        print("Annual SDK facts archived. No adapter calendar generated.")


if __name__ == "__main__":
    main()
