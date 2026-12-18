# SimpleCoding

Egen desktop-app (Rust + Slint) för att köra Claude Code, Codex och Antigravity
från ett och samma chattfönster, lokalt eller på en VM. För eget bruk.

## Vad appen gör (v0.2.0)

- **Chatta** med Claude Code, Codex eller Antigravity som ledare i en projektmapp.
  Svaren strömmar, verktygsanrop visas hopfällda med diff för filändringar.
  Historiken sparas lokalt i SQLite: Linux `~/.local/share/simplecoding`,
  Mac `~/Library/Application Support/simplecoding`, Windows `%APPDATA%\simplecoding`.
- **Projekt:** lägg till med sökväg (knappen nere till vänster).
- **Kortkommandon:** Ctrl/Cmd+N ny chat, Ctrl/Cmd+K byt chat, Ctrl/Cmd+, inställningar,
  Enter skickar, Shift+Enter ny rad. Stopp dödar ledaren och alla hjälpagenter.
- **Gör vad du vill (YOLO)** slås på per chat. Röd banderoll visas när det är på.
- **Delegering:** ledaren får verktygen `delegate_to_claude`/`_codex`/`_antigravity`,
  `list_agents` och `get_task_result`. Appens egen binär körs som MCP-server
  (`simplecoding mcp`). Skrivande hjälpagenter i ett git-repo får ett eget worktree
  på grenen `simplecoding/<id>`. Uppgifterna syns som kort i chatten.
  Antigravity som *ledare* kan bara delegera om du en gång kört:
  `agy mcp add simplecoding <sökväg till simplecoding> mcp`
- **Byte av ledare** mitt i en chat: den nya ledaren får historiken som text.
- **VM:** projekt kan köras på en VM med simplecoding-daemon. I inställningarna anges
  targets som rader `namn ssh-värd [daemonport]`. Appen öppnar själv en SSH-tunnel
  (`ssh -L`) och kopplar på igen efter omstart. Se [VM / Oracle-server](#vm--oracle-server).
- **Sync:** ange server-URL (`http://127.0.0.1:7878` via SSH-tunnel) och token i
  inställningarna. Appen synkar vid start, var 5:e minut och efter varje körning.
- **Remote Control** (rutan i chatten): Claude startar `claude remote-control` för
  chattens mapp (kräver att du en gång kört `claude remote-control` i en terminal och
  svarat y). Codex och agy startar maskinens remote-control. Obs: appens egen chatt
  syns inte i telefonen. Telefonen kan starta och styra sessioner i samma mapp.
- **Snabbåtkomst:** global genväg (standard Ctrl/Cmd+Shift+Space), notis när en körning
  över 30 s blir klar, tray-meny på Windows/macOS.

## Ladda ner

Repot är privat, så du måste vara inloggad på GitHub i webbläsaren.

| Dator | Fil |
|---|---|
| Windows | [simplecoding-windows-x64.exe](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-windows-x64.exe) |
| Mac (Apple Silicon) | [simplecoding-macos-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-arm64.tar.gz) |
| Mac (Intel) | [simplecoding-macos-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-x64.tar.gz) |
| Linux (x64) | [simplecoding-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-linux-x64.tar.gz) |
| VM/server (x64) | [simplecoding-vm-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-x64.tar.gz) |
| VM/server (ARM, t.ex. Oracle Ampere) | [simplecoding-vm-linux-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-arm64.tar.gz) |

Binärerna är inte signerade:

- **Windows:** SmartScreen → *Mer info* → *Kör ändå*.
- **Mac:**
  ```sh
  tar -xzf simplecoding-macos-arm64.tar.gz
  xattr -d com.apple.quarantine simplecoding
  ./simplecoding
  ```
- **Linux:** `tar -xzf simplecoding-linux-x64.tar.gz && ./simplecoding`

## Förkrav

Installera och logga in på de CLI:er du vill använda, på den maskin där agenterna
körs: `claude`, `codex`, `agy`.

## VM / Oracle-server

Kolla arkitekturen med `uname -m` (`aarch64` = ARM, `x86_64` = x64). Hämta filen
på din dator och kopiera över den:

```sh
gh release download --repo isak3233/SimpleCoding -p 'simplecoding-vm-linux-arm64.tar.gz'
scp simplecoding-vm-linux-arm64.tar.gz user@din-server:
ssh user@din-server 'mkdir -p ~/simplecoding && tar -xzf simplecoding-vm-linux-arm64.tar.gz -C ~/simplecoding'
```

På servern, skapa en token och starta dataservern:

```sh
mkdir -p ~/.config/simplecoding
(umask 077; echo "token = \"$(openssl rand -hex 32)\"" > ~/.config/simplecoding/config.toml)
~/simplecoding/simplecoding-server    # lyssnar på 127.0.0.1:7878
```

Nå den från din dator via SSH-tunnel (öppna inga portar i Oracles brandvägg):

```sh
ssh -N -L 7878:127.0.0.1:7878 -L 7879:127.0.0.1:7879 user@din-server
curl http://127.0.0.1:7878/health
```

Daemonen startas likadant, med samma token i `~/.config/simplecoding/config.toml`:

```sh
~/simplecoding/simplecoding-daemon    # lyssnar på 127.0.0.1:7879
```

systemd-unit för att hålla den igång finns i [SPEC.md](SPEC.md#11-server-api-auth-och-deploy).

## Bygga själv

Kräver [Rust](https://rustup.rs). På Linux även
`libfontconfig1-dev libxkbcommon-dev pkg-config`.

```sh
cargo run -p simplecoding     # appen
cargo test --workspace
```

Rendera UI:t till PNG utan skärm:

```sh
SIMPLECODING_SCREENSHOT=/tmp/shots cargo run -p simplecoding
```

## Ny release

```sh
git tag v0.1.1 && git push origin v0.1.1
```

GitHub Actions bygger alla plattformar (ca 10 min). OBS: privata repon har
begränsade Actions-minuter och Mac-byggen räknas dyrare.
