#!/usr/bin/env python3
"""Compare idealized close policies on a recorded native RB2701 continuous slice.

Research only. Recorded receipt time substitutes for local FIFO admission.
A subsequent-window snapshot indicates progress of this recorded ordered
stream, not exchange completeness. Exact phase-end events remain in the
final window. No production execution or wall-clock measurement.
"""
import argparse
import csv
import importlib.util
import json
from bisect import bisect_left
from collections import Counter
from datetime import datetime, timedelta
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "native_audit", Path(__file__).with_name("research-native-boundary-latency.py")
)
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)
common = native.common
MIN = common.MIN
HALF = timedelta(milliseconds=500)
WIDTH = 60_000_000_000


def load(capture, day, symbol, connection):
    samples = []
    previous = None
    with capture.open(encoding="utf-8") as stream:
        for line in stream:
            e = json.loads(line)
            if e.get("domain") != "MD" or native.connection_id(e) != connection:
                continue
            if e.get("error_id") not in (None, 0) or e.get("kind") in ("error", "front_disconnected"):
                raise ValueError("capture contains MD error/disconnection")
            r = e.get("data") or {}
            if e.get("kind") != "quote_snapshot" or r.get("InstrumentID", "").lower() != symbol:
                continue
            if r.get("TradingDay") != day.strftime("%Y%m%d"):
                continue
            if r.get("ExchangeID", "") not in ("", "SHFE"):
                raise ValueError("unexpected exchange")
            ms = int(r["UpdateMillisec"])
            if not 0 <= ms < 1000:
                raise ValueError("invalid source milliseconds")
            t = datetime.strptime(r["ActionDay"]+" "+r["UpdateTime"], "%Y%m%d %H:%M:%S").replace(tzinfo=common.TZ)
            t += timedelta(milliseconds=ms)
            receipt, volume = int(e["received_ns"]), int(r["Volume"])
            if min(receipt, volume) < 0 or (previous and (t < previous[0] or receipt < previous[1] or volume < previous[2])):
                raise ValueError("regressed or invalid capture time/counter")
            delta = 0 if previous is None else volume-previous[2]
            previous = (t, receipt, volume)
            price = common.number(str(r["LastPrice"])) if delta else None
            if delta and price <= 0:
                raise ValueError("invalid positive increment price")
            samples.append((t, receipt, delta, price))
    if not samples:
        raise ValueError("no matching snapshots")
    return samples


def allocate(t, profile, phase_end):
    if t == phase_end:
        return phase_end - MIN
    if profile == "half_second" and t.second == 59 and t.microsecond == 500000 and t + HALF < phase_end:
        t += HALF
    return t.replace(second=0, microsecond=0)


def aggregate(events, cutoff):
    selected = [(qty, price) for _, receipt, qty, price in events
                if qty and (cutoff is None or receipt <= cutoff)]
    if not selected:
        return None
    prices = [p for _, p in selected]
    return (prices[0], max(prices), min(prices), prices[-1], sum(q for q, _ in selected))


def close_at(end_ns, evidence_ns, grace_ms):
    # None grace means evidence-only, None evidence means unresolved.
    # Even an early following-window observation cannot publish before end.
    if grace_ms is None:
        return None if evidence_ns is None else max(end_ns, evidence_ns)
    deadline = end_ns + grace_ms * 1_000_000
    if evidence_ns is None:
        return deadline
    return min(deadline, max(end_ns, evidence_ns))


