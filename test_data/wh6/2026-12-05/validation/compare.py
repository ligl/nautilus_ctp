"""Compare native WH6 bars with lower-period WH6 bars and local CTP replays."""

import argparse
import csv
import tomllib
from collections import Counter, defaultdict
from datetime import datetime, time, timedelta
from decimal import Decimal
from pathlib import Path
from zoneinfo import ZoneInfo

KEYS = ('open', 'high', 'low', 'close', 'volume')
MINUTE = timedelta(minutes=1)
BEIJING = ZoneInfo('Asia/Shanghai')
NIGHT_ENDS = {
    'RB2701': '23:00', 'BU2701': '23:00', 'CU2701': '01:00', 'AG2702': '02:30',
    'NR2701': '23:00', 'SC2701': '02:30', 'M2701': '23:00', 'SR701': '23:00',
}
INTRADAY = {'5m': 5, '15m': 15, '30m': 30, '1h': 60}


def record_values(row):
    return tuple(Decimal(row[key]) for key in KEYS)


def records(path):
    with path.open(encoding='utf-8-sig', newline='') as stream:
        return list(csv.DictReader(stream))


def native_bars(path):
    return {datetime.fromisoformat(row['datetime']): record_values(row) for row in records(path)}


def aggregate(rows):
    return (rows[0][0], max(row[1] for row in rows), min(row[2] for row in rows),
            rows[-1][3], sum(row[4] for row in rows))


