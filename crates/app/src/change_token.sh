set -eu
umask 077
bindir="$HOME/.local/bin"
config="$HOME/.config/simplecoding"
units="$HOME/.config/systemd/user"

# A login without a terminal can lack this, and systemctl --user then fails.
runtime="/run/user/$(id -u)"
if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -d "$runtime" ]; then
    export XDG_RUNTIME_DIR="$runtime"
fi

# Check both services before changing anything.
for name in daemon server; do
    envfile="$config/$name.env"
    if [ -L "$envfile" ] || [ ! -f "$envfile" ] || [ ! -x "$bindir/simplecoding-$name" ]; then
        echo "Incomplete installation. Use Install or update on VM first: $envfile" >&2
        exit 1
    fi
done
token=$(openssl rand -hex 32)
[ "${#token}" -eq 64 ] || { echo "Cannot generate a token" >&2; exit 1; }

trap 'rm -f "$config/daemon.env.new" "$config/server.env.new"' EXIT
for name in daemon server; do
    envfile="$config/$name.env"
    rm -f "$envfile.new"
    # printf is built in, so the token never appears in a process list.
    {
        printf 'SIMPLECODING_TOKEN=%s\n' "$token"
        sed '/^SIMPLECODING_TOKEN=/d' "$envfile"
    } > "$envfile.new"
    chmod 600 "$envfile.new"
done
for name in daemon server; do
    mv -f "$config/$name.env.new" "$config/$name.env"
done
# From here the new token applies. Always report it, even if a restart fails.
printf '\nSC_TOKEN=%s\n' "$token"

restart() {
    service="simplecoding-$1"
    bin="$bindir/$service"
    if [ -f "$units/$service.service" ] || systemctl --user cat "$service.service" >/dev/null 2>&1; then
        systemctl --user restart "$service.service" >&2 || return 1
        sleep 1
        systemctl --user is-active --quiet "$service.service"
        return
    fi
    pkill -u "$(id -u)" -fx "$bin" >/dev/null 2>&1 || true
    sleep 1
    # The old process would keep accepting the old token.
    if pgrep -u "$(id -u)" -fx "$bin" >/dev/null 2>&1; then return 1; fi
    # The file may be older than umask above.
    : >> "$config/$1.log"
    chmod 600 "$config/$1.log"
    (
        while IFS= read -r line || [ -n "$line" ]; do
            case "$line" in SIMPLECODING_*=*) export "$line";; esac
        done < "$config/$1.env"
        exec nohup "$bin"
    ) </dev/null >"$config/$1.log" 2>&1 &
    pid=$!
    sleep 1
    kill -0 "$pid" 2>/dev/null
}
restarted=1
for name in daemon server; do
    restart "$name" || restarted=0
done
printf 'SC_RESTARTED=%s\n' "$restarted"
