#!/usr/bin/env python3
"""Offline arithmetic examples from dated notices in §51. No client tariff or ledger."""
from decimal import Decimal

# One selected product per market, per marginal band (exclusive lower bound,
# OTR <= 2, OTR > 2). Inputs are already aggregated for one contract/day.
BANDS = {
    ("SHFE","rb"): [(4000,"1.5","3"),(8000,"7.5","15"),(40000,"25","50")],
    ("INE","sc"): [(4000,"1.5","3"),(8000,"7.5","15"),(40000,"25","50")],
    ("DCE","m"): [(4000,"0","3"),(8000,"6","15")],
    ("CZCE","MA"): [(4000,"0","3"),(8000,"7.5","15")],
    ("CFFEX","IF"): [(2000,"0","2"),(4000,"4","6"),(8000,"6","8")],
    ("GFEX","ps"): [(4000,"0","1"),(8000,"2","5")],
}


def candidate(product, information, filled_orders):
    if not 0 <= filled_orders <= information:
        raise ValueError("invalid order count")
    # Zero-denominator conventions differ. Every chargeable zero-fill
    # example here lies above three messages, hence in the upper column.
    high = information > 3 * max(1, filled_orders)
    amount = Decimal(0)
    for start, low_rate, high_rate in reversed(BANDS[product]):
        amount += max(information-start, 0)*Decimal(high_rate if high else low_rate)
        information = min(information, start)
    return amount


def test_boundaries():
    for product, bands in BANDS.items():
        assert candidate(product, 2, 0) == candidate(product, 2, 1) == 0
        for start, low, high in bands:
            for fills, rate in [(0, high), (start-1, low)]:
                before, at, after = [candidate(product, n, fills) for n in (start-1,start,start+1)]
                assert after-at == Decimal(rate)
                previous = [b for b in bands if b[0]<start]
                assert at-before == (Decimal(previous[-1][1 if fills else 2]) if previous else 0)
        # One partially executed order with multiple fills counts once.
        # Keep the message total fixed and vary the number of filled orders.
        n = 4500
        assert candidate(product,n,1499) > candidate(product,n,1500)
        assert candidate(product,n,1500) == candidate(product,n,1501)
        assert candidate(product,n,0) == candidate(product,n,1499)
    assert candidate(("CFFEX","IF"),8001,0) == 28008
    assert candidate(("GFEX","ps"),8001,0) == 4005
    print("PASS six offline declaration fee examples, 15 marginal boundaries")


if __name__ == "__main__":
    test_boundaries()
