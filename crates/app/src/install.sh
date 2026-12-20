set -eu
umask 077
bin="$HOME/.local/bin/simplecoding-daemon"
envfile="$HOME/.config/simplecoding/daemon.env"
unit="$HOME/.config/systemd/user/simplecoding-daemon.service"
url=https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-@ARCH@.tar.gz
# Redan installerad: uppdatera till senaste versionen om den skiljer sig, starta om den
# om den står still och lämna ut befintlig token.
if [ -x "$bin" ] && [ -f "$envfile" ]; then
    token=$(sed -n 's/^SIMPLECODING_TOKEN=//p' "$envfile")
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    if curl -fsSL --max-time 120 "$url" -o "$tmp/vm.tar.gz" && tar -xzf "$tmp/vm.tar.gz" -C "$tmp" simplecoding-daemon \
        && ! cmp -s "$tmp/simplecoding-daemon" "$bin"; then
        install -m 700 "$tmp/simplecoding-daemon" "$bin.new"
        mv -f "$bin.new" "$bin"
        echo "updated" >&2
        if [ -f "$unit" ]; then
            systemctl --user restart simplecoding-daemon.service >&2
            sleep 1
        else
            pkill -u "$(id -u)" -f "^$bin\$" >/dev/null 2>&1 || true
            sleep 1
        fi
    fi
    if [ -f "$unit" ]; then
        loginctl enable-linger "$USER" >/dev/null 2>&1 || true
        systemctl --user enable --now simplecoding-daemon.service >&2
        systemctl --user is-active --quiet simplecoding-daemon.service
    elif ! pgrep -u "$(id -u)" -f "$bin" >/dev/null 2>&1; then
        set -a
        . "$envfile"
        nohup "$bin" </dev/null >"$HOME/.config/simplecoding/daemon.log" 2>&1 &
        sleep 1
        kill -0 "$!"
    fi
    echo "$token"
    exit 0
fi
for file in "$bin" "$unit" "$envfile"; do
    if [ -e "$file" ]; then echo "Partial installation found, remove it first: $file" >&2; exit 1; fi
done
mkdir -p "$HOME/.local/bin" "$HOME/.config/simplecoding"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --max-time 120 "$url" -o "$tmp/vm.tar.gz"
tar -xzf "$tmp/vm.tar.gz" -C "$tmp" simplecoding-daemon
token=$(openssl rand -hex 32)
install -m 700 "$tmp/simplecoding-daemon" "$bin"
printf 'SIMPLECODING_TOKEN=%s\nSIMPLECODING_LISTEN=127.0.0.1:@PORT@\n' "$token" > "$envfile"
if systemctl --user show-environment >/dev/null 2>&1; then
    mkdir -p "$HOME/.config/systemd/user"
    cat > "$unit" <<'UNIT'
[Service]
EnvironmentFile=%h/.config/simplecoding/daemon.env
ExecStart=%h/.local/bin/simplecoding-daemon
Restart=on-failure
[Install]
WantedBy=default.target
UNIT
    loginctl enable-linger "$USER" >/dev/null 2>&1 || true
    systemctl --user daemon-reload
    systemctl --user enable --now simplecoding-daemon.service >&2
    sleep 1
    systemctl --user is-active --quiet simplecoding-daemon.service
else
    set -a
    . "$envfile"
    nohup "$bin" </dev/null >"$HOME/.config/simplecoding/daemon.log" 2>&1 &
    pid=$!
    sleep 1
    kill -0 "$pid"
fi
echo "$token"
