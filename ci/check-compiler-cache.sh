#!/bin/sh
set -eu
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
probe=$(mktemp -d)
export SCCACHE_DIR="$probe/cache" SCCACHE_SERVER_UDS="$probe/sccache.sock"
export CARGO_TARGET_DIR="$probe/target" RUSTC_WRAPPER=sccache CARGO_INCREMENTAL=0
# Keep the compiler selected by this repository when entering the temporary copy.
export RUSTUP_TOOLCHAIN=1.100.1
trap 'sccache --stop-server >/dev/null 2>&1 || true; rm -rf "$probe"' EXIT HUP INT TERM
mkdir -p "$probe/source"
cp "$root/Cargo.toml" "$root/Cargo.lock" "$probe/source/"
cp -R "$root/crates" "$probe/source/"
cd "$probe/source"
cargo build --locked --workspace
sccache --show-stats --stats-format json > "$probe/cold.json"
cargo clean --target-dir "$CARGO_TARGET_DIR"
cargo build --locked --workspace
sccache --show-stats --stats-format json > "$probe/warm.json"
printf '\npub fn terminal_host_cache_probe() -> u64 { 43 }\n' >> crates/lapis-terminal-service/src/lib.rs
cargo build --locked --workspace
sccache --show-stats --stats-format json > "$probe/changed.json"
python3 - "$probe" <<'PY'
import json,pathlib,sys
root=pathlib.Path(sys.argv[1])
def stats(name):return json.loads((root/(name+'.json')).read_text())['stats']
def count(s,key):return s[key]['counts'].get('Rust',0)
cold,warm,changed=map(stats,('cold','warm','changed'))
assert count(cold,'cache_misses')>0, 'cold build must compile'
assert count(warm,'cache_hits')>count(cold,'cache_hits'), 'clean rebuild must hit'
assert count(changed,'cache_misses')>count(warm,'cache_misses'), 'source edit must miss'
print(json.dumps({'compilerProbeFailures':{k:s['compile_fails'] for k,s in [('cold',cold),('warm',warm),('changed',changed)]}}))
# Stable-Rust feature probes from dependency build scripts can fail intentionally.
# Cargo success is enforced above; a product source edit must add no failures.
assert changed['compile_fails']==warm['compile_fails'], 'source change must not introduce compiler failures'
print(json.dumps({'coldMisses':count(cold,'cache_misses'),'warmHits':count(warm,'cache_hits'),'changedMisses':count(changed,'cache_misses')}))
PY
