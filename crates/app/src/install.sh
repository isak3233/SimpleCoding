set -eu
umask 077
bindir="$HOME/.local/bin"
config="$HOME/.config/simplecoding"
units="$HOME/.config/systemd/user"
data="$HOME/.local/share/simplecoding-server"
url=https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-@ARCH@.tar.gz

# Kontrollera båda tjänsterna innan vi ändrar något. En komplett installation
# kan ha skapats för hand, med eller utan systemd.
for name in daemon server; do
    bin="$bindir/simplecoding-$name"
    envfile="$config/$name.env"
    unit="$units/simplecoding-$name.service"
    if [ -x "$bin" ] && [ -f "$envfile" ]; then continue; fi
    for file in "$bin" "$unit" "$envfile"; do
        if [ -e "$file" ] || [ -L "$file" ]; then
            echo "Partial installation found, remove it first: $file" >&2
            exit 1
        fi
    done
done
if [ -f "$config/daemon.env" ]; then
    token=$(sed -n 's/^SIMPLECODING_TOKEN=//p' "$config/daemon.env")
else
    token=$(openssl rand -hex 32)
fi
case "$token" in *[!0-9a-fA-F]*) echo "Invalid daemon token" >&2; exit 1;; esac
[ "${#token}" -eq 64 ] || { echo "Invalid daemon token length" >&2; exit 1; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --max-time 120 "$url" -o "$tmp/vm.tar.gz"
tar -xzf "$tmp/vm.tar.gz" -C "$tmp" simplecoding-daemon simplecoding-server
mkdir -p "$bindir" "$config" "$data"
chmod 700 "$config" "$data"
printf 'SIMPLECODING_TOKEN=%s\nSIMPLECODING_LISTEN=127.0.0.1:@PORT@\n' "$token" > "$tmp/daemon.env"
printf 'SIMPLECODING_TOKEN=%s\nSIMPLECODING_LISTEN=127.0.0.1:@SYNC_PORT@\nSIMPLECODING_DB=%s/sync.db\n' "$token" "$data" > "$tmp/server.env"

for name in daemon server; do
    service="simplecoding-$name"
    bin="$bindir/$service"
    envfile="$config/$name.env"
    unit="$units/$service.service"
    restart=false
    if ! cmp -s "$tmp/$service" "$bin"; then
        install -m 700 "$tmp/$service" "$bin.new"
        mv -f "$bin.new" "$bin"
        restart=true
    fi
    # Behåll en befintlig daemon.env och dess token.
    if [ ! -f "$envfile" ] || { [ "$name" = server ] && ! cmp -s "$tmp/server.env" "$envfile"; }; then
        install -m 600 "$tmp/$name.env" "$envfile.new"
        mv -f "$envfile.new" "$envfile"
        restart=true
    fi
    chmod 600 "$envfile"
    if [ -f "$unit" ] || systemctl --user show-environment >/dev/null 2>&1; then
        if [ ! -f "$unit" ]; then
            mkdir -p "$units"
            cat > "$unit" <<UNIT
[Service]
EnvironmentFile=%h/.config/simplecoding/$name.env
ExecStart=%h/.local/bin/$service
Restart=on-failure
UMask=0077
[Install]
WantedBy=default.target
UNIT
            systemctl --user daemon-reload
        fi
        loginctl enable-linger "$USER" >/dev/null 2>&1 || true
        if "$restart" && systemctl --user is-active --quiet "$service.service"; then
            systemctl --user restart "$service.service" >&2
        fi
        systemctl --user enable --now "$service.service" >&2
        sleep 1
        systemctl --user is-active --quiet "$service.service"
    else
        if "$restart"; then
            pkill -u "$(id -u)" -fx "$bin" >/dev/null 2>&1 || true
            sleep 1
        fi
        if ! pgrep -u "$(id -u)" -fx "$bin" >/dev/null 2>&1; then
            (
                set -a
                if [ "$name" = daemon ]; then
                    . "$envfile"
                else
                    SIMPLECODING_TOKEN="$token"
                    SIMPLECODING_LISTEN=127.0.0.1:@SYNC_PORT@
                    SIMPLECODING_DB="$data/sync.db"
                fi
                exec nohup "$bin"
            ) </dev/null >"$config/$name.log" 2>&1 &
            pid=$!
            sleep 1
            kill -0 "$pid"
        fi
    fi
done
echo "$token"