def compare(args, writer):
    start, finish = args.from_end, args.through_end
    day = args.trading_day
    phases = common.calendar()[day]
    matches = [(a,b) for a,b,kind in phases if kind=="continuous" and a < start-MIN and finish <= b]
    if start > finish or any(t.second or t.microsecond for t in (start,finish)) or len(matches)!=1:
        raise ValueError("use a fixed minute-aligned range inside one continuous phase, with an earlier baseline")
    a,b = matches[0]
    groups = native.inspect_capture(args.capture)
    connection = native.select_connection(groups, args.symbol, day, args.connection)
    all_samples = load(args.capture, day, args.symbol, connection)
    samples = [s for s in all_samples if a <= s[0] <= b]
    post_phase = next((s for s in all_samples if s[0] > b), None)
    if not samples or samples[0][0] >= start-MIN:
        raise ValueError("need a baseline before the first window")
    if finish < b and samples[-1][0] < finish:
        raise ValueError("need a later snapshot after the ordinary comparison range")
    if finish == b:
        for sample in samples:
            if sample[0] >= b-HALF:
                print("PHASE_END_SNAPSHOT", sample[0].isoformat(),
                      "receipt_ns", sample[1], "quantity", sample[2],
                      "price", sample[3], "excess_ns", sample[1]-common.ns(b))
        print("FIRST_POST_PHASE", post_phase)
        if not post_phase:
            print("WARNING: no post-phase snapshot; pure progress at final window remains unresolved")
        elif post_phase[2]:
            print("WARNING: positive cross-phase increment is not allocated by this probe")
        if samples[-1][0] < b:
            print("WARNING: no exact phase-end snapshot; observed data alone cannot establish finality")
    ref = {}
    for r in common.read_csv(args.wh6):
        end = common.stamp(r["datetime"]) + MIN
        if start <= end <= finish:
            if end in ref:
                raise ValueError("duplicate reference")
            ref[end] = common.values(r)
    n = int((finish-start)//MIN)+1
    print("CAPTURE", args.capture, "connection", connection, "phase snapshots", len(samples))
    print("WARNING: snapshot sequence only; subscription continuity not established by this probe")
    for profile in ("plain","half_second"):
        coordinates = [allocate(s[0],profile,b) for s in samples]
        if any(x>y for x,y in zip(coordinates,coordinates[1:])):
            raise ValueError("allocation order regressed")
        policies = [("retrospective", None), ("evidence",None)]
        for ms in (0,50,100,200,400,1000,2000):
            policies += [(f"clock_{ms}ms",ms)]
            if ms:
                policies += [(f"hybrid_{ms}ms",ms)]
        for policy, ms in policies:
            counts=Counter()
            lags=[]
            late=0
            total=0
            beyond_capture=0
            for i in range(n):
                end=start+i*MIN
                end_ns=common.ns(end)
                lo=bisect_left(coordinates,end-MIN)
                hi=bisect_left(coordinates,end)
                events=samples[lo:hi]
                evidence=samples[hi][1] if hi<len(samples) else None
                # Do not treat an exact phase-end snapshot as proof that
                # no more snapshots at that timestamp will arrive. For the
                # final window require a strictly later same-day observation
                # with no positive cross-phase increment. This is a candidate
                # source-progress trigger, not a delivery guarantee.
                if end == b:
                    evidence = post_phase[1] if post_phase and not post_phase[2] else None
                if policy=="retrospective":
                    cutoff=None
                elif policy.startswith("clock_"):
                    cutoff=end_ns+ms*1_000_000
                else:
                    cutoff=close_at(end_ns,evidence,ms)
                all_qty=sum(s[2] for s in events)
                total+=all_qty
                if cutoff is None and policy!="retrospective":
                    counts["unresolved"]+=1
                    writer.writerow((profile,policy,end.isoformat(),"unresolved", "", evidence, "", all_qty, "", ""))
                    continue
                if cutoff is not None and cutoff > all_samples[-1][1]:
                    beyond_capture += 1
                bar=aggregate(events,cutoff)
                accepted=bar[4] if bar else 0
                late+=all_qty-accepted
                right=ref.get(end)
                state=("both_absent" if bar is None and right is None else
                       "missing" if bar is None else "extra" if right is None else
                       "match" if bar==right else "different")
                counts[state]+=1
                lag=None if cutoff is None else cutoff-end_ns
                if lag is not None:
                    lags.append(lag)
                writer.writerow((profile,policy,end.isoformat(),state,cutoff,evidence,lag,
                                 all_qty,accepted,all_qty-accepted))
            print(profile,policy,dict(counts),"quantity",total,"late",late,
                  "publication_lag",native.summary(lags),
                  "cutoff_beyond_last_recorded_receipt",beyond_capture)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture",type=Path)
    parser.add_argument("--symbol",choices=("rb2701","rb2709"),default="rb2701")
    parser.add_argument("--trading-day",type=datetime.fromisoformat,required=True)
    parser.add_argument("--connection")
    parser.add_argument("--wh6",type=Path,required=True)
    parser.add_argument("--from-end",type=common.stamp,required=True)
    parser.add_argument("--through-end",type=common.stamp,required=True)
    parser.add_argument("--output",type=Path,required=True)
    args=parser.parse_args()
    args.trading_day=args.trading_day.date()
    import io
    buffer=io.StringIO()
    writer=csv.writer(buffer,lineterminator="\n")
    writer.writerow(("profile","policy","end","status","cutoff_ns","first_following_receipt_ns",
                     "publication_lag_ns","observed_quantity","accepted_quantity","late_quantity"))
    compare(args,writer)
    with args.output.open("x",encoding="utf-8",newline="") as stream:
        stream.write(buffer.getvalue())
