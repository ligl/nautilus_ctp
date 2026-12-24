#!/usr/bin/env python3
"""Check tracked local Markdown link paths, script syntax, and immutable Git pins."""
import ast
from pathlib import Path
import re
import subprocess
import tomllib
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[2]
NAUTILUS_GIT = "https://github.com/nautechsystems/nautilus_trader"
tracked = {s.decode() for s in subprocess.check_output(
    ["git", "ls-files", "-z"], cwd=ROOT).split(b"\0") if s}
errors = []
pins = {}
md_count = 0
root_manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
workspace = root_manifest["workspace"]
root_deps = workspace["dependencies"]
excluded = {p.resolve() for pattern in workspace.get("exclude", [])
            for p in ROOT.glob(pattern)}
members = {"Cargo.toml"}
for pattern in workspace["members"]:
    matches = [p for p in ROOT.glob(pattern) if p.resolve() not in excluded]
    if not matches:
        errors.append(f"workspace member pattern has no matches: {pattern}")
    for member in matches:
        rel = (member / "Cargo.toml").relative_to(ROOT).as_posix()
        if rel not in tracked:
            errors.append(f"workspace member manifest not tracked: {rel}")
        members.add(rel)


def dependency_tables(manifest):
    sections = ("dependencies", "dev-dependencies", "build-dependencies")
    for section in sections:
        yield section, manifest.get(section, {})
    for target, config in manifest.get("target", {}).items():
        for section in sections:
            yield f"target.{target}.{section}", config.get(section, {})
    yield "workspace.dependencies", manifest.get("workspace", {}).get("dependencies", {})


def is_nautilus(name, dep):
    if name.startswith("nautilus-"):
        return True
    return isinstance(dep, dict) and (
        dep.get("package", "").startswith("nautilus-")
        or dep.get("git", "").rstrip("/").removesuffix(".git") == NAUTILUS_GIT
    )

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
        member = rel in members
        manifest = tomllib.loads(p.read_text())
        own_lock = (p.parent / "Cargo.lock").relative_to(ROOT).as_posix()
        lock = "Cargo.lock" if member else own_lock
        if lock not in tracked:
            errors.append(f"{rel}: missing tracked lock {lock}")
        if member and rel != "Cargo.toml":
            if own_lock in tracked:
                errors.append(f"{rel}: workspace member must not track {own_lock}")
            if "workspace" in manifest:
                errors.append(f"{rel}: member declares a nested workspace")
        for section, table in dependency_tables(manifest):
            for name, dep in table.items():
                if is_nautilus(name, dep) or is_nautilus(name, root_deps.get(name)):
                    location = f"{rel}: {section}.{name}"
                    if rel == "Cargo.toml" and section == "workspace.dependencies":
                        if name == "nautilus-ctp":
                            if not isinstance(dep, dict) or dep.get("path") != "." or dep.get("git"):
                                errors.append(f"{location}: local adapter must use path = \".\"")
                        elif (not isinstance(dep, dict)
                              or dep.get("git", "").rstrip("/").removesuffix(".git") != NAUTILUS_GIT):
                            errors.append(f"{location}: upstream Nautilus source must be {NAUTILUS_GIT}")
                    elif (not member or not isinstance(dep, dict)
                          or dep.get("workspace") is not True or name not in root_deps
                          or set(dep) - {"workspace", "features", "optional"}):
                        errors.append(f"{location}: Nautilus must inherit root workspace dependency")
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
# Validate locked upstream sources too; an alternate revision must not slip in
# through a transitive dependency. Workspace packages themselves are local.
if "Cargo.lock" in tracked:
    locked = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    local_packages = {tomllib.loads((ROOT / rel).read_text())["package"]["name"]
                      for rel in members if rel in tracked}
    expected_rev = pins.get(NAUTILUS_GIT)
    sources = set()
    for package in locked:
        name = package["name"]
        source = package.get("source", "")
        if not name.startswith("nautilus-") or (name in local_packages and not source):
            continue
        origin, separator, revision = source.removeprefix("git+").partition("?rev=")
        if (not source.startswith("git+") or not separator
                or origin.rstrip("/").removesuffix(".git") != NAUTILUS_GIT
                or not expected_rev or revision != f"{expected_rev}#{expected_rev}"):
            errors.append(f"Cargo.lock: {name} uses unexpected Nautilus source {source!r}")
        sources.add(source)
    if len(sources) != 1:
        errors.append(f"Cargo.lock: expected exactly one upstream Nautilus source, got {len(sources)}")

if errors:
    raise SystemExit("\n".join(errors))
print(f"PASS tracked paths={len(tracked)} markdown={md_count} git_pins={len(pins)}")
print("Scope: local link paths (not fragments or external URLs), script syntax, workspace Nautilus inheritance, immutable Git pins and shared lock sources.")
