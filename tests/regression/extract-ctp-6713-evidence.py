#!/usr/bin/env python3
"""Extract minimal domain evidence from already inventoried local captures.
No network, SDK, credentials, settlement body, or raw native identifiers.
All identity aliases are random-key HMACs local to this invocation.
"""
import argparse
from collections import Counter
from decimal import Decimal, InvalidOperation
import hashlib
import hmac
import json
from pathlib import Path
import re
import secrets

RUN = re.compile(r"simnow(?:-first)?/run-[0-9]+-[0-9]+")
SELECTED = {
    "simnow-first/run-1796016613241141993-113",
    "simnow-first/run-1796016631944448946-137",
    "simnow-first/run-1796043633145751686-918",
    "simnow-first/run-1796043683718570121-940",
    "simnow-first/run-1796050040480675826-8",
    "simnow-first/run-1796050281212023716-8",
    "simnow/run-1796050281247158760-6",
    "simnow-first/run-1796050517411510530-11",
    "simnow-first/run-1796050543882592444-192",
    "simnow-first/run-1796050571254687386-227",
    "simnow/run-1795859528498101440-310",
    "simnow/run-1795876543100280362-3",
    "simnow/run-1795876578845917616-25",
    "simnow-first/run-1796268486418368210-6",
    "simnow-first/run-1796268509783755326-6",
}
ORDER = ("OrderStatus", "OrderSubmitStatus", "Direction", "CombOffsetFlag", "CombHedgeFlag",
         "VolumeTotalOriginal", "VolumeTraded", "VolumeTotal", "InsertDate", "InsertTime", "CancelTime",
         "OrderPriceType", "TimeCondition", "VolumeCondition", "ContingentCondition", "ForceCloseReason",
         "IsAutoSuspend", "UserForceClose")
POSITION = ("PosiDirection", "HedgeFlag", "PositionDate", "Position", "YdPosition", "TodayPosition",
            "LongFrozen", "ShortFrozen", "OpenVolume", "CloseVolume", "CombPosition", "TasPosition")
TRADE = ("Direction", "OffsetFlag", "HedgeFlag", "Volume", "TradeDate", "TradeTime", "SequenceNo", "TradeSource")
DETAIL = ("Direction", "HedgeFlag", "OpenDate", "Volume", "CloseVolume", "TimeFirstVolume",
          "TradeType", "SpecPosiType")
SCOPE = ("InstrumentID", "ExchangeID", "TradingDay")
KINDS = {"order": ORDER, "order_update": ORDER, "position": POSITION,
         "trade": TRADE, "trade_update": TRADE, "position_detail": DETAIL}

def alias(key, field, value):
    if not isinstance(value, (str, int)) or isinstance(value, bool):
        return None
    if isinstance(value, str) and not value.strip():
        return "EMPTY"
    # Exact native spelling; preserve spaces rather than normalizing.
    return hmac.new(key, json.dumps([field, value], ensure_ascii=True).encode(), hashlib.sha256).hexdigest()[:32]

def safe_scalar(v):
    return v if type(v) is int or (isinstance(v, str) and re.fullmatch(r"[A-Za-z0-9_.:+ -]{0,48}", v)) else None

def fields(row, names):
    return {name: safe_scalar(row.get(name)) for name in names}

def residual(row):
    try:
        def amount(name):
            value = Decimal(str(row[name]))
            if not value.is_finite() or abs(value) > Decimal("1e20"):
                raise ValueError(name)
            return value
        lock = sum(amount(k) for k in ("CurrMargin", "FrozenMargin", "FrozenCash", "FrozenCommission"))
        return {"balance_minus_available_minus_actual_locks": str(amount("Balance") - amount("Available") - lock),
                "balance_minus_pnl_minus_available_minus_actual_locks": str(amount("Balance") - amount("PositionProfit") - amount("Available") - lock),
                "position_profit_nonzero": amount("PositionProfit") != 0,
                "current_margin_nonzero": amount("CurrMargin") != 0,
                "frozen_commission_nonzero": amount("FrozenCommission") != 0}
    except (KeyError, ValueError, InvalidOperation):
        return {"status": "INCOMPLETE_NUMERIC_FIELDS"}

def observation(event, key, index):
    row = event.get("data")
    kind = event.get("kind")
    out = {"line": index, "kind": kind, "domain": safe_scalar(event.get("domain")),
           "connection": safe_scalar(event.get("connection")), "request_id": safe_scalar(event.get("request_id")),
           "is_last": event.get("is_last") if type(event.get("is_last")) is bool else None,
           "error_id": safe_scalar(event.get("error_id")), "received_ns": safe_scalar(event.get("received_ns")),
           "payload": "OBJECT" if isinstance(row, dict) else "NULL_OR_OTHER"}
    if not isinstance(row, dict):
        return out
    if kind in KINDS:
        out["data"] = fields(row, SCOPE + KINDS[kind])
        for field in ("OrderRef", "OrderSysID", "TradeID", "FrontID", "SessionID", "InvestUnitID"):
            if field in row:
                out["data"][field + "_alias"] = alias(key, field, row[field])
        if kind in ("trade", "trade_update"):
            out["data"]["Price_alias"] = alias(key, "Price", row.get("Price"))
            if "BrokerOrderSeq" in row:
                out["data"]["BrokerOrderSeq_alias"] = alias(key, "BrokerOrderSeq", row["BrokerOrderSeq"])
    elif kind == "account":
        out["data"] = {**fields(row, ("TradingDay", "CurrencyID", "SettlementID")), **residual(row)}
    elif kind == "login":
        out["data"] = fields(row, ("TradingDay",))
        for field in ("FrontID", "SessionID", "MaxOrderRef"):
            out["data"][field + "_alias"] = alias(key, field, row.get(field))
    elif kind == "settlement_statement":
        out["data"] = fields(row, ("TradingDay", "SettlementID", "SequenceNo", "content_bytes"))
        out["data"]["body_hash_present"] = isinstance(row.get("content_sha256"), str)
    elif kind in ("commission_rate", "margin_rate", "broker_trading_params"):
        out["data"] = fields(row, SCOPE + ("InvestorRange", "HedgeFlag", "BizType", "IsRelative", "MarginPriceType", "AvailIncludeCloseProfit"))
    elif kind in ("private_sequence", "front_info"):
        out["data"] = fields(row, ("SequenceNo", "QryFreq", "FTDPkgFreq"))
    if "data" in out:
        evidence = row.get("identity_evidence")
        if isinstance(evidence, dict):
            out["data"]["identity_evidence"] = {k: v if v in ("MATCH", "DIFFERENT", "EMPTY", "UNVERIFIED") else "UNKNOWN" for k in ("broker", "subject_vs_login_user") for v in (evidence.get(k),)}
    return out

