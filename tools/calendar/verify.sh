#!/bin/sh
# Run at the consumer on the exact candidate directory.
set -eu
root=${1:?candidate directory required}
year=${2:?year required}
for exchange in SHFE INE DCE CZCE CFFEX GFEX; do
    test -f "$root/$exchange/$year.toml" && test -f "$root/$exchange/schedule.toml" || { echo "Missing $exchange calendar or schedule" >&2; return 1; }
done
exec ctp-calendar --root "$root" check
