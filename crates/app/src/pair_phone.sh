set -eu
umask 077
config="$HOME/.config/simplecoding"
token=
if [ -r "$config/daemon.env" ]; then
    token=$(sed -n 's/^SIMPLECODING_TOKEN=//p' "$config/daemon.env" | tail -n 1)
fi
if [ -z "$token" ] && [ -r "$config/config.toml" ]; then
    # Only the top-level token, never a [[targets]] entry.
    token=$(sed -n '/^[[:space:]]*\[/q; s/^[[:space:]]*token[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$config/config.toml")
fi
[ -n "$token" ] || { echo "No daemon token. Use Install or update on VM first." >&2; exit 1; }
host_key=$(awk 'NR == 1 && $1 == "ssh-ed25519" && NF >= 2 {print $1, $2}' /etc/ssh/ssh_host_ed25519_key.pub)
[ -n "$host_key" ] || { echo "Missing Ed25519 host key." >&2; exit 1; }
user=$(id -un)

mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"
keys="$HOME/.ssh/authorized_keys"
touch "$keys"
chmod 600 "$keys"
# restrict alone still permits commands. Force sessions to fail while allowing direct-tcpip.
# port-forwarding also allows remote listeners (ssh -R). Limit them to a port only root can bind.
printf '\n%s\n' 'restrict,port-forwarding,command="/bin/false",permitopen="127.0.0.1:@PORT@",permitopen="127.0.0.1:@SYNC_PORT@",permitlisten="127.0.0.1:1" @PUBLIC_KEY@' >> "$keys"
printf '\nSC_TOKEN=%s\nSC_HOST_KEY=%s\nSC_USER=%s\n' "$token" "$host_key" "$user"
