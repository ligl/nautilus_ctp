#!/usr/bin/env python3
"""Restore the previously measured SimNow 6.7.13 SDK, without networking or overwrites."""
import argparse
import hashlib
from io import BytesIO
import os
from pathlib import Path
import subprocess
import tarfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
DEST = ROOT / "test_data/local/sdk/simnow/6.7.13"
PIN = "f5d1e3244bb1e8831742e0efbe7a707780e39261"
SDK_PATH = "ctp-dyn/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64"
ARCHIVE_HASH = "a15958da251fe8d375fc66f56721ef067b2f300bc7979572e4eaf95d53ca8ae5"
# ENV-PREP-001, immutable historical record.
MEMBERS = {
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/error.xml": "d897f39de923f4072e145f897bbbb35a14da23c6c8464be41a3094f6c9548a50",
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcTraderApi.h": "df5cf99ca5f4e4a1539c645fc39701a4b88d13eef654ab1de5a006c1fbec4fe8",
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/thosttraderapi_se.so": "8f919d0f75f407b0d7960358acee5f55864744be589f16cb545a91ab8cb80403",
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/error.dtd": "dd55164c51f78d5e75144bdfeb82732ff10adb9ef9d7b9acb1acfe660c40b93f",
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiStruct.h": "027eb9f24ab7a00a3f7c97bf2f36ecb59931aed850a4064ed790ff6308993d92",
    "v6.7.13_20260225_traderapi.zip!v6.7.13_20260225_api_traderapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_traderapi_se_linux64/ThostFtdcUserApiDataType.h": "78e9b44b472930d443ef3df72f35b3636f3b4859d8720fb12f494144f9ec0c67",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/error.xml": "d897f39de923f4072e145f897bbbb35a14da23c6c8464be41a3094f6c9548a50",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/thostmduserapi_se.so": "204ad48dd082b2282422c5826b3d006d7e865833ae91556d6cf7c6aea8c56a18",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/error.dtd": "dd55164c51f78d5e75144bdfeb82732ff10adb9ef9d7b9acb1acfe660c40b93f",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/ThostFtdcUserApiStruct.h": "027eb9f24ab7a00a3f7c97bf2f36ecb59931aed850a4064ed790ff6308993d92",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/ThostFtdcUserApiDataType.h": "78e9b44b472930d443ef3df72f35b3636f3b4859d8720fb12f494144f9ec0c67",
    "v6.7.13_20260225_mduserapi.zip!v6.7.13_20260225_api_mduserapi_linux64.tar!v6.7.13_20260225_api/v6.7.13_20260225_api_mduserapi_se_linux64/ThostFtdcMdApi.h": "26b0550108248489b489bc0fc2b641e075bf1dcba78aea7be6e6d8e6dbc7f734"
}
BUILD_HASHES = {
    "ThostFtdcMdApi.h": "01f88eee8fff335db79cc42a7276a26fa7ed1292ef543dbc7ea76c1444548718",
    "ThostFtdcTraderApi.h": "54f124bdd6bceca664f4274517a9ab2f23ac293136a20b2f730c329788a082d3",
    "ThostFtdcUserApiDataType.h": "57689527f11c3fd880c4216ccb31df25bab28ce6f45f322a644d2ed9fcd076d2",
    "ThostFtdcUserApiStruct.h": "59a07b48a7d072d5fe6312bf1310a2fee5b123f5e00322b17d837f6c51f3da65"
}
LIB_HASHES = {Path(k.split("!")[-1]).name: v for k, v in MEMBERS.items() if k.endswith(".so")}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def checked(data, expected, name):
    if digest(data) != expected:
        raise ValueError(f"SHA256 mismatch: {name}")
    return data


def from_archive(path):
    content = {}
    with zipfile.ZipFile(BytesIO(checked(path.read_bytes(), ARCHIVE_HASH, "original archive"))) as outer:
        for member, expected in MEMBERS.items():
            inner, tar, name = member.split("!")
            with zipfile.ZipFile(BytesIO(outer.read(inner))) as z:
                with tarfile.open(fileobj=BytesIO(z.read(tar)), mode="r:*") as t:
                    item = t.getmember(name)
                    if not item.isfile():
                        raise ValueError(f"Not a regular archive member: {name}")
                    raw = checked(t.extractfile(item).read(), expected, name)
            leaf = Path(name).name
            rel = ("lib/" if leaf.endswith(".so") else "include/") + leaf
            if rel in content and content[rel] != raw:
                raise ValueError(f"Conflicting common SDK file: {leaf}")
            content[rel] = raw
    for name, expected in BUILD_HASHES.items():
        decoded = content["include/" + name].decode("gb18030")
        # Preserve the historically measured build-copy bytes. Accept either
        # byte-preserving decoding or universal-newline decoding only by hash.
        choices = (decoded.encode("utf-8"), decoded.replace("\r\n", "\n").replace("\r", "\n").encode("utf-8"))
        candidates = [data for data in choices if digest(data) == expected]
        if not candidates:
            raise ValueError(f"Historical UTF-8 build header mismatch: {name}")
        content["build-include/" + name] = candidates[0]
    return content


def git(checkout, *args):
    return subprocess.check_output(["git", "-C", str(checkout), *args])


def from_cache():
    cache = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo") / "git/checkouts"
    matches = []
    for checkout in cache.glob("ctp2rs-*/" + PIN[:7] + "*"):
        if git(checkout, "rev-parse", "HEAD").decode().strip() == PIN:
            matches.append(checkout)
    if len(matches) != 1:
        raise ValueError(f"Expected one pinned ctp2rs checkout, found {len(matches)}")
    checkout = matches[0]
    content = {}
    for name in (*LIB_HASHES, *BUILD_HASHES):
        rel = SDK_PATH + "/" + name
        # Read committed bytes, not potentially modified checkout files.
        raw = git(checkout, "show", PIN + ":" + rel)
        if name in LIB_HASHES:
            content["lib/" + name] = checked(raw, LIB_HASHES[name], name)
        else:
            raw.decode("utf-8")
            content["build-include/" + name] = raw
    return content


def install(content):
    for rel, data in content.items():
        path = DEST / rel
        if path.is_symlink() or (path.exists() and path.read_bytes() != data):
            raise ValueError(f"Existing different file, refusing overwrite: {rel}")
    os.umask(0o077)
    for rel, data in content.items():
        path = DEST / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists():
            with path.open("xb") as f:
                f.write(data)
    for rel, data in content.items():
        checked((DEST / rel).read_bytes(), digest(data), rel)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, help="exact historical archive; default checks ~/Downloads")
    args = parser.parse_args()
    path = args.archive or Path.home() / "Downloads/v6.7.13_20260225_trader.zip"
    if args.archive is not None or path.is_file():
        content = from_archive(path)
        source = "HISTORICAL_ARCHIVE_HASH_MATCH"
    else:
        content = from_cache()
        source = "PINNED_CTP2RS_CACHE_LIBRARY_HASH_MATCH"
    install(content)
    print(f"PASS source={source} files={len(content)} destination={DEST}")
    if source.startswith("PINNED"):
        print("Build headers are pinned ctp2rs bytes; original raw headers were not recovered.")
    print("Library hashes match historical baseline; SDK smoke is still required.")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, tarfile.TarError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"BLOCKED: {error}") from None
