#!/usr/bin/env bash
# V0: compile existing SDK candidate profiles without connecting to any front.
# Current baseline only: root features ctp-simnow and ctp-tts.
set -u -o pipefail

root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)" || exit 2
cd "$root" || exit 2
profile="${1:-official}"
case "$profile" in
    official)
        version=6.7.13
        envdir="$root/target/test-environments/simnow/$version"
        feature=ctp-simnow
        probe_feature=simnow
        probe_bin=nautilus-ctp-simnow-probe
        expected_features=ctp_v6_7_13,dynlib,union,v1alpha1
        md_hash=204ad48dd082b2282422c5826b3d006d7e865833ae91556d6cf7c6aea8c56a18
        td_hash=8f919d0f75f407b0d7960358acee5f55864744be589f16cb545a91ab8cb80403
        unset CTP_API_INCLUDE_DIR
        ;;
    openctp)
        version=6.7.11
        envdir="$root/target/test-environments/tts/$version"
        feature=ctp-tts
        probe_feature=tts
        probe_bin=nautilus-ctp-tts-probe
        expected_features=ctp_v6_7_11,dynlib,openctp,union,v1alpha1
        md_hash=c81a6fdb0c70110190fa6a64d138c0fcb13c33cca076a3dde9f479af6c45a887
        td_hash=6f4b31f178be5433d12deb8533f9cb3876f5429e8bbd76ed0d4e64fadb1486ad
        export CTP_API_INCLUDE_DIR="$envdir/build-include"
        ;;
    *) printf 'usage: %s [official|openctp]\n' "$0" >&2; exit 2 ;;
esac
for tool in cargo rustc sha256sum timeout readelf nm; do
    command -v "$tool" >/dev/null 2>&1 || { printf 'Missing tool: %s\n' "$tool" >&2; exit 2; }
done
[[ "$(uname -s)" == Linux && "$(uname -m)" == x86_64 ]] || exit 2
git diff --quiet && git diff --cached --quiet || { echo 'Tracked working tree is dirty' >&2; exit 2; }
mkdir -p target/validation || exit 2
out="$(mktemp -d "$root/target/validation/v0-$profile.XXXXXX")" || exit 2
# Fresh per invocation, outside evidence directory. Do not archive build artifacts.
export CARGO_TARGET_DIR="$root/target/$(basename "$out")-build"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
flags=(--locked)
if [[ "${D1_OFFLINE:-0}" == 1 ]]; then flags+=(--offline); fi
if [[ -z "${LIBCLANG_PATH:-}" && -d /usr/lib/llvm-18/lib ]]; then
    export LIBCLANG_PATH=/usr/lib/llvm-18/lib
fi
md="$envdir/lib/thostmduserapi_se.so"
td="$envdir/lib/thosttraderapi_se.so"
probe="$root/validation-probes/tts-probe/Cargo.toml"
failed=0
{
    git rev-parse HEAD
    git status --porcelain
    rustc -Vv
    cargo -V
    uname -sm
    printf 'profile=%s\nfeature=%s\nCTP_API_INCLUDE_DIR=%s\nCARGO_TARGET_DIR=%s\nLIBCLANG_PATH=%s\n' \
        "$profile" "$feature" "${CTP_API_INCLUDE_DIR-<unset>}" "$CARGO_TARGET_DIR" "${LIBCLANG_PATH-<unset>}"
} > "$out/environment.txt" 2>&1
printf 'case\tstatus\texit\n' > "$out/status.tsv"

run() {
    local label="$1" rc
    shift
    { printf '$'; printf ' %q' "$@"; printf '\n'; "$@"; } > "$out/$label.log" 2>&1
    rc=$?
    printf '%s\tEXIT_%s\t%s\n' "$label" "$rc" "$rc" >> "$out/status.tsv"
    printf '%s exit=%s\n' "$label" "$rc"
    if (( rc != 0 )); then failed=1; fi
    return "$rc"
}
skip() { printf '%s\tNOT_RUN_%s\t-\n' "$1" "$2" >> "$out/status.tsv"; failed=1; }

