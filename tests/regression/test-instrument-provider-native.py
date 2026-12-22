"""Compile a matching header-only CTP query fixture and verify the public Provider lifecycle."""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile


def compile_fixture(headers, directory, family):
    source = Path(__file__).with_name("ctp-provider-fixture.cpp")
    header = (headers / "ThostFtdcTraderApi.h").read_text(errors="replace")
    version = "v6.7.13" if family == "ctp" else "openctp-tts v6.7.2_fixture"
    private = re.search(r"virtual void SubscribePrivateTopic\(([^)]*)\)", header)
    if not private or (("," in private[1]) != (family == "ctp")):
        raise ValueError("Trader header does not match selected SDK family")
    handled = {"RegisterSpi", "Init", "Release", "ReqUserLogin", "ReqQryInstrument"}
    stubs = []
    for sig in re.findall(r"^\s*virtual ([^;{}]+)\s*=\s*0\s*;", header, re.MULTILINE):
        result, name, args = re.fullmatch(r"(.+?)\s*(\w+)\((.*)\)\s*", sig).groups()
        if name in handled:
            continue
        result = re.sub(r"\s*\*\s*", "*", result.strip())
        value = {"void": "", "int": "return -1;", "const char*": 'return "";'}[result]
        if name in {"SubscribePrivateTopic", "SubscribePublicTopic"}:
            value = f'std::puts("FIXTURE unexpected {name}"); std::fflush(stdout); std::abort();'
        stubs.append(f"{result} {name}({args}) override {{ {value} }}")
    (directory / "provider-unimplemented.inc").write_text("\n".join(stubs))
    library = directory / "fixture-provider.so"
    subprocess.run(["c++", "-std=c++20", "-shared", "-fPIC", "-I", str(headers),
                    "-I", str(directory), f'-DFIXTURE_VERSION="{version}"',
                    f"-DFIXTURE_HAS_PRODUCTION_MODE={int(family == 'ctp')}",
                    str(source), "-o", str(library)], check=True)
    return library


async def run(args):
    with tempfile.TemporaryDirectory(prefix="ctp-provider-fixture-") as name:
        root = Path(name)
        library = compile_fixture(args.headers, root, args.family)
        flow = root / "flow"
        flow.mkdir()
        env = os.environ.copy()
        env["TMPDIR"] = str(flow)
        events = []
        with args.log.open("x") as log:
            child = await asyncio.create_subprocess_exec(
                args.binary, str(library), *(["--discovery"] if args.discovery else []),
                env=env, stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
            try:
                async with asyncio.timeout(35):
                    async for raw in child.stdout:
                        line = raw.decode(errors="replace").strip()
                        log.write(line + "\n")
                        log.flush()
                        if line.startswith(("FIXTURE ", "PROVIDER ")):
                            events.append(line)
                            print(line, flush=True)
                        if line.startswith("FIXTURE query cancel2701 "):
                            child.send_signal(signal.SIGUSR1)
                        if line == "PROVIDER retry pending":
                            child.stdin.write(b"R")
                            await child.stdin.drain()
                    code = await child.wait()
                assert code == 0, f"fixture child failed: {code}"
                if args.discovery:
                    verify_discovery(events)
                else:
                    verify(events)
                assert not list(flow.glob("nautilus-ctp-td-*")), "Leaked TD flow directories"
                def digest(path):
                    return hashlib.sha256(Path(path).read_bytes()).hexdigest()
                result = {"family": args.family, "discovery": args.discovery, "head": subprocess.check_output(
                    ["git", "rev-parse", "HEAD"], text=True).strip(), "events": events,
                    "binary_sha256": digest(args.binary), "fixture_sha256": digest(library),
                    "header_path": str((args.headers / "ThostFtdcTraderApi.h").resolve()),
                    "header_sha256": digest(args.headers / "ThostFtdcTraderApi.h"),
                    "log_sha256": digest(args.log), "child_exit": code}
                with args.log.with_suffix(args.log.suffix + ".json").open("x") as out:
                    json.dump(result, out, indent=2)
                print("provider fixture: PASS")
            finally:
                if child.returncode is None:
                    child.kill()
                    await child.wait()


def verify(events):
    # Only the release-worker start vs. retry-pending observation may race.
    expected = [
        "FIXTURE open", "FIXTURE query rb2701 id=3", "FIXTURE released",
        "PROVIDER initial loaded",
        "FIXTURE open", "FIXTURE query hc2701 id=3", "FIXTURE query bad2701 id=4",
        "FIXTURE released", "PROVIDER batch rollback",
        "FIXTURE open", "FIXTURE query silent2701 id=3", "FIXTURE released",
        "PROVIDER timeout rollback",
        "FIXTURE open", "FIXTURE query cancel2701 id=3",
    ]
    assert events[:len(expected)] == expected, events
    tail = events[len(expected):]
    assert len(tail) == 8, tail
    assert set(tail[:3]) == {"FIXTURE release waiting", "PROVIDER cancelled rollback", "PROVIDER retry pending"}, tail
    assert tail.index("PROVIDER cancelled rollback") < tail.index("PROVIDER retry pending")
    assert tail[3:] == ["FIXTURE released", "FIXTURE open", "FIXTURE query hc2701 id=3",
                        "FIXTURE released", "PROVIDER retry loaded"], tail


def verify_discovery(events):
    expected = ["FIXTURE open", "FIXTURE query rb2701 id=3", "FIXTURE released",
                "PROVIDER initial loaded"]
    for marker in ("loaded", "duplicate rollback", "error rollback", "overflow rollback", "empty rollback"):
        expected += ["FIXTURE open", "FIXTURE query  id=3", "FIXTURE released",
                     f"PROVIDER discovery {marker}"]
    assert events == expected, events


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--headers", type=Path, required=True)
    parser.add_argument("--family", choices=["ctp", "openctp"], required=True)
    parser.add_argument("--discovery", action="store_true")
    parser.add_argument("--binary", default="./target/debug/examples/instrument_provider_fixture")
    asyncio.run(run(parser.parse_args()))
