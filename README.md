# SimpleCoding

Egen desktop-app (Rust + Slint) för att köra Claude Code, Codex och Antigravity
från ett och samma chattfönster, lokalt eller på en VM. För eget bruk.

## Vad appen gör (v0.3.0)

Appens gränssnitt är på engelska. Kontrollerna nedan anges med sina riktiga namn.
Alla knappar, switchar och listor har en tooltip som visas när man håller musen över dem,
och viktiga inställningar har en kort hjälptext under sig. Appen följer systemets
mörka/ljusa tema.

- **Chatta** med Claude Code, Codex eller Antigravity som ledare i en projektmapp.
  Svaren strömmar, verktygsanrop visas hopfällda med diff för filändringar.
  Historiken sparas lokalt i SQLite: Linux `~/.local/share/simplecoding`,
  Mac `~/Library/Application Support/simplecoding`, Windows `%APPDATA%\simplecoding`.
- **Projekt:** **Add project** (nere till vänster eller på startsidan) öppnar en dialog där du
  väljer *Where is the folder?* (den här datorn eller en VM). **Browse…** öppnar en
  native mappdialog lokalt, eller en inbyggd mappväljare över SSH för en VM. Du kan
  också klistra in sökvägen. Projektnamnet är mappens namn. **New chat** startar en chat i
  valt projekt.
- **Kortkommandon:** Ctrl/Cmd+N *New chat*, Ctrl/Cmd+K *Switch chats*, Ctrl/Cmd+, *Settings*,
  Enter skickar, Shift+Enter ny rad. **Stop** dödar ledaren och alla hjälpagenter.
- **Agent och modell** per chat: listan **Agent** byter ledare (den nya ledaren får historiken
  som text). Modellväljaren **Model** har **Default** först (CLI:n väljer), sedan kända
  modeller för agenten (för Antigravity hämtas listan från `agy models` när det går) och
  sist **Custom…** där du skriver ett eget modell-id. Båda är låsta medan agenten kör.
- **Full access (YOLO)** slås på per chat. Agenten får köra kommandon, ta bort filer och
  pusha utan godkännande. Först visas en bekräftelse (*Enable full access?*, med
  *Don’t ask again this session*) och en röd banderoll visas när det är på. **Turn off**
  i banderollen stänger av det.
- **Delegering:** ledaren får verktygen `delegate_to_claude`/`_codex`/`_antigravity`,
  `list_agents` och `get_task_result`. Appens egen binär körs som MCP-server
  (`simplecoding mcp`). Skrivande hjälpagenter i ett git-repo får ett eget worktree
  på grenen `simplecoding/<id>`. Uppgifterna syns som kort i chatten.
  Antigravity som *ledare* kan bara delegera om du en gång kört:
  `agy mcp add simplecoding <sökväg till simplecoding> mcp`
- **Settings → Agents:** visar för `claude`, `codex` och `agy` om de är installerade
  (version) eller saknas/inte inloggade, lokalt eller på en vald VM (*Run agents on*).
  - **Install** kör den officiella installationen: Claude
    `curl -fsSL https://claude.ai/install.sh | bash`, Antigravity
    `curl -fsSL https://antigravity.google/cli/install.sh | bash` (på Windows
    `irm …/install.ps1 | iex`) och Codex `npm i -g @openai/codex`. Codex kräver
    Node.js/npm; saknas de visas **Get Node.js and npm**.
  - **Log in** öppnar en terminal med inloggningskommandot (`claude auth login`,
    `codex login`, `agy login`; för en VM körs det via `ssh -t`). **Copy command**
    kopierar kommandot i stället. Inloggningen gör du själv i terminalen.
  - **Check again** läser om status.
- **Settings → Remote machines (VMs):** **Add VM** öppnar en dialog med
  - *Name* (projektens destination),
  - *SSH host*: skriv `user@host` eller välj ett alias ur `~/.ssh/config` i listan,
  - *Key file (optional)* med **Browse…** (annars används dina vanliga SSH-nycklar),
  - *Agent service port (on the VM)*, standard 7879,
  - **Test connection** (icke-interaktiv SSH-kontroll med 8 sekunders timeout, visar OK eller
    felmeddelandet),
  - **Install SimpleCoding on VM** (se nedan) och **Save VM**.

  Befintliga VM:ar listas med **Edit** och **Remove** (tar bara bort anslutningen, inget på
  VM:en). VM-ändringar sparas direkt. Gamla inställningar (`namn ssh-värd [daemonport]`)
  migreras automatiskt. Appen öppnar själv en SSH-tunnel (`ssh -L`) och kopplar på igen efter omstart.
- **Installera på VM med ett klick:** **Install SimpleCoding on VM** (kräver Linux på VM:en)
  kör ett skript över SSH som:
  1. avbryter om `~/.local/bin/simplecoding-daemon`, systemd-enheten eller `daemon.env`
     redan finns,
  2. hämtar senaste `simplecoding-vm-linux-<arkitektur>.tar.gz` från GitHub Releases
     (arkitekturen avgörs med `uname -m`) och lägger daemonen i
     `~/.local/bin/simplecoding-daemon`,
  3. skapar en slumpad token (`openssl rand -hex 32`) och skriver den, tillsammans med
     lyssningsadressen `127.0.0.1:<port>`, i `~/.config/simplecoding/daemon.env`,
  4. startar daemonen som `systemd --user`-tjänst (`simplecoding-daemon.service`) om
     användar-systemd finns, annars med `nohup` (logg i `~/.config/simplecoding/daemon.log`),
  5. skriver ut token, och appen sparar VM:en automatiskt.

  VM:en måste kunna nå GitHub med `curl` och ha `openssl`.
- **Sync:** ange server-URL (`http://127.0.0.1:7878` via SSH-tunnel) och token under
  *Sync server* i inställningarna. Appen synkar vid start, var 5:e minut och efter varje
  körning. **Sync now** synkar direkt.
- **Allow remote access** (chattens remote control): Claude startar `claude remote-control` för
  chattens mapp (kräver att du en gång kört `claude remote-control` i en terminal och
  svarat y). Codex och agy startar maskinens remote-control. Obs: appens egen chatt
  syns inte i telefonen. Telefonen kan starta och styra sessioner i samma mapp.
- **Snabbåtkomst:** global genväg (*Global shortcut*, standard Ctrl/Cmd+Shift+Space, ändras
  med **Record**), notis när en körning över 30 s blir klar, tray-meny på Windows/macOS.

## Skärmdumpar

![Huvudvyn](docs/screenshots/main.png)

![Tomt läge](docs/screenshots/empty.png)

![Settings](docs/screenshots/settings.png)

![Add VM (ljust tema)](docs/screenshots/add-vm-light.png)

![Mörkt tema](docs/screenshots/dark.png)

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

Det normala sättet: **Settings → Remote machines (VMs) → Add VM**, fyll i SSH-värd,
tryck **Test connection** och sedan **Install SimpleCoding on VM**. Då installeras och
startas daemonen utan att du behöver följa stegen nedan (se vad den gör ovan).
Appen öppnar SSH-tunneln själv, så inga portar behöver öppnas i Oracles brandvägg.

### Manuellt (reservlösning)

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

Nå den från din dator via SSH-tunnel:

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
