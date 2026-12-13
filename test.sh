#!/usr/bin/env bash
# Ordinary Cargo tests by default; --full runs the complete offline suite.
set -euo pipefail
# Keep warnings and errors in both ordinary and full test runs.
# Native evidence probes may enable Info in their captured child logs.
export NAUTILUS_LOG="stdout=Warn;is_colored=false"
if [[ "${1:-}" == "--full" ]]; then
    shift
    exec bash "$(dirname -- "${BASH_SOURCE[0]}")/tests/regression/run-project-validation.sh" "$@"
fi
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
exec cargo test --locked "$@"