def trade_sequence_counts(events):
    """Count candidate sequence observations, never certify ordering/coverage.

    Group by connection, raw contract, trading/civil date, second, hedge,
    affected physical side. Separate query from private observations. No
    identifiers or individual sequence numbers are returned by this summary.
    Repeated callbacks can contribute to a group; counts are observations.
    """
    counts = Counter()
    groups = {}
    for event in events:
        kind, row = event.get("kind"), event.get("data")
        if event.get("domain") != "Trader" or kind not in ("trade", "trade_update") or not isinstance(row, dict):
            continue
        counts[(kind, "rows")] += 1
        seq = row.get("SequenceNo")
        if type(seq) is int:
            counts[(kind, "integer_sequence")] += 1
        if type(seq) is int and seq > 0:
            counts[(kind, "positive_sequence")] += 1
        offset, direction = row.get("OffsetFlag"), row.get("Direction")
        if offset not in ("0", "1") or direction not in ("0", "1"):
            continue
        scope = tuple(row.get(k) for k in ("ExchangeID", "InstrumentID", "TradingDay", "TradeDate", "TradeTime", "HedgeFlag"))
        if not all(isinstance(v, str) and v for v in scope):
            continue
        held_side = direction if offset == "0" else ("1" if direction == "0" else "0")
        connection = event.get("connection")
        if not isinstance(connection, str) or not connection:
            continue
        group = groups.setdefault((kind, connection, *scope, held_side), {"0": [], "1": []})
        group[offset].append(seq)
    for (kind, *_), group in groups.items():
        if not group["0"] or not group["1"]:
            continue
        counts[(kind, "same_second_mixed_groups")] += 1
        a, b = group["0"], group["1"]
        if all(type(v) is int and v > 0 for v in a + b) and set(a).isdisjoint(b):
            counts[(kind, "mixed_groups_with_distinct_positive_cross_offset_sequence")] += 1
    return {kind: {name: counts[(kind, name)] for name in (
        "rows", "integer_sequence", "positive_sequence", "same_second_mixed_groups",
        "mixed_groups_with_distinct_positive_cross_offset_sequence"
    )} for kind in ("trade", "trade_update")}

def position_counter_quota_bounds(row):
    """Conditional on same-day directional counters and the studied FIFO/quota
    model for plain speculative futures. No remote continuity is implied.
    Missing counters are not zero; special positions are outside this model.
    """
    fields = ("YdPosition", "Position", "TodayPosition", "OpenVolume",
              "CloseVolume", "CombPosition", "TasPosition")
    if any(k not in row for k in fields):
        return "MISSING_FIELDS", None
    values = [row[k] for k in fields]
    if any(type(v) is not int or v < 0 for v in values):
        return "INVALID_FIELDS", None
    yesterday, total, today, opened, closed, combined, tas = values
    if combined or tas:
        return "SPECIAL_POSITION", None
    if yesterday + opened - closed != total or today > total or today > opened:
        return "POSITION_CONFLICT", None
    # Under FIFO with only plain opens and closes, yesterday is consumed
    # first. This is a conditional cross-check, not a universal CTP identity.
    if total - today != max(yesterday - closed, 0):
        return "POSITION_CONFLICT", None
    low, high = max(opened - closed, 0), min(opened, today)
    if low > high:
        return "POSITION_CONFLICT", None
    return "CONDITIONAL_EXACT" if low == high else "CONDITIONAL_RANGE", (low, high)


