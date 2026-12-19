set -eu
umask 077
bin="$HOME/.local/bin/simplecoding-daemon"
envfile="$HOME/.config/simplecoding/daemon.env"
unit="$HOME/.config/systemd/user/simplecoding-daemon.service"
for file in "$bin" "$unit" "$envfile"; do
    if [ -e "$file" ]; then echo "Already installed: $file" >&2; exit 1; fi
done
mkdir -p "$HOME/.local/bin" "$HOME/.config/simplecoding"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --max-time 120 https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-@ARCH@.tar.gz -o "$tmp/vm.tar.gz"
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
