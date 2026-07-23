#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
output="${1:-}"
link_manifest="${LIBPGLITE_NATIVE_LINK_MANIFEST:-}"

if [[ -z "$output" || -z "$link_manifest" ]]; then
  echo "usage: LIBPGLITE_NATIVE_LINK_MANIFEST=/absolute/link-manifest $0 OUTPUT-DIRECTORY" >&2
  exit 2
fi
if [[ "$(uname -s)" != Linux ]]; then
  echo "native runtime bundle admission is Linux-only" >&2
  exit 1
fi
case "$output" in
  /*) ;;
  *) output="$repo_root/$output" ;;
esac

cd "$repo_root"
LIBPGLITE_NATIVE_LINK_PGLITE=1 \
LIBPGLITE_NATIVE_LINK_MANIFEST="$link_manifest" \
cargo build --release -p libpglite --lib --bins -p libpglite-native --bin libpglite-native-worker

target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
case "$target_dir" in /*) ;; *) target_dir="$repo_root/$target_dir" ;; esac
release="$target_dir/release"
stage="$(mktemp -d "${output}.stage.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT

install -m 0755 "$release/liblibpglite.so" "$stage/liblibpglite.so"
install -m 0755 "$release/libpglite-native-broker" "$stage/libpglite-native-broker"
install -m 0755 "$release/libpglite-native-generation-supervisor" "$stage/libpglite-native-generation-supervisor"
install -m 0755 "$release/libpglite-native-worker" "$stage/libpglite-native-worker"
install -m 0644 abi/libpglite-plugin-v3.h "$stage/libpglite-plugin-v3.h"
install -m 0644 abi/plugin-v3.symbols "$stage/plugin-v3.symbols"
postgres_prefix="$(sed -n 's/^postgres_install_prefix=//p' "$link_manifest" | tail -n 1)"
if [[ -z "$postgres_prefix" || ! -x "$postgres_prefix/bin/initdb" || ! -d "$postgres_prefix/lib" || ! -d "$postgres_prefix/share" ]]; then
  echo "native link manifest does not name a complete PostgreSQL install prefix" >&2
  exit 1
fi
cp -a "$postgres_prefix" "$stage/postgres"

actual_symbols="$(nm -D --defined-only "$stage/liblibpglite.so" | awk '{print $3}' | sed '/^$/d' | sort)"
expected_symbols="$(sort abi/plugin-v3.symbols)"
if [[ "$actual_symbols" != "$expected_symbols" ]]; then
  echo "shared library does not export the exact six-symbol inventory" >&2
  exit 1
fi
for owner in liblibpglite.so libpglite-native-broker libpglite-native-generation-supervisor; do
  if nm -A "$stage/$owner" | rg 'Postgres(Main|Single)|pgl_startPGlite|libpglite_native_postgres_' >/dev/null; then
    echo "backend linkage escaped worker-only boundary: $owner" >&2
    exit 1
  fi
done
if ! nm -A "$stage/libpglite-native-worker" | rg 'Postgres(Main|Single)|pgl_startPGlite|libpglite_native_postgres_' >/dev/null; then
  echo "worker is missing required backend linkage" >&2
  exit 1
fi

(
  cd "$stage"
  sha256sum liblibpglite.so libpglite-native-broker \
    libpglite-native-generation-supervisor libpglite-native-worker \
    libpglite-plugin-v3.h plugin-v3.symbols > SHA256SUMS
  find postgres -type f -print0 | sort -z | xargs -0 sha256sum >> SHA256SUMS
)
printf '%s\n' \
  'format=libpglite-native-runtime-bundle-v3' \
  'abi=3' \
  'symbols=6' \
  'owner=external-broker+per-generation-supervisor' \
  > "$stage/libpglite-native-runtime-v3.bundle"

mkdir -p "$(dirname "$output")"
if [[ -e "$output" ]]; then
  echo "refusing to overwrite existing bundle: $output" >&2
  exit 1
fi
mv "$stage" "$output"
trap - EXIT
echo "$output"
