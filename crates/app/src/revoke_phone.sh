set -eu
umask 077
blob='@KEY@'
keys="$HOME/.ssh/authorized_keys"
[ ! -L "$keys" ] || { echo "authorized_keys is a symbolic link. Remove the phone by hand." >&2; exit 1; }
[ -f "$keys" ] || { echo "Missing authorized_keys." >&2; exit 1; }

old=$(mktemp "$HOME/.ssh/.authorized_keys.XXXXXX")
new=$(mktemp "$HOME/.ssh/.authorized_keys.XXXXXX")
trap 'rm -f "$old" "$new"' EXIT
cat "$keys" > "$old"
# Every line with this key counts, so that a second line cannot keep it valid.
line=$(LC_ALL=C awk -v key="$blob" '
    /^[ \t]*#/ { next }
    {
        for (i = 1; i <= NF; i++) if ($i == key) {
            n++
            if (i > 1 && $(i - 1) == "ssh-ed25519" && i == NF - 1 && $NF ~ /^simplecoding-phone-/) hit = NR
            break
        }
    }
    END { if (n == 1 && hit) print hit }
' "$old")
[ -n "$line" ] || { echo "The phone's key does not match exactly one phone line. Nothing was changed." >&2; exit 1; }
LC_ALL=C sed "${line}d" "$old" > "$new"
chmod 600 "$new"
cmp -s "$old" "$keys" || { echo "authorized_keys changed at the same time. Try again." >&2; exit 1; }
mv -f "$new" "$keys"

# sshd reads the keys only at login, so open connections must be closed too. The phone never
# has a terminal. This script's own connection and terminals are left alone.
sleep 1
me=$(id -un)
uid=$(id -u)
sessions() {
    ps -ww -u "$uid" -o pid= -o args= | awk -v me="$me" '
        { pid = $1; sub(/^[ \t]*[0-9]+[ \t]+/, ""); sub(/[ \t]+$/, "") }
        $0 == "sshd: " me || $0 == "sshd: " me "@notty" ||
        $0 == "sshd-session: " me || $0 == "sshd-session: " me "@notty" { print pid }
    '
}
own=" "
pid=$$
while [ "${pid:-0}" -gt 1 ]; do
    own="$own$pid "
    pid=$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ') || pid=
done
found=$(sessions) || found=
seen=0
mine=
others=
for pid in $found; do
    # Our own connection shows that this sshd names its processes the way we expect.
    case "$own" in *" $pid "*) seen=1; mine=$pid;; *) others="$others $pid";; esac
done
for signal in TERM KILL; do
    # A pid can be reused while we wait, so only signal those that still are connections.
    now=" $(sessions | tr '\n' ' ')"
    if [ "$seen" = 1 ]; then
        # Without our own connection the list cannot be trusted.
        case "$now" in *" $mine "*) ;; *) seen=0; break;; esac
    fi
    left=
    for pid in $others; do
        case "$now" in
            *" $pid "*) if kill -s "$signal" "$pid" 2>/dev/null; then left="$left $pid"; fi;;
        esac
    done
    others=$left
    [ -n "$others" ] || break
    sleep 1
done
for pid in $others; do
    if kill -0 "$pid" 2>/dev/null; then seen=0; fi
done
printf '\nSC_CLOSED=%s\n' "$seen"