def quota_recovery_candidates(events):
    """Aggregate only; never certify remote history or an economic cut.

    Require one successful query batch of each kind per connection after
    a single successful login, with no observed private update between
    the first and last query response. Even this is only local evidence.
    Native IDs are used transiently for comparisons, never returned.
    """
    from datetime import datetime

    markets = ("SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX")
    quota_markets = ("DCE", "CZCE", "CFFEX")
    counts = Counter()
    by_market = {market: Counter() for market in markets}

    def positive_or_zero(value):
        return type(value) is int and value >= 0

    def key(row, field):
        scope = tuple(row.get(k) for k in ("ExchangeID", "InstrumentID", "TradingDay"))
        identity = row.get(field)
        if (scope[0] not in markets or
                not all(isinstance(v, str) and v.strip() for v in scope) or
                not isinstance(identity, str) or not identity.strip()):
            raise ValueError("invalid native identity")
        return (*scope, identity.strip())

    def scope_check(row, day):
        if (row.get("TradingDay") != day or row.get("account_alias") != "A"
                or row.get("InvestUnitID") not in (None, "")):
            raise ValueError("unsupported account/day scope")
        evidence = row.get("identity_evidence")
        if not isinstance(evidence, dict) or evidence.get("broker") != "MATCH":
            raise ValueError("missing broker identity evidence")
        if evidence.get("subject_vs_login_user") != "MATCH":
            raise ValueError("missing subject identity evidence")

    def query_batch(items, kind):
        rows = [(i, e) for i, e in items if e.get("kind") == kind]
        if not rows:
            raise ValueError("missing query")
        ids = {e.get("request_id") for _, e in rows}
        if (len(ids) != 1 or type(next(iter(ids))) is not int
                or any(e.get("error_id") not in (None, 0) for _, e in rows)
                or [e.get("is_last") for _, e in rows] != [False] * (len(rows) - 1) + [True]):
            raise ValueError("ambiguous or incomplete query")
        if any(not isinstance(e.get("data"), dict) and
               not (i == rows[-1][0] and e.get("data") is None) for i, e in rows):
            raise ValueError("invalid query payload")
        return rows[0][0], rows[-1][0], [e["data"] for _, e in rows if isinstance(e.get("data"), dict)]

    connections = {}
    for index, event in enumerate(events):
        connection = event.get("connection")
        if event.get("domain") == "Trader" and isinstance(connection, str) and connection:
            connections.setdefault(connection, []).append((index, event))

    for items in connections.values():
        counts["connections"] += 1
        try:
            logins = [(i, e) for i, e in items if e.get("kind") == "login"
                      and e.get("error_id") in (None, 0) and isinstance(e.get("data"), dict)]
            if len(logins) != 1:
                raise ValueError("ambiguous login")
            login_index, login = logins[0]
            day = login["data"].get("TradingDay")
            if not isinstance(day, str) or not re.fullmatch(r"[0-9]{8}", day):
                raise ValueError("invalid login day")
            datetime.strptime(day, "%Y%m%d")
            items = [(i, e) for i, e in items if i > login_index]
            batches = [query_batch(items, k) for k in ("position", "order", "trade")]
            first, last = min(x[0] for x in batches), max(x[1] for x in batches)
            if any(first <= i <= last and e.get("kind") in (
                    "order_update", "trade_update", "front_disconnected", "front_connected", "login"
                    ) for i, e in items):
                raise ValueError("observed activity across queries")
            positions, orders, trades = (x[2] for x in batches)
            native_orders = {}
            filled = Counter()
            for row in orders:
                scope_check(row, day)
                # Unaccepted zero-fill rows without a venue identity
                # cannot establish a history key. Reject the batch rather
                # than infer their identity or cumulative economics.
                identity = key(row, "OrderSysID")
                qty = row.get("VolumeTraded")
                if identity in native_orders or not positive_or_zero(qty):
                    raise ValueError("invalid order coverage")
                native_orders[identity] = row

            groups = {}
            seen_trades = set()
            for row in trades:
                scope_check(row, day)
                identity = key(row, "TradeID")
                order_id = key(row, "OrderSysID")
                order = native_orders.get(order_id)
                qty = row.get("Volume")
                offset, direction = row.get("OffsetFlag"), row.get("Direction")
                if (identity in seen_trades or order is None or not positive_or_zero(qty)
                        or qty == 0 or direction not in ("0", "1")
                        or offset not in ("0", "1", "3", "4")
                        or order.get("Direction") != direction
                        or order.get("CombOffsetFlag") != offset
                        or row.get("HedgeFlag") != "1" or order.get("CombHedgeFlag") != "1"):
                    raise ValueError("invalid trade coverage")
                seen_trades.add(identity)
                filled[order_id] += qty
                market = identity[0]
                if market not in quota_markets:
                    continue
                if offset not in ("0", "1"):
                    raise ValueError("noncanonical quota market offset")
                date, clock = row.get("TradeDate"), row.get("TradeTime")
                if (not isinstance(date, str) or not re.fullmatch(r"[0-9]{8}", date)
                        or not isinstance(clock, str) or not re.fullmatch(r"[0-9]{2}:[0-9]{2}:[0-9]{2}", clock)):
                    raise ValueError("invalid trade civil time")
                stamp = datetime.strptime(date + clock, "%Y%m%d%H:%M:%S")
                held_side = direction if offset == "0" else ("1" if direction == "0" else "0")
                scope = (*identity[:3], held_side)
                group = groups.setdefault(scope, {}).setdefault(stamp, [0, 0])
                group[int(offset)] += qty
            if any(filled[identity] != row["VolumeTraded"] for identity, row in native_orders.items()):
                raise ValueError("cumulative trade coverage mismatch")

            today_by_scope = {}
            position_rows = {}
            for row in positions:
                scope_check(row, day)
                market = row.get("ExchangeID")
                if market not in markets:
                    raise ValueError("unknown position exchange")
                if market not in quota_markets:
                    continue
                qty, today = row.get("Position"), row.get("TodayPosition")
                side = row.get("PosiDirection")
                raw = row.get("InstrumentID")
                if (not isinstance(raw, str) or not raw.strip() or side not in ("2", "3")
                        or row.get("HedgeFlag") != "1"
                        or not positive_or_zero(qty) or not positive_or_zero(today) or today > qty):
                    raise ValueError("invalid quota market position")
                scope = (market, raw, day, "0" if side == "2" else "1")
                if scope in today_by_scope:
                    raise ValueError("duplicate combined position")
                today_by_scope[scope] = today
                position_rows[scope] = row
        except (ValueError, TypeError, KeyError):
            counts["unusable_connections"] += 1
            continue

        counts["locally_cross_checked_connections"] += 1
        for scope in groups.keys() | today_by_scope.keys():
            market = scope[0]
            counter = by_market[market]
            counter["candidate_scopes"] += 1
            bounds = None
            totals_match = False
            if scope in position_rows:
                row = position_rows[scope]
                status, bounds = position_counter_quota_bounds(row)
                counter["position_counter_" + status.lower()] += 1
                if bounds is not None:
                    opened = sum(x[0] for x in groups.get(scope, {}).values())
                    closed = sum(x[1] for x in groups.get(scope, {}).values())
                    totals_match = (opened, closed) == (row["OpenVolume"], row["CloseVolume"])
                    if totals_match:
                        counter["position_counter_matches_trade_totals"] += 1
                    else:
                        counter["position_counter_conflicts_with_trade_totals"] += 1
            else:
                counter["position_counter_missing_row"] += 1
            # Conditional on full current-day coverage, A starts at zero.
            # Same-second execution order remains unknown. Do not use
            # callback ordering, TradeID or SequenceNo as a tie-breaker.
            low = high = 0
            for opened, closed in (groups.get(scope, {})[k] for k in sorted(groups.get(scope, {}))):
                low = max(low + opened - closed, 0)
                high = max(high - closed, 0) + opened
            counter["same_second_order_ambiguous" if low != high else "conditional_replay_exact"] += 1
            # Joint inference only when the independent position counters
            # agree with the entire query's trade totals. Missing or
            # mismatched totals do not justify replaying a partial history.
            if bounds is not None and totals_match:
                physical_yesterday = row["YdPosition"]
                physical_today = 0
                feasible = True
                for opened, closed in (groups.get(scope, {})[k] for k in sorted(groups.get(scope, {}))):
                    if closed > physical_yesterday + physical_today + opened:
                        feasible = False
                        break
                    physical_today += opened - max(closed - physical_yesterday, 0)
                    physical_yesterday = max(physical_yesterday - closed, 0)
                joint_low, joint_high = max(low, bounds[0]), min(high, bounds[1])
                if (feasible and physical_today == row["TodayPosition"] and
                        physical_yesterday + physical_today == row["Position"] and joint_low <= joint_high):
                    counter["joint_conditional_exact" if joint_low == joint_high else "joint_conditional_range"] += 1
                    if joint_low > 0:
                        counter["joint_at_least_one_today_fee_lot"] += 1
                else:
                    counter["joint_conflict"] += 1
            else:
                counter["joint_not_established"] += 1
            today = today_by_scope.get(scope)
            if today is None:
                counter["missing_explicit_today_position"] += 1
            elif low > today:
                counter["replay_conflicts_with_physical_today"] += 1
            else:
                # A <= T only under the studied FIFO/fee-quota model.
                # A zero row is an explicit observation, not absent data.
                counter["compatible_with_physical_today"] += 1
                if today == 0:
                    counter["explicit_zero_today"] += 1
                if low == min(high, today):
                    counter["conditional_current_quota_exact"] += 1

    return {
        "local_checks": dict(counts),
        "markets": {market: {"model": ("DATED" if market in ("SHFE", "INE") else
                    "CONDITIONAL_QUOTA" if market in quota_markets else "FEE_MODEL_UNPROVEN"),
                    **dict(counter)} for market, counter in by_market.items()},
        "remote_day_coverage": "UNPROVEN",
        "private_query_handoff": "UNPROVEN",
        "production_quota_seed": "NONE",
    }

