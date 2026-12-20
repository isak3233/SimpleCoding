#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$GITHUB_WORKSPACE"
mkdir -p "$OUT" "$E2E/project"
ssh-keygen -q -t ed25519 -N "" -f "$E2E/host"
ssh-keygen -q -t ed25519 -N "" -f "$E2E/phone"
echo "restrict,port-forwarding,permitopen=\"127.0.0.1:7979\" $(cat "$E2E/phone.pub")" > "$E2E/authorized_keys"
cat > "$E2E/sshd_config" <<CONFIG
ListenAddress 0.0.0.0
Port 2222
HostKey $E2E/host
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
StrictModes no
AuthorizedKeysFile $E2E/authorized_keys
UsePAM no
PidFile $E2E/sshd.pid
MaxSessions 0
AllowTcpForwarding local
AllowUsers $(id -un)
CONFIG
/usr/sbin/sshd -f "$E2E/sshd_config" -E "$OUT/sshd.log"

export SIMPLECODING_TOKEN="$(openssl rand -hex 32)"
echo "::add-mask::$SIMPLECODING_TOKEN"
target/debug/examples/make_pairing 10.0.2.2 2222 "$(id -un)" 7979 "$SIMPLECODING_TOKEN" \
    "$E2E/phone" "$E2E/host.pub" CI > "$E2E/pairing.txt"

PATH="$PWD/.github/android-e2e:$PATH" SIMPLECODING_DATA_DIR="$E2E/data" \
    SIMPLECODING_LISTEN=127.0.0.1:7979 target/release/simplecoding-daemon > "$OUT/daemon.log" 2>&1 &
for _ in {1..50}; do
    grep -q listening "$OUT/daemon.log" && break
    sleep .2
done
PROJECT="$E2E/project" SESSION_FILE="$E2E/session" python3 .github/android-e2e/seed.py
