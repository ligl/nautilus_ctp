#!/usr/bin/env bash
# Ordinary Cargo tests by default; --full runs the complete offline suite.
set -euo pipefail
if [[ "${1:-}" == "--full" ]]; then
    shift
    exec bash "$(dirname -- "${BASH_SOURCE[0]}")/tests/regression/run-project-validation.sh" "$@"
fi
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn}"
exec cargo test --locked "$@"
