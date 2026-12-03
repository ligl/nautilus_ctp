"""Inject one MD outage into the four independently verified SimNow opening minutes."""
import argparse
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path

SECOND = 1_000_000_000
SHANGHAI = timezone(timedelta(hours=8))


def timestamp(quote):
    local = datetime.strptime(quote["ActionDay"] + quote["UpdateTime"], "%Y%m%d%H:%M:%S")
    return int(local.replace(tzinfo=SHANGHAI).timestamp()) * SECOND + quote["UpdateMillisec"] * 1_000_000


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("verified_spec", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    source = json.loads(args.verified_spec.read_text())
    case = next(c for c in source["cases"] if c["id"] == "simnow_night_minutes")
    start = case["sessions"][0]["start_ns"]
    disconnect = start + 70 * SECOND
    resumed = start + 140 * SECOND

    original = case["snapshots"]
    previous = [quote for quote in original if timestamp(quote) < disconnect]
    following = [quote for quote in original if timestamp(quote) >= resumed]
    assert timestamp(following[0]) == resumed
    stream = [{"snapshot": quote, "receive_ns": timestamp(quote)} for quote in previous]
    stream.append({"md_disconnected": True, "receive_ns": disconnect})
    stream.append({"snapshot": following[0], "receive_ns": resumed, "reconnect_baseline": True})
    # Preserve the old quote's exchange timestamp and change only delivery order.
    stream.append({"snapshot": previous[-3], "receive_ns": resumed + 1})
    stream.extend({"snapshot": quote, "receive_ns": timestamp(quote)} for quote in following[1:])
    stream.append({**stream[-1], "receive_ns": stream[-1]["receive_ns"] + 1})
    case.update(id="simnow_md_disconnect_and_rebase",
                reconnect_profile="DISCARD_INCOMPLETE_REBASE_VOLUME",
                snapshots=stream, expected=[case["expected"][0], case["expected"][3]],
                expected_contexts=[case["expected_contexts"][0], case["expected_contexts"][3]],
                expected_reconnect_stats={"disconnects": 1, "baselines": 1, "late": 1, "duplicates": 1},
                expected_md_health=[{"kind": "md_health", "quote_fresh": False, "ts_event": disconnect},
                                    {"kind": "md_health", "quote_fresh": True, "ts_event": resumed}])
    args.output.write_text(json.dumps({
        "origin": "captured_simnow_quotes_with_injected_disconnect_and_reordered_delivery",
        "raw_origin": source.get("source"),
        "omitted_quote_count": len(original) - len(previous) - len(following),
        "cases": [case],
    }) + "\n")


if __name__ == "__main__":
    main()