def quota_handoff_evidence(events):
    """Two read-only rounds and replay comparison; local evidence only."""
    markers = [(i, e) for i, e in enumerate(events)
               if e.get("kind") in ("quota_query_round_begin", "quota_query_round_end")]
    if not markers:
        return None
    result = {"status": "UNUSABLE", "remote_day_coverage": "UNPROVEN",
              "private_query_handoff": "UNPROVEN", "production_quota_seed": "NONE"}
    try:
        expected = [("quota_query_round_begin", 0), ("quota_query_round_end", 0),
                    ("quota_query_round_begin", 1), ("quota_query_round_end", 1)]
        if [(e["kind"], e["data"]["round"]) for _, e in markers] != expected:
            raise ValueError("invalid round markers")
        if any(e.get("domain") != "Trader" or e.get("connection") != "primary" for _, e in markers):
            raise ValueError("invalid marker scope")
        epochs = [e["data"]["execution_ingress"] for _, e in markers]
        stamps = [int(e["received_ns"]) for _, e in markers]
        if any(type(x) is not int or x < 0 for x in epochs) or stamps != sorted(stamps):
            raise ValueError("invalid local boundary")
        login = [e for e in events[:markers[0][0]] if e.get("kind") == "login"
                 and e.get("domain") == "Trader" and e.get("connection") == "primary"]
        if len(login) != 1:
            raise ValueError("ambiguous login")
        day = login[0]["data"]["TradingDay"]
        configuration = [e["data"]["private_mode"] for e in events
                         if e.get("kind") == "test_private_flow_configuration"]
        if len(configuration) != 1 or configuration[0] not in ("QUICK", "RESTART"):
            raise ValueError("missing private mode")
        result["private_mode"] = configuration[0]
        result["private_sequence_notifications"] = sum(e.get("kind") == "private_sequence"
            and e.get("domain") == "Trader" and e.get("connection") == "primary" for e in events)

        def facts(row, kind):
            if (row.get("TradingDay") != day or row.get("account_alias") != "A"
                    or row.get("InvestUnitID") not in (None, "")
                    or row.get("identity_evidence", {}).get("broker") != "MATCH"
                    or row.get("identity_evidence", {}).get("subject_vs_login_user") != "MATCH"):
                raise ValueError("unproven row identity")
            scope = tuple(row[k] for k in SCOPE)
            if not all(isinstance(v, str) and v.strip() for v in scope):
                raise ValueError("invalid scope")
            if kind == "trade":
                fields = ("OrderSysID", "Direction", "OffsetFlag", "HedgeFlag",
                          "Volume", "Price", "TradeDate", "TradeTime")
                identity = (*scope, row["TradeID"])
            elif kind == "order":
                fields = ORDER + ("LimitPrice",)
                identity = (*scope, row["OrderSysID"])
            else:
                fields = POSITION
                identity = (*scope, row["PosiDirection"], row["HedgeFlag"], row["PositionDate"])
            if not all(isinstance(v, str) and v.strip() for v in identity):
                raise ValueError("invalid fact identity")
            return identity, tuple(row.get(k) for k in fields)

        snapshots = []
        for r in range(2):
            begin, end = markers[2*r][0], markers[2*r+1][0]
            rows = [e for e in events[begin+1:end]
                    if e.get("domain") == "Trader" and e.get("connection") == "primary"
                    and e.get("kind") in ("position", "order", "trade")]
            base = 11 + 100*r
            ids = {"position": base, "order": base+1, "trade": base+2}
            if any(e.get("request_id") != ids[e["kind"]] for e in rows):
                raise ValueError("unexpected query id")
            candidate = quota_recovery_candidates(login + rows)
            if candidate["local_checks"].get("locally_cross_checked_connections") != 1:
                raise ValueError("inconsistent round")
            snapshot = {}
            for kind in ids:
                observed = {}
                for event in rows:
                    if event["kind"] != kind or event["data"] is None:
                        continue
                    identity, values = facts(event["data"], kind)
                    if identity in observed:
                        raise ValueError("duplicate fact")
                    observed[identity] = values
                snapshot[kind] = observed
            snapshots.append(snapshot)
            result[f"round_{r}_markets"] = candidate["markets"]

        # The epoch is incremented at callback ingress, not at queue drain.
        # Also inspect timestamps: callbacks may be written after a marker.
        activity = [e for e in events if e.get("domain") == "Trader"
                    and e.get("connection") == "primary"
                    and e.get("kind") in ("order_update", "trade_update",
                                          "front_disconnected", "front_connected", "login")
                    and stamps[0] <= int(e["received_ns"]) <= stamps[-1]]
        result["quiet_local_ingress"] = len(set(epochs)) == 1 and not activity
        result["equal_rounds"] = {k: snapshots[0][k] == snapshots[1][k] for k in snapshots[0]}
        queried = snapshots[1]["trade"]
        private = {}
        duplicate = conflicts = 0
        for event in events:
            if event.get("kind") != "trade_update" or event.get("domain") != "Trader" or event.get("connection") != "primary":
                continue
            identity, values = facts(event["data"], "trade")
            if identity in private:
                duplicate += 1
                conflicts += private[identity] != values
            else:
                private[identity] = values
        overlap = queried.keys() & private.keys()
        result["private_trade_comparison"] = {
            "query_unique": len(queried), "private_unique": len(private),
            "query_only": len(queried.keys() - private.keys()),
            "private_only": len(private.keys() - queried.keys()),
            "matching": sum(queried[k] == private[k] for k in overlap),
            "conflicts": conflicts + sum(queried[k] != private[k] for k in overlap),
            "duplicate_callbacks": duplicate,
        }
        result["status"] = ("LOCALLY_STABLE" if result["quiet_local_ingress"]
                            and all(result["equal_rounds"].values())
                            and not result["private_trade_comparison"]["conflicts"]
                            and not result["private_trade_comparison"]["private_only"]
                            else "LOCALLY_CHANGED_OR_CONFLICT")
    except (ValueError, TypeError, KeyError, AttributeError):
        result["status"] = "UNUSABLE"
    return result



