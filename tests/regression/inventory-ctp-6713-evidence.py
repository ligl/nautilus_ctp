#!/usr/bin/env python3
"""Read-only inventory of local CTP 6.7.13 captures; not a production verifier."""
import argparse
import hashlib
import json
import re
from collections import Counter, defaultdict
from pathlib import Path

PIN = "f5d1e3244bb1e8831742e0efbe7a707780e39261"
VERSION = re.compile(r"^v6\.7\.13(?:$|[_ ])")
# Published hashes in the immutable historical reports; never infer a hash
# for a capture known only by its path. All paths are relative to the state root.
KNOWN = {
    "simnow/run-1795685959803677274-3": "00d4d5be5cc6f7d02bb2df13e601266a1adf89cf76bebc68e991cdcf195dbde7",
    "simnow/run-1795685994475508272-3": "63623fda575bd57efc479c876596b5baf166ffb4f5633d8972bfcd819ebf476d",
    "simnow/run-1795796117836940269-46": "10e4989b41455c23ab62e0ba586dc5f0f2c6ccd0531705c98dac3337ba6a1cbc",
    "simnow/run-1795796196187953466-247": "de4723ccdf769bdab9ab192136a487ea6e1719e523d3902bf52ae71619118b53",
    "simnow/run-1795859528498101440-310": "d9ac2d64f30dc5b1b6606d00dc5fb72fe4cdebe83c522d791ea1c0a6277be513",
    "simnow/run-1795876543100280362-3": "d4ef4869c968da834f26f7d92750922e0e03823c06ceadc3e2c73e468ed7738a",
    "simnow/run-1795876578845917616-25": "76c9e1beb3eefb148121fa0981ecd33b2657e4bccac7bee0cd6da05ad6f7b381",
    "simnow-first/run-1796016613241141993-113": "7fe37f76bbde5665366c9c1b4bc5e5a8f670d55b48cba59b0f0c8cfa1b9cd743",
    "simnow-first/run-1796016631944448946-137": "9552fafb17349aa7be7ad760b68a0c946e9b6dbbd43b940355e9a8e976345ed0",
    "simnow-first/run-1796043633145751686-918": None,
    "simnow-first/run-1796043683718570121-940": None,
    "simnow-first/run-1796050040480675826-8": None,
    "simnow-first/run-1796050281212023716-8": None,
    "simnow/run-1796050281247158760-6": None,
    "simnow-first/run-1796050517411510530-11": None,
    "simnow-first/run-1796050543882592444-192": None,
    "simnow-first/run-1796050571254687386-227": None,
    "simnow-first/run-1796268486418368210-6": None,
    "simnow-first/run-1796268509783755326-6": None,
}
KINDS = {"login", "order", "order_update", "trade", "trade_update", "position", "position_detail", "account", "commission_rate", "margin_rate", "broker_trading_params", "settlement_statement", "private_sequence", "front_info", "front_connected", "front_disconnected", "instrument", "quote_snapshot", "subscribe", "test_private_flow_configuration", "test_private_flow_capture_end", "quota_query_round_begin", "quota_query_round_end"}
FIELDS = {"OrderMemoBytes", "SessionReqSeq", "OrderSysIDBytes", "TradeIDBytes", "SequenceNo", "NotifySequence", "BrokerOrderSeq", "UpdateTime", "ActiveTime", "TradeSource", "InvestUnitID", "PositionDate", "LongFrozen", "ShortFrozen", "QryFreq", "FTDPkgFreq", "content_sha256", "OpenVolume", "CloseVolume", "CombPosition", "TasPosition"}


def sha_label(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) is not None


