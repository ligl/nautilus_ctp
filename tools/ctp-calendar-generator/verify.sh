#!/bin/sh
# Run at the consumer on the exact candidate directory.
set -eu
root=${1:?candidate directory required}
year=${2:?year required}
for exchange in SHFE INE DCE CZCE CFFEX GFEX; do
    for name in "$year.toml" schedule.toml; do
        if [ ! -f "$root/$exchange/$name" ]; then
            printf 'Missing calendar file: %s\n' "$root/$exchange/$name" >&2
            exit 1
        fi
    done
done
exec ctp-calendar --root "$root" check
