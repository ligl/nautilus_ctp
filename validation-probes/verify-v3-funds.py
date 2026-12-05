#!/usr/bin/env python3
"""V3d offline arithmetic observations, not an account projection oracle."""
import argparse
from decimal import Decimal, ROUND_HALF_UP, localcontext
import hashlib
import json
from pathlib import Path
import runpy

CENT = Decimal("0.01")


def amount(row, key):
    value = Decimal(str(row[key]))
    if not value.is_finite() or abs(value) >= Decimal("1e30"):
        raise ValueError("unsupported numeric observation: " + key)
    return value


def observe(events):
    def rows(kind):
        return [e["data"] for e in events if e.get("domain") == "Trader"
                and e.get("kind") == kind and isinstance(e.get("data"), dict)]
    accounts = rows("account")
    if len(accounts) != 1:
        raise ValueError("expected one account observation")
    a = accounts[0]
    b, f, u = (amount(a, k) for k in ("Balance", "Available", "PositionProfit"))
    total = b - u
    locked = total - f
    margin = amount(a, "CurrMargin")
    frozen = sum(amount(a, k) for k in ("FrozenMargin", "FrozenCash", "FrozenCommission"))
    observed_fee = amount(a, "Commission")
    positions = rows("position")
    out = {
        "balance_candidate": {"total": total, "free": f, "locked": locked,
                              "legacy_parse_rejects": f < 0 or locked < 0},
        "available_residual_balance_minus_margin_frozen_available": b-margin-frozen-f,
        "margin": {"account_curr_margin": margin,
                   "position_use_margin_sum": sum((amount(p, "UseMargin") for p in positions), Decimal(0)),
                   "position_row_count": len(positions)},
        "account_commission": observed_fee,
        "fee_estimate": {"status": "INCOMPLETE"},
        "valuation_basis": "UNPROVEN", "atomic_snapshot": "UNPROVEN",
    }
    settlement_keys = ("PreBalance", "Deposit", "Withdraw", "CloseProfit", "CashIn")
    if all(k in a for k in settlement_keys):
        pre, dep, wd, close, cash = (amount(a, k) for k in settlement_keys)
        out["simple_equity_residual"] = b - (pre + dep - wd + close + u - observed_fee + cash)
    instruments, rates, trades = rows("instrument"), rows("commission_rate"), rows("trade")
    params, margin_rates = rows("broker_trading_params"), rows("margin_rate")
    out["margin"]["rate_estimate"] = {"status": "INCOMPLETE"}
    if len(instruments) == len(params) == len(margin_rates) == 1 and positions:
        instrument, param, rate = instruments[0], params[0], margin_rates[0]
        key = tuple(instrument.get(k) for k in ("ExchangeID", "InstrumentID"))
        # Open-price, absolute speculative rate only. Not an exchange margin model.
        if (all(key) and tuple(rate.get(k) for k in ("ExchangeID", "InstrumentID")) == key
                and param.get("CurrencyID") in ("CNY", "RMB")
                and param.get("MarginPriceType") == "4" and rate.get("IsRelative") == 0
                and rate.get("HedgeFlag") == "1"
                and all(tuple(p.get(k) for k in ("ExchangeID", "InstrumentID")) == key
                        and p.get("HedgeFlag") == "1" and p.get("PosiDirection") in ("2", "3")
                        and p.get("InvestUnitID") == rate.get("InvestUnitID") for p in positions)):
            estimates = []
            for p in positions:
                side = "Long" if p["PosiDirection"] == "2" else "Short"
                cost, qty = amount(p, "OpenCost"), amount(p, "Position")
                money, volume = amount(rate, side + "MarginRatioByMoney"), amount(rate, side + "MarginRatioByVolume")
                if min(cost, qty, money, volume) < 0:
                    break
                estimates.append(cost * money + qty * volume)
            else:
                estimate = sum(estimates, Decimal(0))
                out["margin"]["rate_estimate"] = {
                    "status": "CANDIDATE_ONLY", "unrounded": estimate,
                    "minus_account_curr_margin": estimate - margin,
                    "rate_scope_and_effective_time": "UNPROVEN",
                }
    # A deliberately narrow, single-contract estimate. No inference of rate
    # validity, investor scope, ambiguous close offsets or missing trades.
    if len(instruments) != 1 or len(rates) != 1 or not trades:
        return out
    instrument, rate = instruments[0], rates[0]
    key = tuple(instrument.get(k) for k in ("ExchangeID", "InstrumentID"))
    if not all(key) or tuple(rate.get(k) for k in ("ExchangeID", "InstrumentID")) != key:
        return out
    offsets = {"0": "Open", "3": "CloseToday", "4": "Close"}
    ids, estimates = set(), []
    for t in trades:
        trade_id = t.get("TradeID")
        if (tuple(t.get(k) for k in ("ExchangeID", "InstrumentID")) != key
                or t.get("TradingDay") != a.get("TradingDay")
                or t.get("OffsetFlag") not in offsets
                or not isinstance(trade_id, str) or not trade_id.strip() or trade_id.strip() in ids):
            return out
        ids.add(trade_id.strip())
        prefix = offsets[t["OffsetFlag"]]
        qty, price, mult = amount(t, "Volume"), amount(t, "Price"), amount(instrument, "VolumeMultiple")
        by_money = amount(rate, prefix + "RatioByMoney")
        by_volume = amount(rate, prefix + "RatioByVolume")
        if min(qty, price, mult) <= 0 or min(by_money, by_volume) < 0:
            return out
        estimates.append(qty * (price * mult * by_money + by_volume))
    aggregate = sum(estimates, Decimal(0))
    rounded_total = aggregate.quantize(CENT, rounding=ROUND_HALF_UP)
    rounded_each = sum(v.quantize(CENT, rounding=ROUND_HALF_UP) for v in estimates)
    out["fee_estimate"] = {
        "status": "CANDIDATE_ONLY", "trade_count": len(estimates),
        "unrounded": aggregate, "aggregate_round_half_up": rounded_total,
        "per_trade_round_half_up": rounded_each,
        "aggregate_minus_account": rounded_total-observed_fee,
        "per_trade_minus_account": rounded_each-observed_fee,
        "rate_scope_and_effective_time": "UNPROVEN",
        "authoritative_per_trade_fee": "UNPROVEN",
    }
    return out


