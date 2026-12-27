#!/usr/bin/env bash
# A uses the actual base checkout with only the same measurement harness and its
# dev dependency added. B/C/D use the working tree. Logs stay in the chosen output.
set -euo pipefail
root="$(git rev-parse --show-toplevel)"
out="$(realpath "$1")"
base="bb82f4af415a1f7c4fd36cb00400732f86754ee3"
mkdir -p "$out"
baseline="$(mktemp -d "$out/base.XXXXXX")"
git -C "$root" archive "$base" | tar -x -C "$baseline"
cp "$root/src/data/bar_benchmark.rs" "$baseline/src/data/bar_benchmark.rs"
python3 - "$baseline" "$root" <<'PY'
from pathlib import Path
import sys
base, root = map(Path, sys.argv[1:])
p = base / "src/data/bar_benchmark.rs"
s = p.read_text()
a = s.index("fn demand(")
b = s.index('#[cfg(not(feature = "hotpath-alloc"))]', a)
p.write_text(s[:a] + """fn demand(kind: BarType, period: BarPeriod, profile: &str) -> Subscriptions {
    assert_eq!(profile, "A");
    let mut desired = Subscriptions::default();
    desired.set_bar(kind, period, true).unwrap();
    desired
}

""" + s[b:])
with (base / "src/data/tests.rs").open("a") as f:
    f.write('\n#[path = "bar_benchmark.rs"]\nmod ctp_bar_bench;\n')
line = next(line for line in (root / "Cargo.toml").read_text().splitlines() if line.startswith("nautilus-data = "))
p = base / "Cargo.toml"
p.write_text(p.read_text().replace("[dev-dependencies]", "[dev-dependencies]\n" + line))
PY
export CARGO_BUILD_JOBS=2 CARGO_NET_OFFLINE=true CARGO_TARGET_DIR="$root/target"
export RUSTFLAGS="${RUSTFLAGS:--D warnings}"
export NAUTILUS_LOG="stdout=Warn;is_colored=false"
export CARGO_INCREMENTAL=0
printf 'baseline=%s\n' "$base" > "$out/benchmark-environment.txt"
rustc -Vv >> "$out/benchmark-environment.txt"
lscpu >> "$out/benchmark-environment.txt"
# Resolve the copied benchmark manifest with its new direct dev dependency
# using Cargo's existing checkout and lock, then verify both builds locked.
cargo check --offline --manifest-path "$baseline/Cargo.toml" --no-default-features > "$out/base-manifest.log" 2>&1
cpu="${CTP_BAR_BENCH_CPU:-$(python3 -c 'import os; print(max(os.sched_getaffinity(0)))')}"
printf 'cpu=%s\n' "$cpu" >> "$out/benchmark-environment.txt"
for mode in timing allocation; do
    declare -A executable=()
    for group in base candidate; do
        manifest="$root/Cargo.toml"
        features=()
        if [[ "$group" == base ]]; then
            # The pinned historical baseline still requires its CTP feature.
            manifest="$baseline/Cargo.toml"
            feature=ctp
            if [[ "$mode" == allocation ]]; then feature=ctp,hotpath-alloc; fi
            features=(--no-default-features --features "$feature")
        elif [[ "$mode" == allocation ]]; then
            features=(--features hotpath-alloc)
        fi
        cargo test --locked --offline --release --no-run --message-format=json \
            --manifest-path "$manifest" "${features[@]}" --lib \
            > "$out/$group-$mode-build.jsonl" 2> "$out/$group-$mode-build.log"
        binary="$(python3 - "$out/$group-$mode-build.jsonl" <<'PYBIN'
import json, sys
rows = [json.loads(line) for line in open(sys.argv[1])]
[path] = [r["executable"] for r in rows if r.get("reason") == "compiler-artifact"
          and r.get("profile", {}).get("test") and r.get("executable")
          and r["target"]["name"] == "nautilus_ctp"]
print(path)
PYBIN
)"
        cp "$binary" "$out/$group-$mode-bin"
        executable[$group]="$out/$group-$mode-bin"
        : > "$out/$group-$mode.log"
    done
    for repeat in 1 2 3 4; do
        order=(base candidate)
        if (( repeat % 2 == 0 )); then order=(candidate base); fi
        for group in "${order[@]}"; do
            profiles=B,C,D
            if [[ "$group" == base ]]; then profiles=A; fi
            printf 'repeat=%s\n' "$repeat" >> "$out/$group-$mode.log"
            CTP_BAR_BENCH_PROFILE="$profiles" taskset -c "$cpu" "${executable[$group]}" \
                benchmark_ctp_bar_profiles --ignored --nocapture --test-threads=1 \
                >> "$out/$group-$mode.log" 2>&1
        done
    done
done
