#!/usr/bin/env python3
# /// script
# requires-python = ">=3.13,<3.14"
# dependencies = ["gm==3.0.193", "pandas", "six"]
# ///
"""Compatibility CLI. Internal Python callers use goldminer_tool, not gm."""
# Preserve existing offline scripts that loaded this file directly.
from goldminer_tool import *  # noqa: F403
from goldminer_tool import main

if __name__ == "__main__":
    raise SystemExit(main())