def self_test():
    account = dict(Balance="110", Available="105", PositionProfit="10", CurrMargin="4",
                   FrozenMargin="1", FrozenCash="0", FrozenCommission="0", Commission="0.01",
                   TradingDay="20261201")
    key = dict(ExchangeID="SHFE", InstrumentID="I")
    def event(kind, data):
        return dict(domain="Trader", kind=kind, data=data)
    events = [event("account", account), event("instrument", dict(key, VolumeMultiple=1)),
              event("commission_rate", dict(key, OpenRatioByMoney="0", OpenRatioByVolume="0.005"))]
    for i in range(2):
        events.append(event("trade", dict(key, TradeID=str(i), TradingDay="20261201",
                                         OffsetFlag="0", Volume=1, Price="1")))
    result = observe(events)
    assert result["balance_candidate"]["legacy_parse_rejects"]
    assert result["fee_estimate"]["aggregate_round_half_up"] == Decimal("0.01")
    assert result["fee_estimate"]["per_trade_round_half_up"] == Decimal("0.02")
    events[-1]["data"]["OffsetFlag"] = "1"
    assert observe(events)["fee_estimate"]["status"] == "INCOMPLETE"
    events[-1]["data"]["OffsetFlag"] = "0"
    events[-1]["data"]["TradeID"] = "0"
    assert observe(events)["fee_estimate"]["status"] == "INCOMPLETE"
    events.extend([
        event("position", dict(key, OpenCost="100", Position=1, UseMargin="4",
                               HedgeFlag="1", PosiDirection="2", InvestUnitID="")),
        event("broker_trading_params", dict(CurrencyID="CNY", MarginPriceType="4")),
        event("margin_rate", dict(key, IsRelative=0, HedgeFlag="1", InvestUnitID="",
                                  LongMarginRatioByMoney="0.04", LongMarginRatioByVolume="0")),
    ])
    assert observe(events)["margin"]["rate_estimate"]["minus_account_curr_margin"] == 0
    events[-1]["data"]["IsRelative"] = 1
    assert observe(events)["margin"]["rate_estimate"]["status"] == "INCOMPLETE"
    try:
        amount({"x": "NaN"}, "x")
    except ValueError:
        pass
    else:
        raise AssertionError("non-finite amount accepted")
    print("synthetic arithmetic assertions passed; no native evidence verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_dir", nargs="?", type=Path)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    with localcontext() as context:
        context.prec = 128
        if args.self_test:
            self_test()
            return 0
        if args.run_dir is None:
            parser.error("provide run_dir or --self-test")
        raw = (args.run_dir / "events.jsonl").read_bytes()
        summary = (args.run_dir / "summary.json").read_bytes()
        events = [json.loads(line) for line in raw.splitlines()]
        check = runpy.run_path(str(Path(__file__).with_name("verify-v3-read-only.py")))["check"]
        structure = check(events, json.loads(summary))
        # Optional rate queries are outside the V3b core request list.
        # Validate their actual terminal streams before doing arithmetic.
        for kind, request in {"instrument": 14, "commission_rate": 16,
                              "margin_rate": 18, "broker_trading_params": 20}.items():
            stream = [e for e in events if e.get("domain") == "Trader" and e.get("kind") == kind]
            if stream and (any(e.get("request_id") != request or e.get("connection") != "primary"
                               or e.get("error_id") not in (None, 0) for e in stream)
                           or [e.get("is_last") for e in stream] != [False]*(len(stream)-1)+[True]
                           or any(e.get("data") is None for e in stream[:-1])):
                structure["errors"].append(kind + ":invalid_optional_query_stream")
                structure["status"] = "REJECTED"
        if any(e.get("domain") == "Trader" and e.get("connection") != "primary" for e in events):
            structure["errors"].append("trader_connection_not_primary")
            structure["status"] = "REJECTED"
        output = {"structure": structure, "events_sha256": hashlib.sha256(raw).hexdigest(),
                  "summary_sha256": hashlib.sha256(summary).hexdigest(), "projection_proven": False}
        if structure["status"] != "REJECTED":
            output["observations"] = observe(events)
        print(json.dumps(output, indent=2, default=str))
        return {"REJECTED": 1, "INCOMPLETE": 2, "MATCHED": 0}[structure["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
