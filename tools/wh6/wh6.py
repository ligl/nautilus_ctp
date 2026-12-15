#!/usr/bin/env python3
"""Export local WH6 futures chart caches to CSV."""

from __future__ import annotations

import argparse
import csv
import getpass
import json
import os
import re
import shlex
import stat
import struct
import subprocess
import sys
import tempfile
import tomllib
from collections import defaultdict
from datetime import datetime, time, timedelta, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SMB_CONFIG = ROOT / "config/wh6.local.toml"
SMB_CREDENTIALS = ROOT / "config/wh6.local.credentials"
SMB_MOUNT = Path("/mnt/wh6")
SMB_SYSTEM_DIR = Path("/etc/nautilus-ctp-wh6")
SMB_PASSWORD = SMB_SYSTEM_DIR / "password"
SMB_HELPER = Path("/usr/local/sbin/nautilus-ctp-wh6-mount")
SMB_SUDOERS = Path("/etc/sudoers.d/nautilus-ctp-wh6")

BEIJING = timezone(timedelta(hours=8))
PERIODS = ("sec10", "min1", "min3", "min5", "min15", "min30", "hour", "hour3", "day", "week", "month")
CALENDAR_PERIODS = {"day", "week", "month"}
PERIOD_ORDER = {period: index for index, period in enumerate(PERIODS)}
BAR = struct.Struct("<I8f")
CALENDAR_BAR = struct.Struct("<I8fB")
COUNT = struct.Struct("<I")
COLUMNS = ("datetime", "open", "high", "low", "close", "volume", "open_interest", "settle_or_vwap")
CONTRACT = re.compile(r"[A-Za-z]{1,12}[0-9]{2,8}")


