import unittest
from datetime import datetime, timezone
from unittest.mock import Mock

from fetch import select_contracts, query_batch


class FetchTests(unittest.TestCase):
    def test_overlapping_lifecycle(self):
        def row(symbol, first, last):
            return dict(symbol="INE."+symbol, listed_date=first, delisted_date=last)
        rows = [row("ec2702", datetime(2026, 12, 30, 16, tzinfo=timezone.utc), "2027-02-22"),
                row("ec2512", "2024-01-01", "2025-12-31"),
                row("ec2802", "2027-01-01", "2028-02-01"),
                row("ec601", "2025-01-01", "2026-01-01"), {"symbol": "INE.EC00"}]
        result = select_contracts(rows, "INE", {"EC"}, 2026)
        self.assertEqual([r["symbol"] for r in result], ["INE.ec2702", "INE.ec601"])
        self.assertEqual(result[0]["listed_date"], "2026-12-31")

    def test_bad_lifetime(self):
        with self.assertRaises(ValueError):
            select_contracts([{"symbol": "INE.ec2702"}], "INE", {"EC"}, 2026)

    def test_retry_only_missing(self):
        api = Mock()
        api.get_trading_session.side_effect = [[dict(symbol="INE.ec2701")], [dict(symbol="INE.EC2702")]]
        rows, diag = query_batch(api, ["INE.ec2701", "INE.ec2702"])
        self.assertEqual(len(rows), 2)
        self.assertEqual(diag, [dict(symbol="INE.ec2702", single="returned")])
        api.get_trading_session.assert_called_with("INE.ec2702", df=False)

    def test_missing_does_not_invent_row(self):
        for value, expected in [([], "empty"), (RuntimeError("private"), "RuntimeError")]:
            api = Mock()
            api.get_trading_session.side_effect = [[], value]
            rows, diag = query_batch(api, ["INE.ec2702"])
            self.assertEqual(rows, [])
            self.assertEqual(diag, [dict(symbol="INE.ec2702", single=expected)])

    def test_wrong_identity(self):
        api = Mock()
        api.get_trading_session.side_effect = [[], [dict(symbol="INE.ec2703")]]
        with self.assertRaises(ValueError):
            query_batch(api, ["INE.ec2702"])
