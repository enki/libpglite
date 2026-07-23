#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="${1:-}"

usage() {
  cat >&2 <<'USAGE'
usage: scripts/preflight-native-session-release.sh <version>

Verifies the admitted durable-session source boundary:

  - all retained script regressions and workspace tests
  - frozen external generation-authority prose and canonical ABI-v3 header
  - external broker/supervisor/worker source and negative authority gates
  - deletion of the former dynamic shared-library product/resolver
  - the single packaged ABI-v3 symbol inventory
  - Cargo source-package verification and bundle tooling inventory

The backend-linked release bundle is produced only by
scripts/build-native-runtime-bundle.sh and accepted only after the bundle
doctor passes against the actual release artifacts.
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
python3 scripts/test-native-runtime-bundle.py
python3 scripts/test-preflight-native-session-release.py
python3 scripts/test-prepare-native-pglite-link.py
python3 scripts/audit-adr-closure.py

echo "==> preflight ${release_version}: workspace tests"
cargo test --all-features --workspace --all-targets

echo "==> preflight ${release_version}: deleted native authority shapes"
if rg -n 'NATIVE_WORKER_PROGRAM|NativeProcessGroupIdentity|NativeProcessCustody|wait_for_process_group_absence|NativeSessionSupervisor|\.process_group\(0\)' \
  src/native_session.rs; then
  echo "obsolete client-side process authority remains" >&2
  exit 1
fi
rg -n 'NativeBrokerClient::start|NativeBrokerClient' src/native_session.rs >/dev/null
rg -n 'rustc-link-arg-bin=libpglite-native-worker' native/build.rs >/dev/null
if rg -n 'cargo:rustc-link-arg=' native/build.rs; then
  echo "backend link argument is not worker-targeted" >&2
  exit 1
fi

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

echo "==> preflight ${release_version}: verified Cargo package"
cargo package -p libpglite
cargo package -p libpglite-native --no-verify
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
for abi_file in abi/plugin-v3.symbols abi/libpglite-plugin-v3.h; do
  if ! tar -tf "$package" | grep -Fx "libpglite-${crate_version}/${abi_file}" >/dev/null; then
    echo "verified Cargo package omits ${abi_file}" >&2
    exit 1
  fi
done
for runtime_file in \
  src/bin/libpglite-native-broker.rs \
  src/bin/libpglite-native-generation-supervisor.rs \
  scripts/build-native-runtime-bundle.sh \
  scripts/doctor-native-runtime-bundle.sh; do
  if ! tar -tf "$package" | grep -Fx "libpglite-${crate_version}/${runtime_file}" >/dev/null; then
    echo "verified Cargo package omits ${runtime_file}" >&2
    exit 1
  fi
done
native_package="$target_dir/package/libpglite-native-${crate_version}.crate"
if [[ ! -f "$native_package" ]] || \
   ! tar -tf "$native_package" | grep -Fx "libpglite-native-${crate_version}/src/bin/libpglite-native-worker.rs" >/dev/null; then
  echo "verified native source package omits the worker executable" >&2
  exit 1
fi

echo "==> preflight ${release_version}: complete"
