#!/usr/bin/env bash
set -euo pipefail
umask 077
cd "$GITHUB_WORKSPACE"
mkdir -p "$OUT" "$E2E/project" "$E2E/home/e2e-projects/demo/.git"
ssh-keygen -q -t ed25519 -N "" -f "$E2E/host"
ssh-keygen -q -t ed25519 -N "" -f "$E2E/phone"
echo "restrict,port-forwarding,command=\"/bin/false\",permitopen=\"127.0.0.1:7979\",permitopen=\"127.0.0.1:7878\",permitlisten=\"127.0.0.1:1\" $(cat "$E2E/phone.pub")" > "$E2E/authorized_keys"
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
    "$E2E/phone" "$E2E/host.pub" CI "$E2E/pairing-qr.png" > "$E2E/pairing.txt"

SIMPLECODING_DB="$E2E/sync.db" target/release/simplecoding-server > "$OUT/server.log" 2>&1 &
mkdir "$E2E/www"
cp app.apk "$E2E/www/simplecoding-android-arm64.apk"
echo '{"tag_name":"v1.0.0","assets":[{"name":"simplecoding-android-arm64.apk","browser_download_url":"http://10.0.2.2:8787/simplecoding-android-arm64.apk"}]}' > "$E2E/www/latest"
python3 -m http.server 8787 --bind 127.0.0.1 --directory "$E2E/www" > "$OUT/http.log" 2>&1 &
HOME="$E2E/home" CLAUDE_LOG="$OUT/claude.log" \
    SIMPLECODING_NO_CLI_UPDATE=1 PATH="$PWD/.github/android-e2e:$PATH" SIMPLECODING_DATA_DIR="$E2E/data" \
    SIMPLECODING_LISTEN=127.0.0.1:7979 target/release/simplecoding-daemon > "$OUT/daemon.log" 2>&1 &
for _ in {1..50}; do
    grep -q listening "$OUT/daemon.log" && break
    sleep .2
done
PROJECT="$E2E/project" SESSION_FILE="$E2E/session" python3 .github/android-e2e/seed.py

mkdir "$E2E/desktop"
SC_HOST_DIR="$E2E/desktop" SC_HOST_PORT=7979 PATH="$PWD/.github/android-e2e:$PATH" \
    "$(cat "$E2E/host-bin")" --ignored --exact remote::integration::computer_host --nocapture > "$OUT/desktop.log" 2>&1 &

# The delegated seed turn creates the session in the daemon's task store.
sqlite3 "$E2E/data/daemon/simplecoding.db" <<SQL
.timeout 5000
PRAGMA foreign_keys=ON;
INSERT INTO tasks(id,session_id,provider,model,prompt,workdir,status,log,created_at,updated_at)
VALUES ('ab817e32-113f-4ee9-8c77-a58196063500','$(cat "$E2E/session")','codex','gpt-5',
        'Test the search panel','$E2E/project','running',
        'Text: Checking **search**.' || char(10) || 'Tool: Read src/search.rs',
        unixepoch()*1000,unixepoch()*1000);
SQL
