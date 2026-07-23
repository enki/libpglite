#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="${1:-}"

usage() {
  cat >&2 <<'USAGE'
usage: scripts/preflight-native-session-release.sh <version>

Verifies the landed durable-session owner and frozen ABI-v3 source contract:

  - all retained script regressions and workspace tests
  - process-session containment and bounded output custody
  - deletion of the former dynamic shared-library product/resolver
  - C11/C++17 header layout checks with GCC and Clang
  - declaration parity with the six-symbol ABI-v3 inventory
  - the packaged ABI-v3 header and symbol inventory
  - Cargo source-package verification

The ABI-v3 contract is frozen. Shared-library exports and the worker binary
remain unimplemented. Runtime linking and native artifact packaging remain
unimplemented. Release admission remains unadmitted until the owner move and
executable gates are complete.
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

echo "==> preflight ${release_version}: retained script tests"
python3 scripts/test-build-native-dependency-prefix.py
python3 scripts/test-check-native-other-extension-build.py
python3 scripts/test-describe-native-dependency-prefix.py
python3 scripts/test-fetch-native-dependency-sources.py
python3 scripts/test-inventory-native-pglite-extensions.py
python3 scripts/test-materialize-native-pglite-other-extensions.py
python3 scripts/test-native-patch-decisions.py
python3 scripts/test-preflight-native-session-release.py
python3 scripts/test-prepare-native-pglite-link.py
python3 scripts/audit-adr-closure.py

echo "==> preflight ${release_version}: workspace tests"
cargo test --all-features --workspace

echo "==> preflight ${release_version}: stale shared-library surface"
stale_surface='Native''Plugin(Asset|Resolver|Source)|BundledNative''PluginResolver|ResolvedNative''Plugin|LIBPGLITE_''PLUGIN_PATH|liblibpglite_''plugin_native|package-native-''plugin-release|doctor-native-''plugin-package|link-linux-native-''plugin|dynamic-''loading|dynamic_''plugin'
if rg -n "$stale_surface" \
  Cargo.toml src tests README.md scripts docs/README.md \
  --glob '!preflight-native-session-release.sh' \
  --glob '!test-preflight-native-session-release.py'; then
  echo "obsolete dynamic shared-library product or resolver remains" >&2
  exit 1
fi

echo "==> preflight ${release_version}: ABI-v3 inventory"
test "$(wc -l < abi/plugin-v3.symbols | tr -d ' ')" = "6"
test "$(sort -u abi/plugin-v3.symbols | wc -l | tr -d ' ')" = "6"
if rg -n 'libpglite_plugin_(buffer|runtime_)|LIBPGLITE_PLUGIN_ABI_VERSION: u32 = 2' \
  Cargo.toml src native tests abi README.md; then
  echo "obsolete ABI-v2 symbol or version remains in the release source" >&2
  exit 1
fi

echo "==> preflight ${release_version}: frozen ABI-v3 header"
for c_compiler in gcc clang; do
  if ! command -v "$c_compiler" >/dev/null; then
    echo "required C11 header compiler is unavailable: $c_compiler" >&2
    exit 1
  fi
  "$c_compiler" \
    -std=c11 -Wall -Wextra -Werror -pedantic -fsyntax-only \
    -include "$repo_root/abi/libpglite-plugin-v3.h" \
    -x c /dev/null
done
for cxx_compiler in g++ clang++; do
  if ! command -v "$cxx_compiler" >/dev/null; then
    echo "required C++17 header compiler is unavailable: $cxx_compiler" >&2
    exit 1
  fi
  "$cxx_compiler" \
    -std=c++17 -Wall -Wextra -Werror -pedantic -fsyntax-only \
    -include "$repo_root/abi/libpglite-plugin-v3.h" \
    -x c++ /dev/null
done

inventory_symbols="$(LC_ALL=C sort abi/plugin-v3.symbols)"
declared_symbols="$({
  rg -o '^libpglite_plugin_[[:lower:]_]+' abi/libpglite-plugin-v3.h || true
} | LC_ALL=C sort -u)"
if [[ "$declared_symbols" != "$inventory_symbols" ]]; then
  echo "ABI-v3 header declarations differ from abi/plugin-v3.symbols" >&2
  diff -u \
    <(printf '%s\n' "$inventory_symbols") \
    <(printf '%s\n' "$declared_symbols") >&2 || true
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
if ! tar -tf "$package" | grep -Fx "libpglite-${crate_version}/abi/libpglite-plugin-v3.h" >/dev/null; then
  echo "verified Cargo package omits abi/libpglite-plugin-v3.h" >&2
  exit 1
fi

echo "==> preflight ${release_version}: complete"
