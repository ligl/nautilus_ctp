#!/usr/bin/env python3
"""First-scope RB native GM bar evidence; no Tick synthesis or production publication."""
import argparse
import json
import os
import sys
from collections import Counter
from datetime import date, datetime, time
from importlib.metadata import version
from pathlib import Path

import goldminer_tool as gm

FREQUENCIES = ("60s", "1d")


def scope(symbol, day, instrument):
    raw = gm.rb_symbol(symbol)
    facts = gm.instrument_facts(instrument, raw)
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


def input_paths(instrument, day):
    root = gm.ROOT / "config/calendar/SHFE"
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
    paths = input_paths(instrument, day)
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


def group(index, key, row):
    index.setdefault(key, []).append(row)


def compare_key(left, right):
    if len(left) > 1 and any(x != left[0] for x in left[1:]):
        return "gm_conflict", []
    if len(right) > 1 and any(x != right[0] for x in right[1:]):
        return "wh6_conflict", []
    if len(left) > 1:  # Vendor rows are not deduplicated even if identical.
        return "gm_duplicate", []
    if not left or not right:
        return ("both_absent" if not left and not right else
                "missing_gm" if not left else "missing_wh6"), []
    diff = [k for k,a,b in zip(gm.FIELDS,left[0],right[0]) if a != b]
    return ("different" if diff else "match"), diff


def audit(symbol, day, instrument, downloaded, wh6, out):
    paths = input_paths(instrument, day)
    paths["manifest"] = downloaded / "manifest.json"
    initial = hashes(paths)
    m = json.loads(paths["manifest"].read_text())
    phases, windows, facts = scope(symbol, day, instrument)
    if (m["schema_version"] != 1 or m["symbol"] != symbol or m["day"] != day.isoformat()
            or m["status"] not in ("downloaded_not_validated","partial_download")
            or m["input_sha256"] != {k:v for k,v in initial.items() if k!="manifest"}
            or set(m["pages"]) != set(FREQUENCIES) or m["repair_authorized"] is not False):
        raise ValueError("download scope or source hashes differ")
    tick = facts[-1]
    gm_rows, refs = {f:{} for f in FREQUENCIES}, {f:{} for f in FREQUENCIES}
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
            except (KeyError,TypeError,ValueError,ArithmeticError) as exc:
                invalid.append({"source":"gm","frequency":frequency,"row":i,"reason":str(exc)})
    raw = gm.rb_symbol(symbol)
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
                except (KeyError,ValueError,ArithmeticError) as exc:
                    invalid.append({"source":"wh6","file":name,"row":i,"reason":str(exc)})
    if hashes(paths)!=initial:
        raise ValueError("input changed during audit")
    counts, comparisons = {}, []
    for f,keys in (("60s",windows),("1d",[day])):
        counter=Counter()
        for key in keys:
            l,r=gm_rows[f].get(key,[]),refs[f].get(key,[])
            status,diff=compare_key(l,r)
            # Absence is not evidence of coverage. Preserve observed conflicts.
            if status in ("both_absent", "missing_gm", "missing_wh6"):
                status = ("gm_request_failed" if "error_type" in m["pages"][f]
                          else "coverage_unproven")
            counter[status]+=1
            comparisons.append({"frequency":f,"key":key,"status":status,
                                "different_fields":diff,"gm":l,"wh6":r})
        counts[f]=dict(counter)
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
            "invalid_rows":len(invalid),"minute_vs_daily":aggregate,"daily_labels":labels,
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
    a=p.parse_args()
    os.umask(0o077)
    if a.command=="download":
        download(a.symbol,a.trading_day,a.instrument,a.out)
    else:
        audit(a.symbol,a.trading_day,a.instrument,a.download,a.wh6,a.out)
    return 0


if __name__=="__main__":
    sys.exit(main())
