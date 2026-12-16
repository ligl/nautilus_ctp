"""Generate CTP calendar candidates directly from Goldminer or a saved export."""
import argparse
import io
import json
import os
import sys
import tarfile
import tomllib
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
    parser.add_argument("--policy", type=Path)
    parser.add_argument("--rules", type=Path, help="optional reference schedule directory")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--config", type=Path)
    source.add_argument("--from-archive", type=Path)
    parser.add_argument("--save-archive", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    if args.output.exists():
        parser.error("output directory already exists")
    policy_path = args.policy or Path(__file__).with_name("policies") / f"{args.year}.toml"
    if args.policy is None and not policy_path.is_file():
        policy_path = Path(sys.prefix) / "share/ctp-calendar-generator/policies" / f"{args.year}.toml"
    if not policy_path.is_file():
        parser.error(f"missing reviewed policy: {policy_path}")
    policy = tomllib.loads(policy_path.read_text())
    if policy["year"] != args.year:
        parser.error("policy year mismatch")
    if args.from_archive:
        if args.save_archive:
            parser.error("use --save-archive only with online collection")
        data = evidence(args.from_archive)
    else:
        config = args.config or Path.home() / ".config/ctp-calendar/goldminer.toml"
        if not config.is_file():
            parser.error(f"provide --config or configure {config}")
        data = download(config, policy)
        if args.save_archive:
            save(data, args.save_archive)
    generate(data, args.rules, args.year, args.output, policy)
    print("Candidate only. Rust validation required before publication.")


if __name__ == "__main__":
    main()