def inspect(run, root):
    name = run.relative_to(root).as_posix()
    result = {"run": name, "historical_reference": name in KNOWN}
    events = run / "events.jsonl"
    if not events.is_file():
        return {**result, "status": "MISSING_EVENTS"}
    summary_file = run / "summary.json"
    try:
        summary = json.loads(summary_file.read_bytes()) if summary_file.is_file() else None
        if summary is not None and not isinstance(summary, dict):
            raise ValueError("summary shape")
    except (OSError, ValueError):
        return {**result, "status": "INVALID_SUMMARY"}
    summary = summary or {}
    digest = hashlib.sha256()
    counts, fields, pairs = Counter(), Counter(), Counter()
    trade_facts = defaultdict(set)
    lines = errors = 0
    try:
        with events.open("rb") as stream:
            for raw in stream:
                digest.update(raw)
                lines += 1
                try:
                    event = json.loads(raw)
                    if not isinstance(event, dict):
                        raise ValueError("event shape")
                except ValueError:
                    errors += 1
                    continue
                kind = event.get("kind")
                kind = kind if isinstance(kind, str) and kind in KINDS else "other"
                counts[kind] += 1
                data = event.get("data")
                if not isinstance(data, dict):
                    continue
                fields.update(key for key in FIELDS if key in data and data[key] is not None)
                if kind in {"order", "order_update"}:
                    status, submit = data.get("OrderStatus"), data.get("OrderSubmitStatus")
                    status = status if isinstance(status, str) and len(status) == 1 and status in "012345abc" else "OTHER"
                    submit = submit if isinstance(submit, str) and len(submit) == 1 and submit in "0123456" else "OTHER"
                    pairs[f"{status}/{submit}"] += 1
                if kind in {"trade", "trade_update"}:
                    key = tuple(data.get(k) for k in ("ExchangeID", "InstrumentID", "TradingDay", "TradeID"))
                    names = ("OrderSysID", "Direction", "OffsetFlag", "HedgeFlag", "Price", "Volume", "TradeDate", "TradeTime")
                    facts = tuple(data.get(k) for k in names)
                    if all(isinstance(x, str) and x.strip() for x in key) and all(isinstance(x, (str, int, float)) and not isinstance(x, bool) for x in facts):
                        trade_facts[tuple(x.strip() for x in key)].add(facts)
    except OSError:
        return {**result, "status": "READ_ERROR"}
    actual_hash = digest.hexdigest()
    expected_hash = KNOWN.get(name)
    hash_status = "NOT_PUBLISHED" if expected_hash is None else "MATCH" if actual_hash == expected_hash else "MISMATCH"
    version_label = summary.get("sdk_version") == "6.7.13" and summary.get("environment") in ("simnow", "simnow-first")
    reported_versions = all(isinstance(summary.get(k), str) and VERSION.match(summary[k]) for k in ("md_api_version", "trader_api_version"))
    reported_hashes = all(sha_label(summary.get(k)) for k in ("md_library_sha256", "trader_library_sha256"))
    provenance = ("RUNTIME_VERSION_AND_HASH_REPORTED" if reported_versions and reported_hashes and summary.get("binding_revision") == PIN else "HISTORICAL_LABEL_ONLY") if version_label else "UNATTESTED_OR_OTHER_VERSION"
    structurally_complete = bool(summary) and summary.get("status") == "PASS" and summary.get("event_count") == lines and errors == 0 and lines > 0 and hash_status != "MISMATCH"
    candidate = structurally_complete and version_label and summary.get("mode") == "--read-only" and summary.get("orders_submitted") == 0 and summary.get("settlement_confirmed") is False
    result.update(status="INVENTORIED" if structurally_complete else "INCOMPLETE_OR_CONFLICT", events_sha256=actual_hash,
                  published_hash=hash_status, provenance=provenance, rows=lines, malformed_rows=errors,
                  counts=dict(sorted(counts.items())), field_presence=dict(sorted(fields.items())),
                  order_state_pairs=dict(sorted(pairs.items())), trade_keys_observed=len(trade_facts),
                  trade_key_candidate_conflicts=sum(len(v) > 1 for v in trade_facts.values()),
                  read_only_verifier_candidate=candidate)
    return result


def inventory(root):
    paths = set(KNOWN)
    if root.is_dir():
        paths.update(p.parent.relative_to(root).as_posix() for p in root.glob("simnow*/run-*/events.jsonl"))
        paths.update(p.parent.relative_to(root).as_posix() for p in root.glob("simnow*/run-*/summary.json"))
    runs = [inspect(root / name, root) for name in sorted(paths)]
    return {"schema": 1, "scope": "local CTP 6.7.13 capture inventory; no runtime acceptance", "root_present": root.is_dir(),
            "runs": runs, "counts": dict(Counter(r["status"] for r in runs)),
            "private_stream_coverage": "UNPROVEN", "global_identity_uniqueness": "UNPROVEN"}


def self_test():
    import tempfile
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        run = root / "simnow/run-test"
        run.mkdir(parents=True)
        raw = {"kind": "trade", "data": {"ExchangeID": "SHFE", "InstrumentID": "X", "TradingDay": "20261201", "TradeID": "private-id", "OrderSysID": "order", "Direction": "0", "OffsetFlag": "0", "HedgeFlag": "1", "Price": "1", "Volume": 1, "TradeDate": "20261201", "TradeTime": "09:00:00"}}
        altered = json.loads(json.dumps(raw))
        altered["data"]["Volume"] = 2
        (run / "events.jsonl").write_text(json.dumps(raw) + "\n" + json.dumps(altered) + "\n")
        summary = {"environment": "simnow", "sdk_version": "6.7.13", "status": "PASS", "event_count": 2, "mode": "--read-only", "orders_submitted": 0, "settlement_confirmed": False}
        (run / "summary.json").write_text(json.dumps(summary))
        observed = inspect(run, root)
        assert observed["read_only_verifier_candidate"] and observed["trade_key_candidate_conflicts"] == 1
        assert "private-id" not in json.dumps(observed)
        summary["sdk_version"] = "6.7.11"
        (run / "summary.json").write_text(json.dumps(summary))
        assert not inspect(run, root)["read_only_verifier_candidate"]
        summary["sdk_version"] = "6.7.13"
        summary["event_count"] = 3
        (run / "summary.json").write_text(json.dumps(summary))
        assert inspect(run, root)["status"] == "INCOMPLETE_OR_CONFLICT"
        assert inspect(root / next(iter(KNOWN)), root)["status"] == "MISSING_EVENTS"
    print("inventory self-test: PASS")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", nargs="?", type=Path, default=Path("test_data/local/evidence/captures"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        print(json.dumps(inventory(args.root.resolve()), ensure_ascii=False, indent=2, sort_keys=True))
