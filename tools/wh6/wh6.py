#!/usr/bin/env python3
"""Export local WH6 futures chart caches to CSV."""

from __future__ import annotations

import argparse
import csv
import os
import re
import struct
import sys
from collections import defaultdict
from datetime import datetime, time, timedelta, timezone
from pathlib import Path

BEIJING = timezone(timedelta(hours=8))
PERIODS = ("sec10", "min1", "min3", "min5", "min15", "min30", "hour", "hour3", "day", "week", "month")
CALENDAR_PERIODS = {"day", "week", "month"}
PERIOD_ORDER = {period: index for index, period in enumerate(PERIODS)}
BAR = struct.Struct("<I8f")
CALENDAR_BAR = struct.Struct("<I8fB")
COUNT = struct.Struct("<I")
COLUMNS = ("datetime", "open", "high", "low", "close", "volume", "open_interest", "settle_or_vwap")
CONTRACT = re.compile(r"[A-Za-z]{1,12}[0-9]{2,8}")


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

    root = args.root
    if root is None:
        raise ValueError("set --root or WH6_ROOT to the WH6 installation directory")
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
    parser.add_argument("--root", type=Path, default=os.environ.get("WH6_ROOT"))
    commands = parser.add_subparsers(dest="command", required=True)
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
    except (OSError, ValueError, OverflowError) as error:
        parser.exit(1, f"wh6: {error}\n")


if __name__ == "__main__":
    main()
