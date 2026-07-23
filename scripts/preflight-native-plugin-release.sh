#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="${1:-}"

usage() {
  cat >&2 <<'USAGE'
usage: scripts/preflight-native-plugin-release.sh <version>

Verifies the current durable-session release boundary:

  - workspace tests
  - the single ABI-v3 inventory
  - a verified Cargo source package containing that inventory

Native worker linking and symbol verification are admitted only after the
ABI-v3 signatures and worker transport contract are frozen.
USAGE
}

if [[ "$version" == "-h" || "$version" == "--help" ]]; then
  usage
  exit 0
fi
if [[ -z "$version" ]]; then
  usage
  exit 2
fi

case "$version" in
  v*) release_version="$version" ;;
  *) release_version="v$version" ;;
esac

cd "$repo_root"

crate_version="$(python3 - <<'PY'
import pathlib
import tomllib

manifest = tomllib.loads(pathlib.Path("Cargo.toml").read_text())
print(manifest["package"]["version"])
PY
)"
if [[ "v${crate_version}" != "$release_version" ]]; then
  echo "Cargo.toml version is ${crate_version}, release tag is ${release_version}; refusing divergent preflight" >&2
  exit 1
fi

echo "==> preflight ${release_version}: workspace tests"
cargo test --all-features --workspace

echo "==> preflight ${release_version}: ABI-v3 inventory"
test "$(wc -l < abi/plugin-v3.symbols | tr -d ' ')" = "6"
test "$(sort -u abi/plugin-v3.symbols | wc -l | tr -d ' ')" = "6"
if rg -n 'libpglite_plugin_(buffer|runtime_)|LIBPGLITE_PLUGIN_ABI_VERSION: u32 = 2' \
  Cargo.toml src native tests abi README.md; then
  echo "obsolete ABI-v2 symbol or version remains in the release source" >&2
  exit 1
fi

echo "==> preflight ${release_version}: verified Cargo package"
cargo package -p libpglite
target_dir="${CARGO_TARGET_DIR:-"$repo_root/target"}"
case "$target_dir" in
  /*) ;;
  *) target_dir="$repo_root/$target_dir" ;;
esac
package="$target_dir/package/libpglite-${crate_version}.crate"
if [[ ! -f "$package" ]]; then
  echo "verified Cargo package was not produced: $package" >&2
  exit 1
fi
if ! tar -tf "$package" | grep -Fx "libpglite-${crate_version}/abi/plugin-v3.symbols" >/dev/null; then
  echo "verified Cargo package omits abi/plugin-v3.symbols" >&2
  exit 1
fi

echo "==> preflight ${release_version}: complete"