def native_constraint_evidence(events):
    """Observe native quantity fields and position/order freeze relations.

    No trade-history or commission prerequisite: this diagnostic tests the
    physical evidence separately. A quiet local query interval is not a
    remote atomic snapshot or permission to send.
    """
    markets = ("SHFE", "INE", "DCE", "CZCE", "CFFEX", "GFEX")
    dated = ("SHFE", "INE")
    quantity_fields = ("MinLimitOrderVolume", "MaxLimitOrderVolume",
                       "MinMarketOrderVolume", "MaxMarketOrderVolume")
    by_market = {market: Counter() for market in markets}
    checks = Counter()
    limit_shapes = {market: Counter() for market in markets}

    def nonnegative(value):
        return type(value) is int and value >= 0

    def batch(rows):
        if (not rows or any(e.get("error_id") not in (None, 0) for _, e in rows)
                or [e.get("is_last") for _, e in rows] != [False] * (len(rows)-1) + [True]
                or any(not isinstance(e.get("data"), dict) and
                       not (i == rows[-1][0] and e.get("data") is None) for i, e in rows)):
            raise ValueError("incomplete query")
        return [e["data"] for _, e in rows if isinstance(e.get("data"), dict)]

    connections = {}
    for i, e in enumerate(events):
        connection = e.get("connection")
        if e.get("domain") == "Trader" and isinstance(connection, str) and connection:
            connections.setdefault(connection, []).append((i, e))

    for items in connections.values():
        # Instrument definitions are independent of positions and trades.
        requests = {}
        for i, e in items:
            if e.get("kind") == "instrument" and type(e.get("request_id")) is int:
                requests.setdefault(e["request_id"], []).append((i, e))
        for query in requests.values():
            try:
                definitions = batch(query)
            except ValueError:
                checks["instrument_query_incomplete"] += 1
                continue
            seen = set()
            for row in definitions:
                market, instrument = row.get("ExchangeID"), row.get("InstrumentID")
                if market not in markets or not isinstance(instrument, str) or not instrument.strip() or row.get("ProductClass") != "1":
                    checks["instrument_outside_scope"] += 1
                    continue
                identity = market, instrument
                if identity in seen:
                    checks["instrument_duplicate_rows"] += 1
                    continue
                seen.add(identity)
                c = by_market[market]
                c["instrument_rows"] += 1
                values = tuple(row.get(field) for field in quantity_fields)
                if not all(type(v) is int for v in values):
                    c["quantity_fields_missing_or_invalid"] += 1
                    continue
                limit_shapes[market][values] += 1
                c["quantity_fields_observed"] += 1
                if any(v <= 0 for v in values):
                    c["nonpositive_quantity_field"] += 1
                if values[0] != values[2] or values[1] != values[3]:
                    c["limit_market_fields_differ"] += 1

        logins = [(i, e) for i, e in items if e.get("kind") == "login"
                  and e.get("error_id") in (None, 0) and isinstance(e.get("data"), dict)]
        if len(logins) != 1:
            checks["position_order_login_unusable"] += 1
            continue
        login_index, login = logins[0]
        day = login["data"].get("TradingDay")
        if not isinstance(day, str) or not re.fullmatch(r"[0-9]{8}", day):
            checks["position_order_login_unusable"] += 1
            continue
        # Inspect the same two explicit capture rounds independently, or
        # one ordinary single-query pair. Never merge several responses.
        markers = [(i, e) for i, e in items if e.get("kind") in (
            "quota_query_round_begin", "quota_query_round_end")]
        if markers:
            expected = [("quota_query_round_begin", 0), ("quota_query_round_end", 0),
                        ("quota_query_round_begin", 1), ("quota_query_round_end", 1)]
            actual = [(e["kind"], e.get("data", {}).get("round")) for _, e in markers
                      if isinstance(e.get("data"), dict)]
            if actual != expected or markers[0][0] <= login_index:
                checks["position_order_rounds_unusable"] += 1
                continue
            windows = [([(i, e) for i, e in items if markers[j][0] < i < markers[j+1][0]],
                        (markers[j][1], markers[j+1][1])) for j in (0, 2)]
        else:
            windows = [([(i, e) for i, e in items if i > login_index], None)]
        activity_kinds = ("order_update", "trade_update", "front_disconnected", "front_connected", "login")
        def stamp(e):
            value = e.get("received_ns")
            if type(value) is int and value >= 0:
                return value
            if isinstance(value, str) and value.isdecimal():
                return int(value)
            return None
        for window, boundaries in windows:
            try:
                queries = [[(i, e) for i, e in window if e.get("kind") == kind]
                           for kind in ("position", "order")]
                if any(len({e.get("request_id") for _, e in q}) != 1 or
                       type(q[0][1].get("request_id")) is not int for q in queries):
                    raise ValueError("ambiguous query")
                positions, orders = map(batch, queries)
                first, last = min(q[0][0] for q in queries), max(q[-1][0] for q in queries)
                if any(first <= i <= last and e.get("kind") in activity_kinds for i, e in window):
                    raise ValueError("observed activity")
                if boundaries is not None:
                    begin, end = boundaries
                    epochs = [e["data"].get("execution_ingress") for e in boundaries]
                    stamps = [stamp(begin), stamp(end)]
                    if (any(type(x) is not int or x < 0 for x in epochs)
                            or epochs[0] != epochs[1] or None in stamps or stamps[0] > stamps[1]):
                        raise ValueError("unstable round ingress")
                else:
                    query_stamps = [stamp(e) for q in queries for _, e in q]
                    stamps = [min(query_stamps), max(query_stamps)] if None not in query_stamps else None
                if stamps is None:
                    checks["receipt_time_unobserved"] += 1
                else:
                    for i, e in items:
                        if i <= login_index or e.get("kind") not in activity_kinds:
                            continue
                        received = stamp(e)
                        if received is None:
                            checks["activity_receipt_time_unobserved"] += 1
                            raise ValueError("cannot exclude delayed activity")
                        if stamps[0] <= received <= stamps[1]:
                            raise ValueError("activity received within observation cut")
                def scope(row):
                    market, instrument = row.get("ExchangeID"), row.get("InstrumentID")
                    evidence = row.get("identity_evidence")
                    if (market not in markets or not isinstance(instrument, str) or not instrument.strip()
                            or row.get("TradingDay") != day or row.get("account_alias") != "A"
                            or row.get("InvestUnitID") != "" or not isinstance(evidence, dict)
                            or evidence.get("broker") != "MATCH" or evidence.get("subject_vs_login_user") != "MATCH"):
                        raise ValueError("unsupported account scope")
                    return market, instrument
                # Physical observations are keyed only within this local
                # account/day cut. No identities are exported.
                buckets, gross, leaves, active_count = {}, {}, Counter(), Counter()
                partial, unsupported = set(), set()
                for row in positions:
                    market, instrument = scope(row)
                    side, date = row.get("PosiDirection"), row.get("PositionDate")
                    values = tuple(row.get(k) for k in ("Position", "TodayPosition", "LongFrozen", "ShortFrozen"))
                    if row.get("HedgeFlag") != "1" or side not in ("2", "3") or date not in ("1", "2") or not all(map(nonnegative, values)):
                        raise ValueError("unsupported position row")
                    qty, today, long_frozen, short_frozen = values
                    key = market, instrument, side
                    bucket = (*key, date if market in dated else "total")
                    if bucket in buckets or today > qty or (market in dated and today != (qty if date == "1" else 0)):
                        raise ValueError("inconsistent position scope")
                    close_frozen, same_side = (short_frozen, long_frozen) if side == "2" else (long_frozen, short_frozen)
                    buckets[bucket] = (qty, close_frozen, same_side)
                    old_today, old_yesterday = gross.get(key, (0, 0))
                    gross[key] = old_today + today, old_yesterday + qty - today
                    if any(row.get(k) != 0 or type(row.get(k)) is not int for k in ("CombPosition", "TasPosition")):
                        unsupported.add(key)
                seen_orders = set()
                for row in orders:
                    market, instrument = scope(row)
                    status = row.get("OrderStatus")
                    if status in ("0", "5"):
                        continue
                    direction, offset = row.get("Direction"), row.get("CombOffsetFlag")
                    if status not in ("1", "3") or direction not in ("0", "1") or row.get("CombHedgeFlag") != "1":
                        raise ValueError("unsupported working order")
                    identity = row.get("OrderSysID")
                    values = tuple(row.get(k) for k in ("VolumeTotalOriginal", "VolumeTraded", "VolumeTotal"))
                    if (not isinstance(identity, str) or not identity.strip()
                            or (market, instrument, identity.strip()) in seen_orders
                            or not all(map(nonnegative, values)) or values[2] == 0 or values[0] - values[1] != values[2]):
                        raise ValueError("inconsistent working leaves")
                    seen_orders.add((market, instrument, identity.strip()))
                    if offset == "0":
                        continue
                    side = "3" if direction == "0" else "2"
                    key = market, instrument, side
                    if market in dated and offset in ("3", "4"):
                        bucket = (*key, "1" if offset == "3" else "2")
                    elif market not in dated and offset == "1":
                        bucket = (*key, "total")
                    else:
                        raise ValueError("unsupported working close offset")
                    leaves[bucket] += values[2]
                    active_count[key] += 1
                    if values[1] > 0:
                        partial.add(key)
                checks["locally_comparable_position_order_pairs"] += 1
                by_scope = {}
                for bucket in buckets.keys() | leaves.keys():
                    by_scope.setdefault(bucket[:3], []).append(bucket)
                for key in gross.keys() | active_count.keys():
                    c = by_market[key[0]]
                    c["observed_direction_scopes"] += 1
                    today, yesterday = gross.get(key, (0, 0))
                    mixed = today > 0 and yesterday > 0
                    if mixed:
                        c["mixed_position_scopes"] += 1
                    if active_count[key] >= 2:
                        c["multiple_working_close_scopes"] += 1
                    if key in partial:
                        c["partial_working_close_scopes"] += 1
                    relevant = by_scope[key]
                    if any(b not in buckets for b in relevant):
                        c["missing_position_bucket"] += 1
                        continue
                    if key in unsupported:
                        c["special_position_fields_unobserved_or_nonzero"] += 1
                        continue
                    if any(buckets[b][2] != 0 for b in relevant):
                        c["same_side_freeze_nonzero"] += 1
                        continue
                    if any(buckets[b][1] > buckets[b][0] or buckets[b][1] != leaves[b] for b in relevant):
                        c["freeze_leaves_mismatch"] += 1
                    elif active_count[key]:
                        c["nonzero_close_freeze_leaves_match"] += 1
                        if mixed:
                            c["mixed_close_freeze_leaves_match"] += 1
                    else:
                        c["zero_close_freeze_leaves_match"] += 1
            except (ValueError, TypeError, KeyError, AttributeError):
                checks["position_order_pairs_unusable"] += 1
    return {"local_checks": dict(checks),
            "markets": {market: {**dict(by_market[market]),
                "quantity_field_shapes": [{"values": dict(zip(quantity_fields, shape)), "rows": n}
                                          for shape, n in sorted(limit_shapes[market].items())]}
                        for market in markets},
            "remote_snapshot_atomicity": "UNPROVEN",
            "offset_quantity_scope": "UNPROVEN",
            "production_admission": "NONE"}