def minutes(start, end):
    return [start + offset * MINUTE for offset in range((end - start) // MINUTE)]


def schedule(exchange, symbol, day):
    business_day = day['date']
    if exchange == 'CFFEX':
        day_end = '15:15' if symbol.startswith('T') else '15:00'
        day_intervals = [('09:30', '11:30'), ('13:00', day_end)]
    else:
        day_intervals = [('09:00', '10:15'), ('10:30', '11:30'), ('13:30', '15:00')]
    night = []
    if 'night' in day and symbol in NIGHT_ENDS:
        when = day['night']
        start = datetime.combine(when, time(21))
        end = datetime.combine(when, time.fromisoformat(NIGHT_ENDS[symbol]))
        night = minutes(start, end if end > start else end + timedelta(days=1))
    daytime = [stamp for first, last in day_intervals for stamp in minutes(
        datetime.combine(business_day, time.fromisoformat(first)),
        datetime.combine(business_day, time.fromisoformat(last)))]
    return night, daytime


def compare(rows, exchange, contract, kind, day, start, end, calculated, native):
    if native is None:
        status, fields = 'missing native label', ''
    elif calculated is None:
        status, fields = 'missing input', ''
    else:
        fields = ','.join(key for key, a, b in zip(KEYS, calculated, native) if a != b)
        status = 'different' if fields else 'match'
    rows.append((exchange, contract, kind, day, start, end, status, fields,
                 *(calculated or ('',) * 5), *(native or ('',) * 5)))


def intraday_checks(results, exchange, contract, bars, plans, min_start, min_end):
    smallest = bars['1m']
    for day, night, daytime in plans:
        all_slots = night + daytime
        if all_slots[0] < min_start or all_slots[-1] > min_end:
            continue
        end = daytime[-1] + MINUTE
        calculated = aggregate([smallest[stamp] for stamp in all_slots]) if all(
            stamp in smallest for stamp in all_slots) else None
        if end in bars['1d']:
            compare(results, exchange, contract, '1m→1d', day, all_slots[0], end, calculated, bars['1d'][end])
        for period, width in INTRADAY.items():
            native = bars[period]
            first_native, last_native = min(native), max(native)
            policies = [('continuous-time', [all_slots])]
            if night and len(night) % width:
                policies.append(('restart-morning', [night, daytime]))
            for policy, segments in policies:
                for slots in segments:
                    for index in range(0, len(slots), width):
                        chunk = slots[index:index + width]
                        if chunk[0] < first_native or chunk[0] > last_native:
                            continue
                        calculated = aggregate([smallest[stamp] for stamp in chunk]) if all(
                            stamp in smallest for stamp in chunk) else None
                        compare(results, exchange, contract, f'1m→{period} {policy}', day,
                                chunk[0], chunk[-1] + MINUTE, calculated, native.get(chunk[0]))


def weekly_checks(results, exchange, contract, bars, plans, min_start, min_end):
    weeks = defaultdict(list)
    for day, night, daytime in plans:
        weeks[day - timedelta(days=day.weekday())].append((night + daytime, daytime[-1] + MINUTE))
    for slots_with_close in weeks.values():
        closes = [close for _, close in slots_with_close]
        end = closes[-1]
        start = slots_with_close[0][0][0]
        if end not in bars['1w']:
            continue
        daily = bars['1d']
        calculated = aggregate([daily[close] for close in closes]) if all(close in daily for close in closes) else None
        compare(results, exchange, contract, '1d→1w', end.date(), start, end, calculated, bars['1w'][end])
        smallest = bars['1m']
        slots = [stamp for day_slots, _ in slots_with_close for stamp in day_slots]
        if min_start <= start and slots[-1] <= min_end:
            calculated = aggregate([smallest[stamp] for stamp in slots]) if all(
                stamp in smallest for stamp in slots) else None
            compare(results, exchange, contract, '1m→1w', end.date(), start, end, calculated, bars['1w'][end])


def ctp_checks(results, ctp_dir, wh6):
    for path in sorted(ctp_dir.glob('*.csv')):
        for row in records(path):
            if row['period_minutes'] != '1':
                continue
            end = datetime.fromisoformat(row['end']).astimezone(BEIJING).replace(tzinfo=None)
            start = end - MINUTE
            compare(results, 'SHFE', 'RB2701', f'CTP→WH6 1m {path.stem}', row['trading_day'],
                    start, end, record_values(row), wh6.get(start))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('archive', type=Path)
    parser.add_argument('calendar', type=Path)
    parser.add_argument('ctp_replays', type=Path)
    args = parser.parse_args()
    days = tomllib.loads(args.calendar.read_text())['days']
    by_contract = defaultdict(dict)
    for item in records(args.archive / 'manifest.csv'):
        if item['status'] == 'exported':
            by_contract[item['exchange'], item['contract']][item['period']] = native_bars(args.archive / item['csv'])
    rows = []
    for (exchange, contract), bars in by_contract.items():
        plans = [(day['date'], *schedule(exchange, contract, day)) for day in days]
        min_start, min_end = min(bars['1m']), max(bars['1m'])
        intraday_checks(rows, exchange, contract, bars, plans, min_start, min_end)
        weekly_checks(rows, exchange, contract, bars, plans, min_start, min_end)
    ctp_checks(rows, args.ctp_replays, by_contract['SHFE', 'RB2701']['1m'])
    out = args.archive / 'validation'
    with (out / 'comparison.csv').open('w', encoding='utf-8-sig', newline='') as stream:
        writer = csv.writer(stream)
        writer.writerow(('exchange', 'contract', 'comparison', 'trading_day', 'start_beijing',
                         'end_beijing', 'status', 'different_fields',
                         *(f'calculated_{key}' for key in KEYS), *(f'wh6_{key}' for key in KEYS)))
        writer.writerows(rows)
    summary = Counter((row[0], row[1], row[2], row[6]) for row in rows)
    with (out / 'summary.csv').open('w', encoding='utf-8-sig', newline='') as stream:
        writer = csv.writer(stream)
        writer.writerow(('exchange', 'contract', 'comparison', 'status', 'count'))
        writer.writerows((*key, count) for key, count in sorted(summary.items()))
    for kind in sorted({row[2] for row in rows}):
        print(kind, dict(Counter(row[6] for row in rows if row[2] == kind)))


if __name__ == '__main__':
    main()
