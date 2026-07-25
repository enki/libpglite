#!/usr/bin/env bash
set -euo pipefail

broker=$1
worker=$2
data_dir=$3

test -x "$broker"
test -x "$worker"
test "$(stat -fc %T /sys/fs/cgroup)" = cgroup2fs
if ! test -e /sys/fs/cgroup/cgroup.kill; then
  echo "SUPERVISOR_PREFLIGHT_REFUSED: /sys/fs/cgroup/cgroup.kill is absent" >&2
  exit 77
fi
systemctl show --property=Version --value >/dev/null

fixture_root=$(mktemp -d /tmp/libpglite-native-supervisor.XXXXXX)
cleanup() {
  systemctl stop libpglite-native-broker-fixture.service >/dev/null 2>&1 || true
  rm -rf "$fixture_root" "$data_dir"
}
trap cleanup EXIT

install -d -m 0700 "$data_dir" "$fixture_root/run"

systemd-run \
  --unit=libpglite-native-broker-fixture.service \
  --property=Type=notify \
  --property=RuntimeDirectory=libpglite-native-broker-fixture \
  --property=Delegate=no \
  --property=KillMode=control-group \
  --setenv=LIBPGLITE_NATIVE_WORKER="$worker" \
  "$broker" fixture-serve "$fixture_root/run/broker.sock" "$data_dir"

systemctl is-active --quiet libpglite-native-broker-fixture.service
"$broker" fixture-probe "$fixture_root/run/broker.sock" "$data_dir"
systemctl stop libpglite-native-broker-fixture.service

test -f "$data_dir/.libpglite-native/ledger"
grep -q '^terminal_absence=pidfd_exit+cgroup_populated_zero$' \
  "$data_dir/.libpglite-native/ledger"
