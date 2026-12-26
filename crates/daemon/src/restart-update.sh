# Runs in a transient user unit, outside both services.
set -eu
stage=$1
bin=$2
data=$3
version=$4
daemon=simplecoding-daemon.service
server=simplecoding-server.service
ctl() { systemctl --user "$@"; }
rollback() {
    trap - EXIT
    for name in simplecoding-daemon simplecoding-server simplecoding-mcp; do
        if [ -f "$stage/$name.saved" ]; then
            mv -f "$bin/$name.old" "$bin/$name"
        fi
    done
    printf %s "$version" > "$data/update-rollback"
    ctl restart "$server" "$daemon"
    rm -rf -- "$stage"
    exit 1
}
# Keep a new daemon from accepting turns during the rollback window. A process
# death releases the lock, so a power cut cannot strand a permanent marker.
trap rollback EXIT
exec 9>"$data/update-health.lock"
flock -x 9
for name in simplecoding-daemon simplecoding-server simplecoding-mcp; do
    if [ "$name" = simplecoding-mcp ] && { [ ! -f "$stage/$name" ] || [ ! -f "$bin/$name" ]; }; then continue; fi
    [ -f "$stage/$name" ]
    [ -f "$bin/$name" ]
    ln "$bin/$name" "$stage/$name.backup"
    mv -f "$stage/$name.backup" "$bin/$name.old"
    touch "$stage/$name.saved"
    mv -f "$stage/$name" "$bin/$name"
done
# Give connected clients time to paint the restart status before disconnecting.
sleep 1
ctl restart "$server" "$daemon"
identity() {
    for unit in "$server" "$daemon"; do
        ctl is-active --quiet "$unit" || return 1
        ctl show --property=InvocationID --value "$unit" || return 1
    done
}
initial=$(identity)
i=0
while [ "$i" -lt 15 ]; do
    sleep 1
    current=$(identity)
    [ "$initial" = "$current" ]
    i=$((i+1))
done
trap - EXIT
rm -f -- "$data/update-rollback"
rm -rf -- "$stage"
