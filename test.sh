#!/usr/bin/env bash
# Test-process logging only; caller may override NAUTILUS_LOG.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
export NAUTILUS_LOG="${NAUTILUS_LOG:-stdout=Warn}"
exec cargo test --locked "$@"
