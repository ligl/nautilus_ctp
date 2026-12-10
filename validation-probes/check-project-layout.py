#!/usr/bin/env python3
"""Check tracked local Markdown link paths, script syntax, and immutable Git pins."""
import ast
from pathlib import Path
import re
import subprocess
import tomllib
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
PIN = {"nautilus_trader": "663695d39621a249858e2e05c64b1e2035d5b803"}
tracked = {s.decode() for s in subprocess.check_output(
    ["git", "ls-files", "-z"], cwd=ROOT).split(b"\0") if s}
errors = []
pins = {}
md_count = 0
for rel in sorted(tracked):
    p = ROOT / rel
    if p.suffix == ".md":
        md_count += 1
        for target in re.findall(r"\]\(([^)\s]+)\)", p.read_text()):
            url = urlsplit(target)
            if url.scheme or url.netloc or not url.path:
                continue
            dest = (p.parent / unquote(url.path)).resolve()
            if not dest.is_relative_to(ROOT):
                errors.append(f"{rel}: link escapes repository: {target}")
                continue
            path = dest.relative_to(ROOT).as_posix()
            if path not in tracked and not any(s.startswith(path.rstrip("/") + "/") for s in tracked):
                errors.append(f"{rel}: missing tracked target {target}")
    elif p.suffix == ".py":
        ast.parse(p.read_text(), filename=rel)
    elif p.suffix == ".sh":
        if subprocess.run(["bash", "-n", str(p)]).returncode:
            errors.append(f"{rel}: shell syntax error")
    elif p.name == "Cargo.toml":
        if (p.parent / "Cargo.lock").relative_to(ROOT).as_posix() not in tracked:
            errors.append(f"{rel}: missing tracked lock")
        manifest = tomllib.loads(p.read_text())
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, dep in manifest.get(section, {}).items():
                if not isinstance(dep, dict) or "git" not in dep:
                    continue
                git = dep["git"].rstrip("/")
                key = git.removesuffix(".git")
                rev = dep.get("rev", "")
                if not re.fullmatch(r"[0-9a-f]{40}", rev):
                    errors.append(f"{rel}: {name} must use immutable revision")
                if key in pins and pins[key] != rev:
                    errors.append(f"{rel}: conflicting Git pin {key}")
                pins[key] = rev
                expected = PIN.get(key.rsplit("/", 1)[-1])
                if expected and rev != expected:
                    errors.append(f"{rel}: unexpected Nautilus pin {rev}")
if errors:
    raise SystemExit("\n".join(errors))
print(f"PASS tracked paths={len(tracked)} markdown={md_count} git_pins={len(pins)}")
print("Scope: local link paths (not fragments or external URLs), script syntax, direct manifest Git pins and lock presence.")