# Only load the exact historical candidate files. Their recorded provenance is
# limited (ENV-PREP-001); this does not approve them for production.
printf '%s  %s\n%s  %s\n' "$md_hash" "$md" "$td_hash" "$td" > "$out/expected-libraries.txt"
if run library-hashes sha256sum -c "$out/expected-libraries.txt"; then
    run md-elf readelf -h -d "$md"
    run td-elf readelf -h -d "$td"
    run md-symbols nm -D -C --defined-only "$md"
    run td-symbols nm -D -C --defined-only "$td"
    if run build-version-tool rustc --edition=2024 validation-probes/ctp-sdk-version.rs -o "$out/version-tool"; then
        run native-version timeout 15s "$out/version-tool" "$md" "$td" "$version"
        rm -f "$out/version-tool"
    else skip native-version BUILD_FAILED; fi
else skip native-version HASH_MISMATCH; fi

# Verify exact feature resolution before invoking the dependency build script.
check_tree() {
    local log="$1" actual
    actual="$(awk -F '|' '/^ctp2rs v[^|]*\|/ {print $2; exit}' "$log" | tr ',' '\n' | sed 's/^ *//;s/ *$//' | sort | paste -sd, -)"
    printf 'expected=%s\nactual=%s\n' "$expected_features" "$actual"
    [[ "$actual" == "$expected_features" ]]
}
if [[ "$profile" == openctp ]]; then
    # Exact normalized headers from ENV-PREP-001, before any CTP_API_INCLUDE_DIR override.
    cat > "$out/expected-headers.txt" <<EOF
