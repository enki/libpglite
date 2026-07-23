#!/usr/bin/env bash
set -euo pipefail

bundle="${1:-}"
if [[ -z "$bundle" ]]; then
  echo "usage: $0 BUNDLE-DIRECTORY" >&2
  exit 2
fi
bundle="$(cd "$bundle" && pwd -P)"
cd "$bundle"
grep -Fx 'format=libpglite-native-runtime-bundle-v3' libpglite-native-runtime-v3.bundle >/dev/null
grep -Fx 'abi=3' libpglite-native-runtime-v3.bundle >/dev/null
sha256sum -c SHA256SUMS
test -f libpglite-plugin-v3.h
test "$(wc -l < plugin-v3.symbols | tr -d ' ')" = 6
actual_symbols="$(nm -D --defined-only liblibpglite.so | awk '{print $3}' | sed '/^$/d' | sort)"
expected_symbols="$(sort plugin-v3.symbols)"
test "$actual_symbols" = "$expected_symbols"

for executable in libpglite-native-broker libpglite-native-generation-supervisor libpglite-native-worker; do
  test -x "$executable"
done
test -x postgres/bin/initdb
test -d postgres/lib
test -d postgres/share
for owner in liblibpglite.so libpglite-native-broker libpglite-native-generation-supervisor; do
  ! nm -A "$owner" | rg 'Postgres(Main|Single)|pgl_startPGlite|libpglite_native_postgres_' >/dev/null
done
nm -A libpglite-native-worker | rg 'Postgres(Main|Single)|pgl_startPGlite|libpglite_native_postgres_' >/dev/null
echo "libpglite native runtime bundle: structural PASS"