def analyze(root, manifest):
    if manifest.get("schema") != 1 or not isinstance(manifest.get("runs"), list):
        raise ValueError("expected inventory schema 1")
    key = secrets.token_bytes(32)
    state_pairs = Counter()
    seen = set()
    verified = []
    rejected = []
    detailed = {}
    sequence_counts = {}
    quota_candidates = {}
    quota_handoffs = {}
    native_constraints = {}
    for run in manifest["runs"]:
        if run.get("status") != "INVENTORIED" or run.get("provenance") not in ("HISTORICAL_LABEL_ONLY", "RUNTIME_VERSION_AND_HASH_REPORTED"):
            continue
        name = run.get("run")
        if not isinstance(name, str) or RUN.fullmatch(name) is None or name in seen:
            raise ValueError("invalid or duplicate capture path")
        seen.add(name)
        try:
            path = (root / name / "events.jsonl").resolve()
            if not path.is_relative_to(root):
                raise ValueError("path outside capture root")
            raw = path.read_bytes()
            if hashlib.sha256(raw).hexdigest() != run.get("events_sha256"):
                raise ValueError("capture hash changed")
            events = [json.loads(line) for line in raw.splitlines()]
            if len(events) != run.get("rows") or not all(isinstance(e, dict) for e in events):
                raise ValueError("capture row count or shape changed")
        except (OSError, ValueError):
            rejected.append(name)
            continue
        verified.append(name)
        sequence_counts[name] = trade_sequence_counts(events)
        native_constraints[name] = {"provenance": run["provenance"], **native_constraint_evidence(events)}
        handoff = quota_handoff_evidence(events)
        if handoff is None:
            quota_candidates[name] = quota_recovery_candidates(events)
        else:
            quota_handoffs[name] = handoff
        for event in events:
            data = event.get("data")
            if event.get("kind") not in ("order", "order_update") or event.get("domain") != "Trader" or not isinstance(data, dict):
                continue
            exchange = safe_scalar(data.get("ExchangeID")) or "UNKNOWN"
            status = safe_scalar(data.get("OrderStatus")) or "UNKNOWN"
            submit = safe_scalar(data.get("OrderSubmitStatus")) or "UNKNOWN"
            state_pairs[(exchange, event["kind"], status, submit)] += 1
        if name in SELECTED:
            kinds = set(KINDS) | {"login", "account", "settlement_statement", "commission_rate", "margin_rate", "broker_trading_params", "private_sequence", "front_info", "front_connected", "front_disconnected"}
            detailed[name] = {"events_sha256": run["events_sha256"], "published_hash": run.get("published_hash"),
                              "rows": [observation(event, key, index) for index, event in enumerate(events, 1)
                                       if event.get("kind") in kinds and event.get("domain") == "Trader"]}
    return {"schema": 1, "scope": "historical capture excerpts, not production acceptance",
            "verified_inventory_hashes": len(verified), "rejected_runs": rejected,
            "missing_selected": sorted(SELECTED - detailed.keys()),
            "order_state_counts": [{"exchange": k[0], "kind": k[1], "order_status": k[2], "submit_status": k[3], "rows": v} for k, v in sorted(state_pairs.items())],
            "selected_runs": detailed, "alias_scope": "one output only, not evidence of uniqueness",
            "trade_sequence_counts_by_run": sequence_counts,
            "quota_recovery_candidates_by_run": quota_candidates,
            "quota_handoff_evidence_by_run": quota_handoffs,
            "native_constraints_by_run": native_constraints,
            "trade_sequence_semantics": "UNPROVEN; counts are observations, not causal order or coverage",
            "private_stream_coverage": "UNPROVEN", "global_identity_uniqueness": "UNPROVEN"}

