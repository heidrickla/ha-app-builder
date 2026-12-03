#!/bin/sh
# Runs cargo nextest with what the add-on has when it runs: Docker's default capabilities and an
# init that reaps orphans. Root in a plain shell holds every capability, so a test passed there can
# need privilege that neither the add-on nor the CI job container has.
# Usage: sh addon/test-support/nextest.sh [arguments for nextest's run]
set -eu

# Docker's default capability set, as the add-on and the forge's job container have it.
caps=-all,+chown,+dac_override,+fowner,+fsetid,+kill,+setgid,+setuid,+setpcap,+net_bind_service,+net_raw,+sys_chroot,+mknod,+audit_write,+setfcap
want=00000000a80425fb

for tool in tini setpriv; do
    command -v "$tool" >/dev/null || { echo "nextest.sh: $tool is not installed" >&2; exit 1; }
done

# Every failure is reported, so one run shows every test that needs what the add-on lacks.
run='
bnd=$(sed -n "s/^CapBnd:[[:space:]]*//p" /proc/self/status)
eff=$(sed -n "s/^CapEff:[[:space:]]*//p" /proc/self/status)
echo "nextest.sh: uid $(id -u), CapBnd $bnd, CapEff $eff"
if [ "$(id -u)" = 0 ] && { [ "$bnd" != "$WANT" ] || [ "$eff" != "$WANT" ]; }; then
    echo "nextest.sh: root must have exactly $WANT, as the add-on does" >&2
    exit 1
fi
exec cargo nextest run --no-fail-fast "$@"
'

if [ "$(id -u)" = 0 ]; then
    exec env WANT="$want" setpriv --bounding-set "$caps" --inh-caps -all -- tini -s -- sh -c "$run" sh "$@"
fi
echo "nextest.sh: not root, so the tests that need root skip" >&2
exec env WANT="$want" tini -s -- sh -c "$run" sh "$@"
