#!/usr/bin/env python3
"""RB and Y historical GM/WH6 Bar evidence; no Tick synthesis or production publication."""
import argparse
import csv
import json
import os
import sys
from collections import Counter, defaultdict
from functools import lru_cache
from datetime import date, datetime, time, timedelta
from decimal import Decimal, InvalidOperation
from importlib.metadata import version
from pathlib import Path

import goldminer_tool as gm

FREQUENCIES = ("60s", "1d")


def research_identity(symbol):
    # This is an evidence-tool scope, not production Adapter Bar admission.
    exchange, raw, product, delivery = gm.futures_identity(symbol)
    if (exchange, product) not in (("SHFE", "rb"), ("DCE", "y")) or len(delivery) != 4:
        raise ValueError("historical Bar research supports only SHFE.rbNNNN or DCE.yNNNN")
    return exchange, raw


def scope(symbol, day, instrument):
    exchange, raw = research_identity(symbol)
    facts = gm.instrument_facts(instrument, raw, exchange)
    if not facts[4] <= day.strftime("%Y%m%d") <= facts[5]:
        raise ValueError("instrument lifetime does not cover day")
    calendar = gm.plans(symbol, day)
    phases = calendar[day]
    windows = [(a+i*gm.MIN, a+(i+1)*gm.MIN)
               for a,b,k in phases if k == "continuous"
               for i in range((b-a)//gm.MIN)]
    if not windows:
        raise ValueError("no continuous minute windows")
    return phases, windows, facts


def input_paths(symbol, instrument, day):
    exchange, _ = research_identity(symbol)
    root = gm.ROOT / "config/calendar" / exchange
    if not (root/f"{day.year}.toml").is_file():
        raise ValueError("missing annual calendar")
    return {"instrument": instrument, "schedule": root / "schedule.toml",
            "calendar_reader": gm.ROOT/"tests/regression/compare-joinquant-wh6.py",
            **{p.name:p for p in sorted(root.glob("[0-9][0-9][0-9][0-9].toml"))}}


def hashes(paths):
    return {k: gm.sha(p) for k,p in paths.items()}


def requests(phases, day):
    # Daily label semantics have not been established; retain raw bob/eob.
    return {"60s": (phases[0][0], phases[-1][1]),
            "1d": (datetime.combine(day, time.min, gm.TZ),
                   phases[-1][1])}


def sdk_history():
    original = sys.path[:]
    script = str(Path(__file__).resolve().parent)
    try:
        sys.path[:] = [p for p in sys.path if str(Path(p).resolve()) != script]
        from gm.api import history, set_serv_addr, set_token, ADJUST_NONE
    finally:
        sys.path[:] = original
    addr = gm.resolve_serv_addr()
    gm.ensure_terminal(addr)
    set_serv_addr(addr)
    set_token(gm.load_token())
    def query(symbol, frequency, start, end):
        return history(symbol=symbol, frequency=frequency,
                       start_time=start.strftime("%Y-%m-%d %H:%M:%S"),
                       end_time=end.strftime("%Y-%m-%d %H:%M:%S"),
                       adjust=ADJUST_NONE, fill_missing=None, df=False)
    return query


def download(symbol, day, instrument, out, query=None):
    paths = input_paths(symbol, instrument, day)
    initial = hashes(paths)
    phases, windows, _ = scope(symbol, day, instrument)
    if datetime.now(gm.TZ) <= windows[-1][1]:
        raise ValueError("selected trading day has not closed")
    if hashes(paths) != initial:
        raise ValueError("scope changed")
    out.mkdir(parents=True, exist_ok=False)
    manifest = {"schema_version":1,"tool_sha256":gm.sha(Path(__file__)), "symbol": symbol, "day": day, "status": "running",
                "sdk": version("gm") if query is None else "fixture",
                "input_sha256": initial, "pages": {}, "repair_authorized": False}
    gm.write_json(out / "manifest.json", manifest)
    try:
        query = sdk_history() if query is None else query
        for frequency, (a,b) in requests(phases, day).items():
            print("GM bar request", symbol, frequency, a, b, flush=True)
            try:
                rows = query(symbol, frequency, a,b)
                if not isinstance(rows, list) or any(not isinstance(r, dict) for r in rows):
                    raise ValueError("expected SDK list of bar dictionaries")
            except Exception as exc:
                error={"start":a,"end":b,"error_type":type(exc).__name__}
                status=getattr(exc,"status",None)
                if type(status) is int:
                    error["sdk_status"]=status
                manifest["pages"][frequency]=error
                print("GM bar request failed",frequency,error["error_type"],error.get("sdk_status",""),flush=True)
                gm.write_json(out/"manifest.json",manifest)
                continue
            path = out / f"{frequency}.jsonl"
            with path.open("x") as f:
                for row in rows:
                    f.write(json.dumps(row, default=str, ensure_ascii=False) + "\n")
            manifest["pages"][frequency] = {"start": a, "end": b, "file": path.name,
                                            "rows": len(rows), "sha256": gm.sha(path)}
            gm.write_json(out / "manifest.json", manifest)
        if hashes(paths) != initial:
            raise ValueError("scope changed during request")
        manifest["status"] = ("downloaded_not_validated" if all("sha256" in p for p in manifest["pages"].values())
                              else "partial_download")
    except Exception as exc:
        # Do not include raw SDK error messages; they can contain credentials.
        manifest.update(status="error", error_type=type(exc).__name__)
        raise RuntimeError(f"GM bar download failed: {type(exc).__name__}") from None
    finally:
        gm.write_json(out / "manifest.json", manifest)


def source_time(value):
    t = datetime.fromisoformat(str(value))
    if t.tzinfo is None or t.utcoffset() is None:
        raise ValueError("missing SDK timestamp offset")
    return t.astimezone(gm.TZ)


def ohlcv(row, tick):
    v = tuple(gm.dec(row[f]) for f in gm.FIELDS)
    o,h,l,c,q = v
    if not (0 < l <= min(o,c) <= max(o,c) <= h
            and q >= 0 and q == int(q)
            and all(p % tick == 0 for p in v[:4])):
        raise ValueError("OHLCV outside exact price/volume domain")
    return v


def interest(value, maximum=Decimal("18446744073")):
    if value is None or value == "":
        return "missing", None
    try:
        value = Decimal(str(value))
    except InvalidOperation:
        return "invalid_encoding", None
    if not value.is_finite():
        return "nonfinite", None
    if float(value) == sys.float_info.max:
        return "dbl_max", None
    if value < 0:
        return "negative", None
    if value != value.to_integral_value():
        return "fractional", None
    if value > maximum:
        return "out_of_range", None
    return ("zero" if value == 0 else "positive_integer"), value


def audit_native_open_interest(root, out):
    captures = sorted(root.rglob("events.jsonl"))
    identities = defaultdict(set)
    files = []
    for path in captures:
        contains_quotes = False
        for line in path.open():
            event = json.loads(line)
            row = event.get("data")
            if not isinstance(row, dict):
                continue
            if event["kind"] == "instrument" and event.get("error_id") in (None, 0):
                if row.get("InstrumentID") and row.get("ExchangeID"):
                    identities[row["InstrumentID"]].add(row["ExchangeID"])
            if event["kind"] == "quote_snapshot" and event.get("domain") in (None, "MD"):
                contains_quotes = True
        if contains_quotes:
            files.append(path)

    @lru_cache
    def phases(exchange, symbol, day):
        try:
            return gm.plans(f"{exchange}.{symbol}", day)[day]
        except (ValueError, FileNotFoundError, KeyError):
            return ()

    counts = defaultdict(Counter)
    time_ranges = {}
    inputs = {}
    for path in files:
        request = path.with_name("capture-request.json")
        if not request.is_file():
            request = path.with_name("summary.json")
        provenance = json.loads(request.read_text()) if request.is_file() else {}
        environment = provenance.get("environment", "unknown")
        sdk = provenance.get("sdk_version", "unknown")
        key = str(path)
        inputs[key] = {"sha256": gm.sha(path), "sdk_version": sdk, "environment": environment}
        for line in path.open():
            event = json.loads(line)
            row = event.get("data")
            if event["kind"] != "quote_snapshot" or event.get("domain") not in (None, "MD") or not isinstance(row, dict):
                continue
            symbol = row.get("InstrumentID", "")
            markets = identities[symbol]
            exchange = row.get("ExchangeID")
            identity = "raw_exchange"
            if not exchange:
                exchange = next(iter(markets)) if len(markets) == 1 else "unknown"
                identity = "local_definition" if exchange != "unknown" else "unknown"
            day = row.get("TradingDay", "")
            phase = "unknown_calendar_or_time"
            try:
                stamp = datetime.strptime(f"{row['ActionDay']} {row['UpdateTime']}", "%Y%m%d %H:%M:%S").replace(tzinfo=gm.TZ)
                stamp += timedelta(milliseconds=row["UpdateMillisec"])
                plan = phases(exchange, symbol, datetime.strptime(day, "%Y%m%d").date())
                if plan:
                    phase = next(("phase_close" for _, end, name in plan if stamp == end and name == "continuous"),
                        next((name for start, end, name in plan if start <= stamp < end),
                             "post_close" if stamp > plan[-1][1] else "outside_session"))
            except (ValueError, TypeError, KeyError):
                stamp = None
            bucket = (key, exchange, identity, symbol, day, phase)
            counts[bucket][interest(row.get("OpenInterest"))[0]] += 1
            if stamp is not None:
                low, high = time_ranges.get(bucket, (stamp, stamp))
                time_ranges[bucket] = (min(low, stamp), max(high, stamp))
    rows = []
    totals = defaultdict(Counter)
    for bucket, classes in sorted(counts.items()):
        path, exchange, identity, symbol, day, phase = bucket
        rows.append(dict(path=path, exchange=exchange, exchange_evidence=identity, symbol=symbol,
                         trading_day=day, phase=phase, source_time=time_ranges.get(bucket),
                         frames=sum(classes.values()), classes=classes))
        totals[(inputs[path]["environment"], inputs[path]["sdk_version"], exchange)].update(classes)
    summary = [{"environment": env, "sdk_version": sdk, "exchange": market, "classes": classes}
               for (env, sdk, market), classes in sorted(totals.items())]
    out.mkdir(parents=True, exist_ok=False)
    gm.write_json(out / "native.json", {"inputs": inputs, "groups": rows, "summary": summary})
    print(json.dumps(summary, indent=2))
    return bool(rows)


def group(index, key, row):
    index.setdefault(key, []).append(row)


def compare_key(left, right, left_source="gm", right_source="wh6"):
    if len(left) > 1 and any(x != left[0] for x in left[1:]):
        return f"{left_source}_conflict", []
    if len(right) > 1 and any(x != right[0] for x in right[1:]):
        return f"{right_source}_conflict", []
    if len(left) > 1:  # Vendor rows are not deduplicated even if identical.
        return f"{left_source}_duplicate", []
    if len(right) > 1:
        return f"{right_source}_duplicate", []
    if not left or not right:
        return ("both_absent" if not left and not right else
                f"missing_{left_source}" if not left else f"missing_{right_source}"), []
    diff = [k for k,a,b in zip(gm.FIELDS,left[0],right[0]) if a != b]
    return ("different" if diff else "match"), diff


def audit(symbol, day, instrument, downloaded, wh6, out, native=None):
    exchange, raw = research_identity(symbol)
    # The existing recorded replay entry point admits only SHFE and its CSV
    # does not carry a contract identity. Do not accept that evidence as Y.
    if native is not None and exchange != "SHFE":
        raise ValueError("native replay comparison is not admitted for DCE Y")
    paths = input_paths(symbol, instrument, day)
    paths["manifest"] = downloaded / "manifest.json"
    if native is not None:
        paths["native_replay"] = native
    initial = hashes(paths)
    m = json.loads(paths["manifest"].read_text())
    phases, windows, facts = scope(symbol, day, instrument)
    if (m["schema_version"] != 1 or m["symbol"] != symbol or m["day"] != day.isoformat()
            or m["status"] not in ("downloaded_not_validated","partial_download")
            or m["input_sha256"] != {k:v for k,v in initial.items() if k not in ("manifest", "native_replay")}
            or set(m["pages"]) != set(FREQUENCIES) or m["repair_authorized"] is not False):
        raise ValueError("download scope or source hashes differ")
    tick = facts[-1]
    gm_rows, refs = {f:{} for f in FREQUENCIES}, {f:{} for f in FREQUENCIES}
    vendor_oi = {source: {f: {} for f in FREQUENCIES} for source in ("gm", "wh6")}
    labels, invalid = [], []
    expected = set(windows)
    close = windows[-1][1]
    for frequency, (a,b) in requests(phases, day).items():
        page = m["pages"][frequency]
        if (gm.stamp(page["start"]),gm.stamp(page["end"])) != (a,b):
            raise ValueError("bar request scope differs")
        if "error_type" in page:
            invalid.append({"source":"gm","frequency":frequency,"reason":page["error_type"]})
            continue
        path = downloaded / f"{frequency}.jsonl"
        paths[frequency] = path
        initial[frequency] = gm.sha(path)
        if (page["file"] != path.name or initial[frequency] != page["sha256"]
                or (gm.stamp(page["start"]), gm.stamp(page["end"])) != (a,b)):
            raise ValueError("bar page scope/checksum differs")
        rows = [json.loads(line) for line in path.read_text().splitlines()]
        if len(rows) != page["rows"]:
            raise ValueError("bar row count differs")
        previous_eob = None
        for i,row in enumerate(rows,1):
            try:
                if row["symbol"] != symbol:
                    raise ValueError("wrong instrument")
                bob,eob = map(source_time,(row["bob"],row["eob"]))
                if frequency == "60s" and bob >= eob:
                    raise ValueError("nonpositive bar duration")
                if previous_eob is not None and eob < previous_eob:
                    raise ValueError("regressing end label")
                previous_eob=eob
                value = ohlcv(row,tick)
                if frequency == "60s":
                    key = (bob,eob)
                    if key not in expected:
                        raise ValueError("bar not exact planned minute")
                else:
                    # Compare the observed GM business-day label or a window
                    # spanning the first continuous minute through the close.
                    labels.append({"source":"gm","row":i,"bob":bob,"eob":eob})
                    if not (bob == eob == datetime.combine(day, time.min, gm.TZ)
                            or (eob == close and bob <= windows[0][0])):
                        raise ValueError("daily label/coverage unresolved")
                    key = day
                group(gm_rows[frequency],key,value)
                group(vendor_oi["gm"][frequency], key, (eob, *interest(row.get("position"))))
            except (KeyError,TypeError,ValueError,ArithmeticError) as exc:
                invalid.append({"source":"gm","frequency":frequency,"row":i,"reason":str(exc)})
    for frequency, suffix in (("60s","min1"),("1d","day")):
        for p in sorted(wh6.rglob(f"{raw}_{suffix}.csv")):
            name = "wh6/"+str(p.relative_to(wh6))
            paths[name]=p
            initial[name]=gm.sha(p)
            for i,row in enumerate(gm.csv_rows(p),1):
                t=gm.stamp(row["datetime"])
                if frequency=="60s":
                    key=(t,t+gm.MIN)
                    if key not in expected:
                        continue
                else:
                    if t.date()!=day and t not in {a for a,_ in windows}:
                        continue
                    labels.append({"source":"wh6","file":name,"row":i,"label":t})
                    if t!=close:
                        continue
                    key=day
                try:
                    group(refs[frequency],key,ohlcv(row,tick))
                    group(vendor_oi["wh6"][frequency], key, (t, *interest(row.get("open_interest"))))
                except (KeyError,ValueError,ArithmeticError) as exc:
                    invalid.append({"source":"wh6","file":name,"row":i,"reason":str(exc)})
    native_rows = {f: {} for f in FREQUENCIES}
    if native is not None:
        with native.open(encoding="utf-8", newline="") as stream:
            for row in csv.DictReader(stream):
                period = row["period_minutes"]
                if period not in ("1", "1440"):
                    continue
                nanoseconds = int(row["end_ns"])
                # Windows in this 1m/1d oracle close on a whole second.
                if nanoseconds % 10**9:
                    raise ValueError("Non-second native window end")
                eob = datetime.fromtimestamp(nanoseconds // 10**9, gm.TZ)
                if period == "1":
                    f, key = "60s", (eob - gm.MIN, eob)
                    if key not in expected:
                        continue
                else:
                    f, key = "1d", day
                    if eob != close:
                        continue
                group(native_rows[f], key, (eob, ohlcv(row, tick), *interest(row["open_interest"])))
    if hashes(paths)!=initial:
        raise ValueError("input changed during audit")
    counts, oi_counts, native_counts, comparisons = {}, {}, {}, []
    for f,keys in (("60s",windows),("1d",[day])):
        counter=Counter()
        oi_counter=Counter()
        native_counter = {source: Counter() for source in ("gm", "wh6")}
        for key in keys:
            l,r=gm_rows[f].get(key,[]),refs[f].get(key,[])
            status,diff=compare_key(l,r)
            # Absence is not evidence of coverage. Preserve observed conflicts.
            if status in ("both_absent", "missing_gm", "missing_wh6"):
                status = ("gm_request_failed" if "error_type" in m["pages"][f]
                          else "coverage_unproven")
            counter[status]+=1
            gm_oi, wh6_oi = (vendor_oi[source][f].get(key, []) for source in ("gm", "wh6"))
            if len(gm_oi) != 1 or len(wh6_oi) != 1 or gm_oi[0][2] is None or wh6_oi[0][2] is None:
                oi_status = "missing_or_uncomparable"
            else:
                oi_status = "match" if gm_oi[0][2] == wh6_oi[0][2] else "different"
            oi_counter[oi_status] += 1
            native_result = {}
            for source, values, source_oi in (("gm", l, gm_oi), ("wh6", r, wh6_oi)):
                left = native_rows[f].get(key, [])
                ref = source_oi[0][2] if len(source_oi) == 1 else None
                if len(left) != 1 or ref is None or left[0][3] is None:
                    result = "missing_or_uncomparable"
                else:
                    result = "match" if left[0][3] == ref else "different"
                ohlc_status, ohlc_diff = compare_key([value[1] for value in left], values, "native", source)
                native_result[source] = {"open_interest_status": result, "ohlcv_status": ohlc_status,
                                         "ohlcv_different_fields": ohlc_diff}
                native_counter[source][result] += 1
            comparisons.append({"frequency":f,"key":key,"status":status,
                                "native":native_rows[f].get(key,[]),"native_vs_reference":native_result,
                                "open_interest_status":oi_status,"gm_oi":gm_oi,"wh6_oi":wh6_oi,
                                "different_fields":diff,"gm":l,"wh6":r})
        counts[f]=dict(counter)
        oi_counts[f]=dict(oi_counter)
        native_counts[f] = native_counter
    # Direct daily and minute aggregate are separate observations.
    aggregate = {"status":"INCOMPLETE_MINUTES_OR_DAILY"}
    observed = [gm_rows["60s"][k][0] for k in windows
                if len(gm_rows["60s"].get(k, [])) == 1]
    if observed and len(gm_rows["1d"].get(day, [])) == 1:
        combined = (observed[0][0], max(x[1] for x in observed),
                    min(x[2] for x in observed), observed[-1][3], sum(x[4] for x in observed))
        daily = gm_rows["1d"][day][0]
        aggregate.update(observed_minute_aggregate=combined, direct_daily=daily,
                         observed_minutes=len(observed), expected_minutes=len(windows),
                         different_fields=[k for k,a,b in zip(gm.FIELDS,combined,daily) if a!=b])
    if (all(len(gm_rows["60s"].get(k,[]))==1 for k in windows)
            and len(gm_rows["1d"].get(day,[]))==1):
        v=[gm_rows["60s"][k][0] for k in windows]
        combined=(v[0][0],max(x[1] for x in v),min(x[2] for x in v),v[-1][3],sum(x[4] for x in v))
        daily=gm_rows["1d"][day][0]
        aggregate={"status":"match" if combined==daily else "different",
                   "minute_aggregate":combined,"direct_daily":daily,
                   "different_fields":[k for k,a,b in zip(gm.FIELDS,combined,daily) if a!=b]}
    # A match is only an observed reference agreement, not production finality.
    status=("OBSERVED_MATCH" if not invalid and counts["60s"]=={"match":len(windows)}
            and counts["1d"]=={"match":1} else "DIAGNOSTIC_ONLY")
    out.mkdir(parents=True,exist_ok=False)
    gm.write_json(out/"comparisons.json",comparisons)
    gm.write_json(out/"labels.json",labels)
    gm.write_json(out/"invalid.json",invalid)
    report={"status":status,"symbol":symbol,"day":day,"counts":counts,
            "open_interest_counts":oi_counts,"native_open_interest_counts":native_counts if native else None,"invalid_rows":len(invalid),"minute_vs_daily":aggregate,"daily_labels":labels,
            "input_sha256":initial,"tool_sha256":gm.sha(Path(__file__)),
            "historical_provider_authorized":False,"repair_authorized":False,
            "daily_finality":"NOT_ESTABLISHED","availability":"NOT_ESTABLISHED"}
    gm.write_json(out/"summary.json",report)
    print(json.dumps(report,default=str,indent=2),flush=True)
    return report


def main():
    p=argparse.ArgumentParser(description=__doc__)
    sub=p.add_subparsers(dest="command",required=True)
    for name in ("download","audit"):
        q=sub.add_parser(name)
        q.add_argument("--symbol",required=True)
        q.add_argument("--trading-day",required=True,type=date.fromisoformat)
        q.add_argument("--instrument",required=True,type=gm.nonempty_path)
        q.add_argument("--out",required=True,type=gm.nonempty_path)
        if name=="audit":
            q.add_argument("--download",required=True,type=gm.nonempty_path)
            q.add_argument("--wh6",required=True,type=gm.nonempty_path)
            q.add_argument("--native-replay",type=gm.nonempty_path)
    native = sub.add_parser("native-open-interest")
    native.add_argument("--root", required=True, type=Path)
    native.add_argument("--out", required=True, type=Path)
    a=p.parse_args()
    os.umask(0o077)
    if a.command=="native-open-interest":
        return 0 if audit_native_open_interest(a.root, a.out) else 1
    if a.command=="download":
        download(a.symbol,a.trading_day,a.instrument,a.out)
    else:
        audit(a.symbol,a.trading_day,a.instrument,a.download,a.wh6,a.out,a.native_replay)
    return 0


if __name__=="__main__":
    sys.exit(main())