def self_test():
    key = b"synthetic"
    event = {"kind": "order", "domain": "Trader", "data": {"OrderSysID": "secret-id", "BrokerID": "private-broker", "OrderStatus": "3", "OrderSubmitStatus": "3", "VolumeTotal": 1}}
    result = observation(event, key, 1)
    assert result["data"]["OrderSysID_alias"] == alias(key, "OrderSysID", "secret-id")
    assert alias(key, "OrderSysID", " 1") != alias(key, "OrderSysID", "1")
    assert "secret-id" not in json.dumps(result) and "private-broker" not in json.dumps(result)
    assert residual({"Balance": "100", "Available": "90", "CurrMargin": "10", "FrozenMargin": "0",
                     "FrozenCash": "0", "FrozenCommission": "0", "PositionProfit": "2"})["balance_minus_available_minus_actual_locks"] == "0"
    base = {"ExchangeID": "DCE", "InstrumentID": "m2701", "TradingDay": "20261201",
            "TradeDate": "20261201", "TradeTime": "09:00:01", "HedgeFlag": "1",
            "TradeID": "secret-trade", "BrokerOrderSeq": 999, "Direction": "0", "OffsetFlag": "0", "SequenceNo": 7}
    opened = {"kind": "trade", "domain": "Trader", "connection": "primary", "data": base}
    closed = {**opened, "data": {**base, "Direction": "1", "OffsetFlag": "1", "SequenceNo": 8}}
    result = trade_sequence_counts([opened, closed])
    assert result["trade"]["same_second_mixed_groups"] == 1
    assert result["trade"]["mixed_groups_with_distinct_positive_cross_offset_sequence"] == 1
    assert result["trade_update"]["rows"] == 0
    assert trade_sequence_counts([opened, {**closed, "data": {**closed["data"], "SequenceNo": 7}}])["trade"]["mixed_groups_with_distinct_positive_cross_offset_sequence"] == 0
    assert trade_sequence_counts([opened, {**closed, "connection": "secondary"}])["trade"]["same_second_mixed_groups"] == 0
    excerpt = observation(opened, key, 2)["data"]
    assert excerpt["SequenceNo"] == 7 and "BrokerOrderSeq" not in excerpt
    assert excerpt["BrokerOrderSeq_alias"] == alias(key, "BrokerOrderSeq", 999)
    assert "secret-trade" not in json.dumps(excerpt)
    common = {"ExchangeID": "DCE", "InstrumentID": "m2701", "TradingDay": "20261201",
              "account_alias": "A", "InvestUnitID": "",
              "identity_evidence": {"broker": "MATCH", "subject_vs_login_user": "MATCH"}}
    def query(kind, request, rows):
        return [{"domain": "Trader", "connection": "primary", "kind": kind,
                 "request_id": request, "is_last": i == len(rows) - 1, "error_id": 0,
                 "data": row} for i, row in enumerate(rows)]
    login = {"domain": "Trader", "connection": "primary", "kind": "login",
             "data": {"TradingDay": "20261201"}, "error_id": 0, "received_ns": "0"}
    positions = [{**common, "PosiDirection": "2", "HedgeFlag": "1", "PositionDate": "1",
                  "Position": 2, "TodayPosition": 2}]
    orders = [{**common, "OrderSysID": "private-open", "Direction": "0",
               "CombOffsetFlag": "0", "CombHedgeFlag": "1", "VolumeTraded": 2},
              {**common, "OrderSysID": "private-close", "Direction": "1",
               "CombOffsetFlag": "1", "CombHedgeFlag": "1", "VolumeTraded": 2}]
    trades = [{**common, "OrderSysID": order["OrderSysID"], "TradeID": f"private-trade-{i}",
               "Direction": order["Direction"], "OffsetFlag": order["CombOffsetFlag"],
               "HedgeFlag": "1", "Volume": 2, "TradeDate": "20261201",
               "TradeTime": "09:00:01"} for i, order in enumerate(orders)]
    events = [login] + query("position", 1, positions) + query("order", 2, orders) + query("trade", 3, trades)
    diagnostic = quota_recovery_candidates(events)
    assert diagnostic["markets"]["DCE"]["same_second_order_ambiguous"] == 1
    assert diagnostic["production_quota_seed"] == "NONE"
    assert "private-" not in json.dumps(diagnostic)
    assert quota_recovery_candidates(events[:-1])["local_checks"]["unusable_connections"] == 1
    inconsistent = [login] + query("position", 1, positions) + query("order", 2, orders) + query("trade", 3, trades[:1])
    assert quota_recovery_candidates(inconsistent)["local_checks"]["unusable_connections"] == 1
    zero = [login] + query("position", 1, [{**positions[0], "TodayPosition": 0}]) + query("order", 2, orders) + query("trade", 3, trades)
    assert quota_recovery_candidates(zero)["markets"]["DCE"]["conditional_current_quota_exact"] == 1
    assert quota_recovery_candidates(zero)["production_quota_seed"] == "NONE"
    # Same current physical inventory and aggregate counters can hide
    # different economic order. The range does not imply individual fees.
    counter_row = {**positions[0], "YdPosition": 2, "OpenVolume": 2,
                   "CloseVolume": 2, "CombPosition": 0, "TasPosition": 0}
    assert position_counter_quota_bounds(counter_row) == ("CONDITIONAL_RANGE", (0, 2))
    assert position_counter_quota_bounds({**counter_row, "YdPosition": 0,
        "Position": 0, "TodayPosition": 0}) == ("CONDITIONAL_EXACT", (0, 0))
    assert position_counter_quota_bounds({**counter_row, "CloseVolume": 0,
        "Position": 4}) == ("CONDITIONAL_EXACT", (2, 2))
    assert position_counter_quota_bounds({**counter_row, "Position": 3}) == ("POSITION_CONFLICT", None)
    assert position_counter_quota_bounds({**counter_row, "TodayPosition": 1}) == ("POSITION_CONFLICT", None)
    assert position_counter_quota_bounds({**counter_row, "TasPosition": 1}) == ("SPECIAL_POSITION", None)
    assert position_counter_quota_bounds(positions[0]) == ("MISSING_FIELDS", None)
    counter_events = [login] + query("position", 1, [counter_row]) + query("order", 2, orders) + query("trade", 3, trades)
    combined = quota_recovery_candidates(counter_events)["markets"]["DCE"]
    assert combined["position_counter_matches_trade_totals"] == 1
    assert combined["joint_conditional_range"] == 1
    close_first = [trades[0], {**trades[1], "TradeTime": "09:00:00"}]
    ordered_events = [login] + query("position", 1, [counter_row]) + query("order", 2, orders) + query("trade", 3, close_first)
    combined = quota_recovery_candidates(ordered_events)["markets"]["DCE"]
    assert combined["joint_conditional_exact"] == 1
    assert combined["joint_at_least_one_today_fee_lot"] == 1
    impossible_row = {**counter_row, "YdPosition": 0, "Position": 0, "TodayPosition": 0}
    impossible = [login] + query("position", 1, [impossible_row]) + query("order", 2, orders) + query("trade", 3, close_first)
    assert quota_recovery_candidates(impossible)["markets"]["DCE"]["joint_conflict"] == 1
    mismatch = [login] + query("position", 1, [{**counter_row, "OpenVolume": 3,
        "CloseVolume": 3}]) + query("order", 2, orders) + query("trade", 3, trades)
    # Under FIFO, closing 3 consumes both old lots and one today, leaving 2.
    combined = quota_recovery_candidates(mismatch)["markets"]["DCE"]
    assert combined["position_counter_conflicts_with_trade_totals"] == 1
    assert combined["joint_not_established"] == 1
    assert "joint_conditional_exact" not in combined
    # Explicit round boundaries; stable data alone never proves server coverage.
    def marker(kind, round, ns, epoch=0):
        return {"kind": "quota_query_round_" + kind, "domain": "Trader",
                "connection": "primary", "received_ns": str(ns),
                "data": {"round": round, "execution_ingress": epoch}}
    config = {"kind": "test_private_flow_configuration", "data": {"private_mode": "RESTART"}}
    rounds = [config, login]
    for r in range(2):
        base = 11 + r*100
        rounds += [marker("begin", r, r*10+1)] + query("position", base, positions)
        rounds += query("order", base+1, orders) + query("trade", base+2, trades)
        rounds += [marker("end", r, r*10+9)]
    stable = quota_handoff_evidence(rounds)
    assert stable["status"] == "LOCALLY_STABLE"
    assert stable["private_trade_comparison"]["query_only"] == 2
    assert stable["production_quota_seed"] == "NONE"
    assert "private-" not in json.dumps(stable)
    dirty = rounds[:-1] + [marker("end", 1, 19, 1)]
    assert quota_handoff_evidence(dirty)["status"] == "LOCALLY_CHANGED_OR_CONFLICT"
    assert quota_handoff_evidence(rounds[:-1])["status"] == "UNUSABLE"
    private = [{**e, "kind": "trade_update", "received_ns": "0"} for e in query("trade", 13, trades)]
    matched = quota_handoff_evidence(rounds[:2] + private + rounds[2:])
    assert matched["private_trade_comparison"]["matching"] == 2
    assert matched["private_query_handoff"] == "UNPROVEN"
    conflict = {**private[0], "data": {**private[0]["data"], "Volume": 3}}
    assert quota_handoff_evidence(rounds[:2] + private + [conflict] + rounds[2:])["status"] == "LOCALLY_CHANGED_OR_CONFLICT"
    changed = [{**e, "data": {**e["data"], "TodayPosition": 1}} if e.get("request_id") == 111 else e for e in rounds]
    assert quota_handoff_evidence(changed)["equal_rounds"]["position"] is False
    late_ingress = {**private[0], "received_ns": "15"}
    assert not quota_handoff_evidence(rounds + [late_ingress])["quiet_local_ingress"]
    assert quota_handoff_evidence(events) is None
    # M3 physical evidence does not depend on trade coverage or quota.
    native_position = {**common, "PosiDirection": "2", "HedgeFlag": "1", "PositionDate": "1",
                       "Position": 3, "TodayPosition": 2, "LongFrozen": 0, "ShortFrozen": 2,
                       "CombPosition": 0, "TasPosition": 0}
    working = [{**common, "OrderSysID": "private-working-a", "Direction": "1",
                "CombOffsetFlag": "1", "CombHedgeFlag": "1", "OrderStatus": "1",
                "VolumeTotalOriginal": 2, "VolumeTraded": 1, "VolumeTotal": 1},
               {**common, "OrderSysID": "private-working-b", "Direction": "1",
                "CombOffsetFlag": "1", "CombHedgeFlag": "1", "OrderStatus": "3",
                "VolumeTotalOriginal": 1, "VolumeTraded": 0, "VolumeTotal": 1}]
    physical = [login] + query("position", 1, [native_position]) + query("order", 2, working)
    observed = native_constraint_evidence(physical)
    dce = observed["markets"]["DCE"]
    assert dce["mixed_close_freeze_leaves_match"] == 1
    assert dce["multiple_working_close_scopes"] == 1 and dce["partial_working_close_scopes"] == 1
    assert observed["production_admission"] == "NONE" and "private-working" not in json.dumps(observed)
    bad = [login] + query("position", 1, [{**native_position, "ShortFrozen": 1}]) + query("order", 2, working)
    assert native_constraint_evidence(bad)["markets"]["DCE"]["freeze_leaves_mismatch"] == 1
    same_side = [login] + query("position", 1, [{**native_position, "LongFrozen": 1}]) + query("order", 2, working)
    assert native_constraint_evidence(same_side)["markets"]["DCE"]["same_side_freeze_nonzero"] == 1
    assert "mixed_close_freeze_leaves_match" not in native_constraint_evidence(same_side)["markets"]["DCE"]
    assert native_constraint_evidence(physical[:-1])["local_checks"]["position_order_pairs_unusable"] == 1
    assert native_constraint_evidence(physical[:2] + [{**opened, "kind": "trade_update"}] + physical[2:])["local_checks"]["position_order_pairs_unusable"] == 1
    definition = {"ExchangeID": "GFEX", "InstrumentID": "private-contract", "ProductClass": "1",
                  "MinLimitOrderVolume": 5, "MaxLimitOrderVolume": 100,
                  "MinMarketOrderVolume": 5, "MaxMarketOrderVolume": 100}
    quantities = native_constraint_evidence(physical + query("instrument", 14, [definition]))
    assert quantities["markets"]["GFEX"]["quantity_fields_observed"] == 1
    assert quantities["markets"]["GFEX"]["quantity_field_shapes"][0]["values"]["MinLimitOrderVolume"] == 5
    assert quantities["offset_quantity_scope"] == "UNPROVEN"
    assert "private-contract" not in json.dumps(quantities)
    dated_positions = [{**native_position, "ExchangeID": "INE", "PositionDate": "1",
                        "Position": 2, "TodayPosition": 2, "ShortFrozen": 1},
                       {**native_position, "ExchangeID": "INE", "PositionDate": "2",
                        "Position": 1, "TodayPosition": 0, "ShortFrozen": 1}]
    dated_working = [{**working[0], "ExchangeID": "INE", "CombOffsetFlag": "3"},
                     {**working[1], "ExchangeID": "INE", "CombOffsetFlag": "4"}]
    dated_cut = [login] + query("position", 1, dated_positions) + query("order", 2, dated_working)
    assert native_constraint_evidence(dated_cut)["markets"]["INE"]["mixed_close_freeze_leaves_match"] == 1
    # A private callback recorded after the query can still arrive inside it.
    timed = [login] + [{**e, "received_ns": str(i)} for i, e in enumerate(physical[1:], 10)]
    late = {**opened, "kind": "trade_update", "received_ns": "11"}
    assert native_constraint_evidence(timed + [late])["local_checks"]["position_order_pairs_unusable"] == 1
    print("evidence excerpt self-test: PASS")

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", nargs="?", type=Path, default=Path("test_data/local/evidence/validation/ctp-6713-inventory.json"))
    parser.add_argument("--root", type=Path, default=Path("test_data/local/evidence/captures"))
    parser.add_argument("--self-test", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--quota-only", action="store_true", help="Output only aggregate quota diagnostics")
    modes.add_argument("--m3-only", action="store_true", help="Output aggregate quota and native physical/quantity observations")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    else:
        output = analyze(args.root.resolve(), json.loads(args.inventory.read_bytes()))
        if args.quota_only:
            output = {k: output[k] for k in ("verified_inventory_hashes", "rejected_runs",
                "quota_recovery_candidates_by_run", "quota_handoff_evidence_by_run",
                "private_stream_coverage")}
        elif args.m3_only:
            output = {k: output[k] for k in ("verified_inventory_hashes", "rejected_runs",
                "quota_recovery_candidates_by_run", "quota_handoff_evidence_by_run",
                "native_constraints_by_run", "private_stream_coverage")}
        print(json.dumps(output, ensure_ascii=False, indent=2))