def smb_source(host, share):
    if not isinstance(host, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", host):
        raise ValueError("SMB host must be an IPv4 address or DNS name")
    if not isinstance(share, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", share):
        raise ValueError("SMB share must be a simple share name")
    return f"//{host}/{share}"


def private_write(path, content):
    fd, temporary = tempfile.mkstemp(prefix=".wh6-local-", dir=path.parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(content)
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)


def mount_options(username, domain, uid, gid):
    # Commas delimit mount.cifs options, so they cannot occur in identity values.
    if (not username or any(c in value for value in (username, domain)
                            for c in ",\r\n\0")):
        raise ValueError("invalid SMB username/domain")
    options = ["username=" + username]
    if domain:
        options.append("domain=" + domain)
    return ",".join((*options, "vers=3.0", "ro", "nosuid", "nodev", "noexec",
                     f"uid={uid}", f"gid={gid}", "file_mode=0400", "dir_mode=0500"))


def mount_helper(source, options):
    """Generate a fixed root-owned command: no arguments or user-controlled paths."""
    return f"""#!/bin/sh
set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
umask 077
[ "$#" -eq 0 ] || exit 2
exec 9>{SMB_SYSTEM_DIR}/mount.lock
/usr/bin/flock -w 30 9
[ ! -L /mnt ] && [ -d /mnt ] && [ "$(/usr/bin/stat -c '%u:%a' /mnt)" = 0:755 ] || exit 2
[ ! -L {SMB_MOUNT} ] && [ -d {SMB_MOUNT} ] || exit 2
# The unprivileged caller verifies the identity and flags of any existing mount.
/usr/bin/mountpoint -q {SMB_MOUNT} && exit 0
[ "$(/usr/bin/stat -c '%u:%a' {SMB_MOUNT})" = 0:755 ] || exit 2
[ -z "$(/usr/bin/find {SMB_MOUNT} -mindepth 1 -maxdepth 1 -printf x -quit)" ] || exit 2
[ -f {SMB_PASSWORD} ] && [ ! -L {SMB_PASSWORD} ] &&
    [ "$(/usr/bin/stat -c '%u:%a' {SMB_PASSWORD})" = 0:600 ] &&
    [ -s {SMB_PASSWORD} ] || exit 2
exec /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin PASSWD_FILE={SMB_PASSWORD} \\
    /usr/sbin/mount.cifs {shlex.quote(source)} {SMB_MOUNT} -o {shlex.quote(options)} </dev/null
"""


def setup_command(*args):
    subprocess.run(["sudo", "-n", "--", *map(str, args)], check=True, timeout=120,
                   stdin=subprocess.DEVNULL)


def trusted_directory(path):
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != 0 or info.st_mode & 0o022:
        raise ValueError(f"expected root-owned, non-writable system directory: {path}")


def install_mount_access(source, username, domain, password):
    """One explicit administrator authorization; never store the sudo password."""
    if not sys.platform.startswith("linux") or os.getuid() == 0:
        raise ValueError("run init-smb as your normal Linux user, not root")
    if not password or any(c in password for c in "\r\n\0"):
        raise ValueError("password required; line breaks and NUL are not supported")
    options = mount_options(username, domain, os.getuid(), os.getgid())
    for directory in (SMB_MOUNT.parent, SMB_HELPER.parent, SMB_SUDOERS.parent):
        trusted_directory(directory)
    if mount_info(SMB_MOUNT) is not None:
        raise ValueError(f"unmount {SMB_MOUNT} before init-smb (sudo umount {SMB_MOUNT})")
    if SMB_MOUNT.exists() or SMB_MOUNT.is_symlink():
        trusted_directory(SMB_MOUNT)
        if any(SMB_MOUNT.iterdir()):
            raise ValueError(f"refusing to hide existing files at {SMB_MOUNT}")
    if SMB_SYSTEM_DIR.exists() or SMB_SYSTEM_DIR.is_symlink():
        trusted_directory(SMB_SYSTEM_DIR)
    with tempfile.TemporaryDirectory(prefix="wh6-setup-") as folder:
        folder = Path(folder)
        password_file, helper, rule = (folder / name for name in ("password", "mount", "sudoers"))
        # PASSWD_FILE reads bytes directly: no key, quoting, trimming or trailing newline.
        private_write(password_file, password)
        private_write(helper, mount_helper(source, options))
        private_write(rule, f'#{os.getuid()} ALL=(root) NOPASSWD: {SMB_HELPER} ""\n')
        print("One-time Ubuntu sudo authorization to install the fixed WH6 mount command.", flush=True)
        subprocess.run(["sudo", "-v"], check=True, timeout=120)
        setup_command("/usr/sbin/visudo", "-cf", rule)
        setup_command("/usr/bin/install", "-d", "-o", "root", "-g", "root", "-m", "0700", SMB_SYSTEM_DIR)
        setup_command("/usr/bin/install", "-d", "-o", "root", "-g", "root", "-m", "0755", SMB_MOUNT)
        setup_command("/usr/bin/install", "-o", "root", "-g", "root", "-m", "0600", password_file, SMB_PASSWORD)
        setup_command("/usr/bin/install", "-o", "root", "-g", "root", "-m", "0755", helper, SMB_HELPER)
        setup_command("/usr/bin/install", "-o", "root", "-g", "root", "-m", "0440", rule, SMB_SUDOERS)


def init_smb(config=None):
    config = SMB_CONFIG if config is None else config
    if config.exists():
        if input("Replace existing WH6 local SMB configuration? [y/N] ").strip().lower() != "y":
            raise ValueError("configuration unchanged")
    host = input("Windows IPv4 address or DNS name: ").strip()
    share = input("Windows share name [wh6]: ").strip() or "wh6"
    source = smb_source(host, share)
    username = input("Windows account username: ").strip()
    domain = input("Windows computer/domain name [optional]: ").strip()
    password = getpass.getpass("Windows account password (not PIN): ")
    install_mount_access(source, username, domain, password)
    private_write(config, "".join(f"{key} = {json.dumps(value, ensure_ascii=False)}\n"
                                  for key, value in (("host", host), ("share", share),
                                                     ("username", username), ("domain", domain))))
    print(f"WH6 SMB configuration saved: {config}; password installed root-only (0600)")
    if SMB_CREDENTIALS.exists():
        print("Legacy wh6.local.credentials is no longer used; remove it after verifying the new mount.")


def mount_info(mountpoint):
    result = subprocess.run(["findmnt", "--json", "--mountpoint", str(mountpoint),
                             "--output", "SOURCE,FSTYPE,OPTIONS,TARGET"],
                            capture_output=True, text=True, timeout=10)
    if result.returncode == 1 and not result.stderr.strip():
        return None
    if result.returncode:
        raise ValueError(f"findmnt failed for {mountpoint}")
    entries = json.loads(result.stdout)["filesystems"]
    if len(entries) != 1 or entries[0]["target"] != str(mountpoint):
        raise ValueError(f"ambiguous mount at {mountpoint}")
    return entries[0]


def verify_mount(info, source, mountpoint):
    if (info["source"].casefold() != source.casefold()
            or info["fstype"] not in ("cifs", "smb3")
            or not {"ro", "nosuid", "nodev", "noexec"}.issubset(info["options"].split(","))):
        raise ValueError(f"{mountpoint} is already mounted with a different source or without read-only protection; resolve manually")


def mount_authorized():
    if not SMB_HELPER.is_file():
        raise ValueError("WH6 mount authorization missing; run init-smb once")
    try:
        subprocess.run(["sudo", "-n", "--", str(SMB_HELPER)], check=True, timeout=120,
                       stdin=subprocess.DEVNULL)
    except subprocess.CalledProcessError as exc:
        raise ValueError("WH6 mount failed without prompting; check Windows SMB and run init-smb "
                         "if the fixed mount authorization or endpoint has changed") from exc


def ensure_smb(config=None, mountpoint=None):
    if not sys.platform.startswith("linux"):
        raise ValueError("automatic SMB mounting requires Linux; use --root on Windows")
    config = SMB_CONFIG if config is None else config
    mountpoint = SMB_MOUNT if mountpoint is None else mountpoint
    settings = tomllib.loads(config.read_text(encoding="utf-8"))
    if set(settings) not in ({"host", "share"}, {"host", "share", "username", "domain"}):
        raise ValueError(f"invalid WH6 SMB configuration: {config}")
    source = smb_source(settings["host"], settings["share"])
    if mountpoint.is_symlink() or mountpoint.resolve() != mountpoint:
        raise ValueError(f"mountpoint must not be a symlink: {mountpoint}")
    info = mount_info(mountpoint)
    if info is not None:
        verify_mount(info, source, mountpoint)
        return mountpoint
    if "username" not in settings:
        raise ValueError("legacy SMB configuration; run init-smb to install mount authorization")
    if not mountpoint.is_dir() or any(mountpoint.iterdir()):
        raise ValueError(f"refusing to hide existing files or mount on an invalid directory: {mountpoint}; run init-smb")
    print(f"wh6: mounting {source} read-only at {mountpoint}", file=sys.stderr, flush=True)
    mount_authorized()
    info = mount_info(mountpoint)
    if info is None:
        raise ValueError(f"SMB mount not found after mount command: {mountpoint}")
    verify_mount(info, source, mountpoint)
    return mountpoint


def is_wh6_root(path):
    return (path / "Data").is_dir() and (path / "WHData/CodeTable").is_dir()


def resolve_root(explicit=None, search_roots=None):
    """Explicit path/env wins; configured SMB is checked before local discovery."""
    explicit = explicit or os.environ.get("WH6_ROOT")
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not is_wh6_root(path):
            raise ValueError(f"WH6 root lacks Data or WHData/CodeTable: {path}")
        return path
    if search_roots is None:
        search_roots = (ensure_smb(),) if SMB_CONFIG.exists() else (SMB_MOUNT,)
    candidates = set()
    for root in search_roots:
        if root.is_dir():
            for path in (root, *root.iterdir()):
                if is_wh6_root(path):
                    candidates.add(path.resolve())
    if len(candidates) > 1:
        raise ValueError("multiple WH6 installations found; specify --root")
    if not candidates and SMB_CONFIG.exists() and tuple(search_roots) == (SMB_MOUNT,):
        raise ValueError("SMB mounted but no WH6 installation found; share the installation directory containing Data and WHData/CodeTable")
    return next(iter(candidates), None)


def varint(data, offset):
    value = 0
    for shift in range(0, 64, 7):
        if offset == len(data):
            break
        byte = data[offset]
        offset += 1
        if shift == 63 and byte > 1:
            break
        value |= (byte & 0x7f) << shift
        if byte < 128:
            return value, offset
    raise ValueError("invalid CodeTable varint")


def fields(data):
    """Read the wire types used by WH6's CodeTable records."""
    offset = 0
    result = {}
    while offset < len(data):
        tag, offset = varint(data, offset)
        number, kind = divmod(tag, 8)
        if not number or kind not in (0, 1, 2, 5):
            raise ValueError("invalid CodeTable field tag")
        if kind == 0:
            value, offset = varint(data, offset)
        else:
            width, offset = varint(data, offset) if kind == 2 else (8 if kind == 1 else 4, offset)
            end = offset + width
            if end > len(data):
                raise ValueError("truncated CodeTable field")
            value, offset = data[offset:end], end
        result.setdefault((number, kind), []).append(value)
    return result


def first(record, number, kind, default=None):
    return next(iter(record.get((number, kind), ())), default)


def load_contracts(directory):
    if not directory.is_dir():
        raise ValueError(f"CodeTable directory missing: {directory}")
    candidates = defaultdict(set)
    for path in sorted(directory.glob("*.dat")):
        try:
            records = fields(path.read_bytes()).get((2, 2), ())
            for record in records:
                outer = fields(record)
                # Futures and stocks can share an internal numeric code.
                if first(outer, 3, 0) != 8:
                    continue
                code = first(outer, 2, 0)
                details = fields(first(outer, 7, 2, b""))
                symbol = first(details, 3, 2, b"").decode("ascii", errors="replace")
                if code is not None and CONTRACT.fullmatch(symbol):
                    candidates[code].add(symbol.lower())
        except ValueError as error:
            print(f"wh6: {path}: {error}", file=sys.stderr)
    if not candidates:
        raise ValueError(f"no futures contracts found in {directory}")
    return candidates


def read_cache(path, period):
    data = path.read_bytes()
    if period in CALENDAR_PERIODS:
        record = CALENDAR_BAR
        body = memoryview(data)
        if len(body) % record.size:
            raise ValueError(f"{path}: incomplete {period} record")
    else:
        record = BAR
        body = memoryview(data)[COUNT.size:]
        if len(data) < COUNT.size:
            raise ValueError(f"{path}: missing record-count header")
        count, = COUNT.unpack_from(data)
        if len(body) != count * record.size:
            raise ValueError(f"{path}: header expects {count} records, found {len(body)} payload bytes")

    previous = 0
    for row in record.iter_unpack(body):
        epoch, opened, close, high, low, volume, interest, settle, tail_ratio = row[:9]
        if not epoch and not any(row):
            continue
        if epoch <= previous:
            raise ValueError(f"{path}: cache timestamps are not strictly increasing at {epoch}")
        previous = epoch
        stamp = datetime.fromtimestamp(epoch, BEIJING)
        yield (stamp, opened, high, low, close, volume, interest, settle, tail_ratio)


def date_bound(value, *, end=False):
    stamp = datetime.fromisoformat(value)
    if end and len(value) == 10:
        stamp = datetime.combine(stamp.date(), time.max)
    return stamp.replace(tzinfo=BEIJING) if stamp.tzinfo is None else stamp.astimezone(BEIJING)


def select_rows(path, period, args):
    start = date_bound(args.since) if args.since else None
    end = date_bound(args.until, end=True) if args.until else None
    if start is not None and end is not None and start > end:
        raise ValueError("--since is after --until")
    rows = [
        row for row in read_cache(path, period)
        if (start is None or row[0] >= start) and (end is None or row[0] <= end)
    ]
    return rows[-args.tail:] if args.tail is not None else rows


def write_csv(destination, headers, rows, protected_root=None):
    output = destination.resolve()
    if protected_root is not None and output.is_relative_to(protected_root.resolve()):
        raise ValueError(f"output must be outside the WH6 installation: {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    stream = destination.open("x", newline="", encoding="utf-8-sig")
    try:
        with stream:
            writer = csv.writer(stream)
            writer.writerow(headers)
            writer.writerows(rows)
    except BaseException:
        destination.unlink(missing_ok=True)
        raise


def write_bars(destination, rows, raw, protected_root=None):
    write_csv(
        destination,
        (*COLUMNS, "tail_ratio") if raw else COLUMNS,
        ((row[0].strftime("%Y-%m-%d %H:%M:%S"), *row[1:]) if raw else
         (row[0].strftime("%Y-%m-%d %H:%M:%S"), *row[1:-1]) for row in rows),
        protected_root,
    )
    print(f"{destination}: {len(rows)} rows")


def cache_files(root, market):
    data = root / "Data"
    if not data.is_dir():
        raise ValueError(f"Data directory missing: {data}")
    for path in sorted(data.glob("*/*/*.dat")):
        directory, period, _ = path.relative_to(data).parts
        market_matches = market is None or directory.upper() == market.upper()
        if market_matches and path.stem.isascii() and path.stem.isdecimal() and period in PERIOD_ORDER:
            yield directory, period, int(path.stem), path


def find_contracts(root, market, symbol):
    contracts = load_contracts(root / "WHData" / "CodeTable")
    for venue, period, code, path in cache_files(root, market):
        names = contracts.get(code, set())
        if len(names) != 1:
            if symbol and symbol in names:
                raise ValueError(f"ambiguous CodeTable code {code}: {', '.join(sorted(names))}")
            continue
        name, = names
        if not symbol or symbol in name:
            yield venue, period, code, name, path


def run(args):
    if args.command == "decode":
        rows = select_rows(args.input, args.period, args)
        write_bars(args.output, rows, args.raw)
        return

    if args.command == "init-smb":
        init_smb()
        return
    root = resolve_root(args.root)
    if root is None:
        raise ValueError("initialize SMB with init-smb or specify --root / WH6_ROOT")
    if args.command == "mount":
        print(root)
        return
    symbol = args.contract.lower() if args.contract else None
    entries = find_contracts(root, args.market, symbol)
    if args.command == "export":
        if not args.since and not args.full:
            raise ValueError("set --since to the contract's valid start, or --full to export the complete cache slot")
        available = defaultdict(list)
        for venue, period, _, name, path in entries:
            if name == symbol:
                available[period].append((venue, path))
        if not available:
            raise ValueError(f"no cached periods for {symbol}")
        periods = sorted(available, key=PERIOD_ORDER.get) if args.all else args.periods
        staged = []
        for period in dict.fromkeys(periods):
            matches = available.get(period, ())
            if not matches:
                raise ValueError(f"no {period} cache for {symbol}")
            if len(matches) != 1:
                locations = ", ".join(venue for venue, _ in matches)
                raise ValueError(f"multiple {period} caches for {symbol} in {locations}; choose --market")
            destination = args.output / f"{symbol}_{period}.csv"
            if destination.exists():
                raise FileExistsError(destination)
            staged.append((destination, select_rows(matches[0][1], period, args)))
        for destination, rows in staged:
            write_bars(destination, rows, args.raw, root)
        return

    def summaries():
        for venue, period, code, name, path in entries:
            rows = list(read_cache(path, period))
            if rows:
                yield (
                    venue, name, code, period, len(rows),
                    rows[0][0].strftime("%Y-%m-%d %H:%M:%S"),
                    rows[-1][0].strftime("%Y-%m-%d %H:%M:%S"), path.relative_to(root),
                )

    headers = ("market", "contract", "wh6_code", "period", "rows", "first_time_beijing", "last_time_beijing", "source_file")
    if args.command == "catalog":
        write_csv(args.output, headers, summaries(), root)
    else:
        writer = csv.writer(sys.stdout)
        writer.writerow(headers)
        writer.writerows(summaries())


def positive_int(value):
    parsed = int(value)
    if parsed <= 0:
        raise argparse.ArgumentTypeError("must be greater than zero")
    return parsed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, help="explicit installation directory; bypass automatic SMB mount")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("init-smb", help="install fixed read-only Windows SMB mount authorization")
    commands.add_parser("mount", help="ensure WH6 root is accessible and print it")
    listing = commands.add_parser("list", help="list cached futures and time ranges")
    listing.add_argument("contract", nargs="?")
    catalog = commands.add_parser("catalog", help="write the cache catalog to CSV")
    catalog.set_defaults(contract=None)
    catalog.add_argument("-o", "--output", type=Path, required=True)
    export = commands.add_parser("export", help="find and export cached periods by contract")
    export.add_argument("contract")
    export.add_argument("periods", nargs="*", metavar="PERIOD")
    export.add_argument("--all", action="store_true", help="export every cached period")
    export.add_argument("--full", action="store_true", help="allow export of the complete reused cache slot")
    export.add_argument("-o", "--output", type=Path, required=True)
    decode = commands.add_parser("decode", help="export an individual archived DAT file")
    decode.add_argument("input", type=Path)
    decode.add_argument("period", choices=PERIODS)
    decode.add_argument("-o", "--output", type=Path, required=True)
    for command in (listing, catalog, export):
        command.add_argument("--market", help="WH6 Data subdirectory, for example SHME or DCE")
    for command in (export, decode):
        command.add_argument("--since", help="first Beijing date or timestamp, inclusive")
        command.add_argument("--until", help="last Beijing date or timestamp, inclusive")
        command.add_argument("--tail", type=positive_int, help="last N rows after date filtering")
        command.add_argument("--raw", action="store_true", help="include the trailing float as tail_ratio")
    args = parser.parse_args()
    if args.command == "export":
        if args.all == bool(args.periods):
            parser.error("choose one or more periods or --all")
        if unknown := set(args.periods) - PERIOD_ORDER.keys():
            parser.error(f"unknown periods: {', '.join(sorted(unknown))}")
    try:
        run(args)
    except (OSError, ValueError, OverflowError, subprocess.SubprocessError) as error:
        parser.exit(1, f"wh6: {error}\n")


if __name__ == "__main__":
    main()