d86f42f19f79bf6566e03c005a0467907932eecb9d790e7b6dc56ce5c85be6f6  $CTP_API_INCLUDE_DIR/ThostFtdcMdApi.h
82d59955ff6ae9e9d590e3a2b30ca44c5b66beeb93ee8cc3783835a5df6535a4  $CTP_API_INCLUDE_DIR/ThostFtdcTraderApi.h
0e83c85a4e1a6660f707f82666d565cb026c1c0971c31f0c78676b8b28bcb4e4  $CTP_API_INCLUDE_DIR/ThostFtdcUserApiDataType.h
9efebd2f0d52f38582fbcfdb17be811c4e1c79c49cf55668d6d5208bb7a4cc52  $CTP_API_INCLUDE_DIR/ThostFtdcUserApiStruct.h
976c5dd836e2934620be5ea3fa0f7ae10fec51cd744034dd492d06642974473b  $CTP_API_INCLUDE_DIR/error.xml
EOF
    if ! run header-hashes sha256sum -c "$out/expected-headers.txt"; then
        skip root-build HEADER_MISMATCH
        skip native-probe-build HEADER_MISMATCH
        skip tts-node-build HEADER_MISMATCH
        printf 'Evidence directory: %s\n' "$out"
        (cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS"
        exit 1
    fi
fi
if run root-tree cargo tree "${flags[@]}" --no-default-features --features "$feature" \
    --prefix none --format '{p}|{f}' -i ctp2rs &&
    run root-feature-check check_tree "$out/root-tree.log"; then
    run root-build cargo build "${flags[@]}" --no-default-features --features "$feature" -vv
    run root-test-build cargo test "${flags[@]}" --no-default-features --features "$feature" --no-run
else
    skip root-build FEATURE_GRAPH
    skip root-test-build FEATURE_GRAPH
fi
if run native-probe-tree cargo tree "${flags[@]}" --manifest-path "$probe" \
    --no-default-features --features "$probe_feature" --prefix none --format '{p}|{f}' -i ctp2rs &&
    run native-probe-feature-check check_tree "$out/native-probe-tree.log"; then
    run native-probe-build cargo build "${flags[@]}" --manifest-path "$probe" \
        --no-default-features --features "$probe_feature" --bin "$probe_bin" -vv
    run native-probe-test-build cargo test "${flags[@]}" --manifest-path "$probe" \
        --no-default-features --features "$probe_feature" --no-run
else
    skip native-probe-build FEATURE_GRAPH
    skip native-probe-test-build FEATURE_GRAPH
fi
if [[ "$profile" == openctp ]]; then
    manifest="$root/validation-probes/tts-node/Cargo.toml"
    if run tts-node-tree cargo tree "${flags[@]}" --manifest-path "$manifest" --prefix none --format '{p}|{f}' -i ctp2rs &&
        run tts-node-feature-check check_tree "$out/tts-node-tree.log"; then
        run tts-node-build cargo build "${flags[@]}" --manifest-path "$manifest" -vv
    else skip tts-node-build FEATURE_GRAPH; fi
fi
# Record fixed bundled source and candidate-package header comparison.
# The cargo checkout is located by locked revision, not by the directory name.
if [[ "$profile" == official ]]; then
    record_headers() {
        local p checkout selected="" count=0 h
        shopt -s nullglob
        for p in "${CARGO_HOME:-$HOME/.cargo}"/git/checkouts/ctp2rs-*/*/ctp-dyn/Cargo.toml; do
            checkout="$(dirname "$(dirname "$p")")"
            if [[ "$(git -C "$checkout" rev-parse HEAD 2>/dev/null)" == 2bad971d48d30ee5923f75e82f39dd58b8fe0af9 ]]; then
                selected="$(dirname "$p")/api/ctp/v6.7.13/v6.7.13_20260225_api_traderapi_se_linux64"
                ((count+=1))
                git -C "$checkout" status --porcelain
                git -C "$checkout" diff --quiet && git -C "$checkout" diff --cached --quiet || return 1
            fi
        done
        [[ "$count" == 1 ]] || { echo "Locked checkout count=$count; cannot resolve unique header source"; return 1; }
        printf 'Bundled header source: %s\n' "$selected"
        for h in ThostFtdcMdApi.h ThostFtdcTraderApi.h ThostFtdcUserApiStruct.h ThostFtdcUserApiDataType.h; do
            sha256sum "$selected/$h" || return 1
            if [[ -f "$envdir/build-include/$h" ]]; then
                sha256sum "$envdir/build-include/$h" || return 1
                if cmp -s "$selected/$h" "$envdir/build-include/$h"; then
                    printf '%s BYTE_MATCH\n' "$h"
                else
                    printf '%s DIFFERENT_REQUIRES_ABI_REVIEW\n' "$h"
                fi
            else
                printf '%s CANDIDATE_COPY_MISSING\n' "$h"
            fi
        done
        # A byte difference does not prove an ABI difference; no acceptance here.
        return 0
    }
    run bundled-headers record_headers
fi
# Record actual build-script include selections from fresh target output.
# Do not infer the selected header path from the requested environment alone.
run binding-input-log grep -H 'include: ' "$CARGO_TARGET_DIR"/debug/build/ctp2rs-*/output
if ! git diff --quiet || ! git diff --cached --quiet || [[ "$(git rev-parse HEAD)" != "$(head -n 1 "$out/environment.txt")" ]]; then
    printf 'source-integrity\tCHANGED_DURING_RUN\t-\n' >> "$out/status.tsv"
    failed=1
fi
printf 'native-connect\tDEFERRED_NO_CONNECTION\t-\nproduction-abi\tDEFERRED_BROKER_PACKAGE\t-\n' >> "$out/status.tsv"
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 -r sha256sum) > "$out/SHA256SUMS" || failed=1
printf '\nEvidence directory: %s\nBuild artifacts: %s\n' "$out" "$CARGO_TARGET_DIR"
printf 'No test executables, API construction, login, or order commands were run (except standalone version tool).\n'
exit "$failed"
