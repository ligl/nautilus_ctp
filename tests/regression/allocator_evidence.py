"""Identify the ordinary Rust lib-test allocator from the measured checkout."""
import tomllib


def test_allocator_evidence(root, env):
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    lib = (root / "src/lib.rs").read_text()
    dependencies = manifest.get("dev-dependencies", {})
    if "mimalloc" in dependencies:
        if "static TEST_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;" not in lib:
            raise ValueError("Unknown mimalloc test allocator binding")
        lock = tomllib.loads((root / "Cargo.lock").read_text())
        versions = {}
        for name in ("mimalloc", "libmimalloc-sys"):
            matches = [p["version"] for p in lock["package"] if p["name"] == name]
            if len(matches) != 1:
                raise ValueError(f"Missing or ambiguous allocator lock entry: {name}")
            versions[name] = matches[0]
        return {"name": "mimalloc", "versions": versions,
                "environment": {k: v for k, v in sorted(env.items())
                                if k.startswith("MIMALLOC_") or k in ("LD_PRELOAD", "LD_LIBRARY_PATH")}}
    # Historical System baselines predate the explicit lib-test allocator.
    if "#[global_allocator]" in lib:
        raise ValueError("Unknown explicit test allocator")
    return {"name": "system",
            "environment": {k: v for k, v in sorted(env.items())
                            if k.startswith("MALLOC_") or k in ("GLIBC_TUNABLES", "LD_PRELOAD", "LD_LIBRARY_PATH")}}
