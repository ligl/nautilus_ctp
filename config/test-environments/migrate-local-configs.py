#!/usr/bin/env python3
"""Rename the two owner-local SimNow profiles without changing their contents."""
import os
from pathlib import Path
import stat
import subprocess
import sys
import tomllib

DIRECTORY = Path(__file__).resolve().parent
HOST = "tcp://182.254.243.31:"
MIGRATIONS = (
    ("simnow.first.local.toml", "simnow-simulation.local.toml",
     {(HOST + str(30000 + n), HOST + str(30010 + n)) for n in (1, 2, 3)}),
    ("simnow.local.toml", "simnow-7x24.local.toml",
     {(HOST + "40001", HOST + "40011")}),
)


def present(path):
    return path.exists() or path.is_symlink()


def validate(path, endpoints):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"Not a regular private file: {path.name}")
    try:
        connection = tomllib.loads(path.read_text(encoding="utf-8"))["connection"]
        pair = (connection["trader_front"], connection["md_front"])
        valid = pair in endpoints and type(connection.get("production_mode")) is bool
    except (OSError, ValueError, KeyError, TypeError):
        raise ValueError(f"Invalid private profile: {path.name}") from None
    if not valid:
        raise ValueError(f"Unexpected environment endpoints or SDK mode: {path.name}")


def git_ignored(path):
    def check(*args):
        return subprocess.run(["git", *args, "--", path.name], cwd=DIRECTORY,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode
    return check("ls-files", "--error-unmatch") == 1 and check("check-ignore", "-q") == 0


def main():
    plan = []
    for old_name, new_name, endpoints in MIGRATIONS:
        old, new = DIRECTORY / old_name, DIRECTORY / new_name
        if not all(git_ignored(p) for p in (old, new)):
            raise ValueError(f"Expected Git-ignored private paths: {old_name}, {new_name}")
        if present(old) and present(new):
            raise ValueError(f"Both paths exist; resolve manually: {old_name}, {new_name}")
        if not present(old) and not present(new):
            raise ValueError(f"Missing private profile: {old_name} or {new_name}")
        source = old if present(old) else new
        validate(source, endpoints)
        plan.append((source, new))
    # Complete both preflight checks before touching either file. A hard link
    # on the same filesystem fails rather than overwriting an existing target.
    for source, new in plan:
        source.chmod(0o600)
        if source != new:
            os.link(source, new, follow_symlinks=False)
            source.unlink()
            print(f"Migrated: {source.name} -> {new.name}")
        else:
            print(f"Already migrated: {new.name}")
    print("OK: both SimNow profiles are present and owner-only (0600).")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        sys.exit(2)
