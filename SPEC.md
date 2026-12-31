# SimpleCoding – specifikation

## 1. Syfte och icke-mål

Utveckla snabbare under långa pass genom att köra AI-kodagenter från en egen app,
med valfri modell som projektledare som kan delegera till de andra.

**Krav**
1. Välj var agenterna kör: lokalt eller på en VM, med snabb åtkomst till chatten.
2. Lätt att slå på "gör vad du vill" så långa pass inte stoppas av frågor.
3. Välj en ledar-modell (t.ex. Claude Opus) som använder Codex, Antigravity m.fl.
   med de inloggningar som redan finns.
4. All data lokalt, plus en egen dedikerad server att hämta den från.
5. Se chattarna även i leverantörens app (Remote Control).

**Icke-mål:** publicering, flera användare, en ren chattklient mot modell-API:er,
egna API-nycklar.

## 2. Begrepp

| Begrepp | Betydelse |
|---|---|
| Projekt | En arbetsmapp (oftast ett git-repo) med dess chattar |
| Session | En chat med en ledare i ett projekt på ett target |
| Ledare | Agenten du pratar med. Claude, Codex eller Antigravity |
| Hjälpagent | Agent som ledaren delegerar en deluppgift till |
| Target | `Local` eller `Remote` (VM med daemon) |

## 3. Arkitektur

```
 Din dator                                  VM (valfri)
┌──────────────┐   SSH-tunnel / WebSocket  ┌──────────────────────┐
│ Slint-app    │──────────────────────────▶│ simplecoding-daemon  │
│  SQLite      │                           │  └ claude/codex/agy  │
│  └ CLI:er    │   SSH-tunnel / HTTP       ├──────────────────────┤
│     └ MCP ───┼─▶ hjälpagenter            │ simplecoding-server  │
└──────────────┘──────────────────────────▶│  SQLite (sync)       │
                                           └──────────────────────┘
```

Crates: `core` (typer, config, `AgentAdapter`), `adapters`, `mcp`, `store`,
`daemon`, `server`, `app`.

## 4. Användargränssnitt

- **Sidopanel:** projekt och chattar, senaste överst, sök. Ikon för ledare,
  target och status (kör / väntar / klar / fel).
- **Chatvy:** strömmande svar med markdown, verktygsanrop hopfällda, diffar,
  delegerade uppgifter som egna kort med status och logg.
- **Toppfält:** ledare, modell, target, Remote Control, "Gör vad du vill".
- **Inmatning:** Enter skickar, Shift+Enter ny rad. Stopp-knapp som avbryter
  ledaren och alla hjälpagenter.
- **Snabb åtkomst:** tray-ikon, global genväg (standard `Ctrl/Cmd+Shift+Space`),
  `Cmd/Ctrl+K` byter chat, `Cmd/Ctrl+N` ny chat. Notis när en lång körning är klar.
- **Inställningar:** targets, server-URL och token, standardledare, status per CLI
  (installerad, inloggad, kvot).

## 5. Agentadaptrar

```rust
trait AgentAdapter {
    fn provider(&self) -> Provider;
    fn run_command(&self, request: &RunRequest) -> CommandSpec;
    fn remote_control_command(&self, name: &str, yolo: bool) -> Option<CommandSpec>;
}
```

Flaggor kontrollerade mot Claude Code 2.1.329, codex-cli 0.179.0 och agy 1.6.0.

| | Claude | Codex | Antigravity |
|---|---|---|---|
| Körning | `claude -p --output-format stream-json --verbose … -- PROMPT` | `codex exec --json --skip-git-repo-check … -- PROMPT` | `agy --output-format stream-json … -p PROMPT` |
| Fortsätt | `--resume ID` | `codex exec resume … -- ID PROMPT` | `--conversation ID` |
| Modell | `--model` | `--model` | `--model` |
| Fria händer | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | `--dangerously-skip-permissions` |
| Remote Control | `claude remote-control --name NAMN` (separat process) | `codex remote-control start` | `agy remote-control start` |

Att bygga:
- Tolka JSON-raderna till gemensamma händelser: text, verktygsanrop,
  konversations-id, användning, fel.
- Hitta CLI:erna även när appen startas från Finder/Explorer (PATH saknas ofta).
  På Windows kan CLI:erna vara `.cmd`-filer och måste lösas upp.
- Visa kvotfel tydligt (t.ex. `RESOURCE_EXHAUSTED` från agy) och låt ledaren
  välja en annan agent.
- Ny leverantör = ny `Provider`-variant och en adapter.

## 6. Delegering via MCP

Appen startar `simplecoding-mcp` (stdio) och kopplar den till ledaren.

| Verktyg | Indata | Utdata |
|---|---|---|
| `delegate_to_claude` / `_codex` / `_antigravity` | `task`, `model?`, `workdir?` | `task_id`, resultat |
| `list_agents` | – | agenter, status |
| `get_task_result` | `task_id` | status, resultat |

Koppling per ledare: Claude `--mcp-config`, Codex `-c mcp_servers.…` eller
`codex mcp add`, Antigravity `agy mcp add`.

Regler:
- Långa uppgifter returnerar `task_id` direkt; resultatet hämtas senare.
- Parallella skrivande hjälpagenter får varsitt git worktree.
- Hjälpagenter får inte delegera vidare (djup 1). Max antal samtidiga och tidsgräns.
- Hjälpagenten ärver sessionens YOLO-läge, aldrig mer.
- Allt loggas i sessionen så att du ser vem som gjorde vad.

## 7. "Gör vad du vill" (YOLO)

Av som standard, väljs per session, röd banderoll när det är på. Ger agenten full
åtkomst till maskinen utan frågor: den kan radera filer, pusha och läsa hemligheter.
Rekommendation för långa pass: kör på VM:en, i ett eget git worktree, utan
produktionsnycklar. Stopp-knappen måste döda hela processträdet.

## 8. Remote Control

- Mål: sessionen syns och kan styras i leverantörens app (Claude-appen, ChatGPT/Codex,
  Antigravity). Appens egen historik visar alltid allt oavsett ledare.
- **Resultat:** testat 2026-12-18 med Claude Code 2.1.329: `--remote-control` ignoreras
  tyst tillsammans med `-p` (ingen fjärrsession skapas). Vald lösning: separat
  `claude remote-control`-process per chat i projektmappen. Den kräver
  engångsgodkännande i terminal och betrodd mapp. Att visa appens egen
  `-p`-konversation i telefonen (`claude remote-control --session-id`) är inte
  verifierat (stoppades av godkännandefrågan).
- Codex fjärrstyrning är en daemon för hela maskinen (`remote-control pair` för
  parkoppling). YOLO styrs då av Codex egen config.
- `agy` har även `agy remote-control start|status|stop`.
- Import av chattar startade från telefonen är inte byggt.

## 9. Daemon-protokoll

WebSocket på `127.0.0.1:7879`, JSON, `Authorization: Bearer`.

```
→ {"type":"start","run":{…}}
→ {"type":"sessions"}
← {"type":"sessions","sessions":[{…}]}
→ {"type":"cancel","session_id":"…","wakeup_only":false}
→ {"type":"attach","session_id":"…","after_seq":41}
← {"type":"event","session_id":"…","seq":42,"event":{…}}
← {"type":"done","session_id":"…","status":"ok|error|cancelled"}
```

Daemonen äger processerna och sparar händelser, så att appen kan stängas och
kopplas på igen med `attach`. Med `after_seq: 0` hämtas hela historiken. Varje
tur börjar med `{"type":"user","text":"…"}` i fältet `event`.

`sessions` listar chattar med senast uppdaterade först. Varje post innehåller
`session_id`, `workdir`, `provider`, `model`, `title` (första prompten, högst 80 tecken),
`updated_at` (Unixsekunder), `running`, `last_seq`, `conversation_id` och `yolo`.
Sidoagenter listas inte och får inga `user`-händelser.

### Kö

```
→ {"type":"queue_add","session_id":"…","text":"…","id":"…"}
← {"type":"queue","session_id":"…","items":[{…,"sent":true}],"received":["…"]}
```

Medan Claude arbetar lämnas varje köat meddelande direkt till turen, som läser det
mellan två steg (`--replay-user-messages` ekar det då). Det står kvar i kön med
`sent` tills ekot kommer; först då blir det en `user`-händelse med `during_work`.
Slutar turen före ekot går det med en senare. Codex och Antigravity får sina efter turen.

Klienten väljer `id`, sparar meddelandet i en utkorg tills `received` eller kön visar
att daemonen har det, och skickar igen efter återanslutning. Samma id läggs bara till en gång.

### Byta inställningar

```
→ {"type":"set_settings","session_id":"…","settings":{"model":"…","effort":"…","yolo":false}}
← {"type":"settings_saved","session_id":"…"}
```

Bytet gäller även köade meddelanden. Klienten håller nya meddelanden tills svaret kommit.
Stängs Full access av under en tur lämnas inget mer från kön till den turen.

### Ta bort chattar

`{"type":"delete_session","session_id":"…"}` stoppar chatten och dess hjälpare, raderar
historiken och lämnar en gravsten: den listas, startas och återupplivas aldrig igen. Med
`"keep_history":true` stoppas chatten och dess hjälpare men historiken behålls (både chattens
och hjälparnas); det används för chattar som raderats i äldre appar. `sessions` har
`"deleted":[…]` (de 500 senaste), så att alla klienter tar bort den. Telefonen tar bort
en chat på datorn med `computer_delete`.

### Regelfiler

```
→ {"type":"rules","id":"…","op":{"op":"read","file":"claude_global"}}
← {"type":"rules","id":"…","reply":{"reply":"text","file":"claude_global","text":{…}}}
```

Agenternas `CLAUDE.md`, `AGENTS.md` och `GEMINI.md`. Filen anges med en sort ur en fast lista,
aldrig med en sökväg. Telefonen når en dators filer med `computer_rules`; att ändra dem
kräver datorns inställning `allow_phone_rules`. Globala filer synkas mellan datorn och
VM:arna. Se `docs/RULES.md`.

## 10. Data och sync

SQLite lokalt är alltid sanningen offline. Tabeller nu: `sessions`, `messages`
(se `crates/store`). Tillkommer: `projects`, `tasks`, `targets`, `events`.

Sync:
- Alla id:n blir UUID innan sync byggs (`messages.id` är lokalt heltal idag).
- Servern sätter ett stigande `rev` på varje mottagen ändring.
- `POST /v1/push` skickar lokala ändringar, `GET /v1/changes?since=REV` hämtar.
- Meddelanden läggs bara till. För övriga rader vinner senaste `updated_at`.
  Radering markeras (`deleted_at`).
- Token och CLI-inloggningar synkas aldrig.

## 11. Server-API, auth och deploy

`GET /health` öppen. Allt annat kräver `Authorization: Bearer <token>`.
Lyssnar på `127.0.0.1` och nås via SSH-tunnel.

Miljövariabler: `SIMPLECODING_TOKEN`, `SIMPLECODING_LISTEN`, `SIMPLECODING_DB`.

`~/.config/systemd/user/simplecoding-server.service`:

```ini
[Unit]
Description=SimpleCoding server

[Service]
Environment=SIMPLECODING_DB=%h/simplecoding/data.db
ExecStart=%h/simplecoding/simplecoding-server
Restart=on-failure
UMask=0077

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now simplecoding-server
sudo loginctl enable-linger $USER   # körs även när du är utloggad
```

## 12. Distribution

Tagg `v*` → GitHub Actions bygger app (Windows x64, macOS arm64/x64, Linux x64)
och VM-paket (Linux x64/arm64) → GitHub Release. Ingen signering.

## 13. Milstolpar

| # | Innehåll | Klart när | Läge |
|---|---|---|---|
| M0 | Skelett, CI, release | ✅ | ✅ |
| M1 | Lokal Claude-chat med strömning, projektmapp, sparad historik | Du kan jobba i ett repo en hel dag | ✅ Logik testad, riktig Claude-körning testad. Utseende kontrollerat via headless-skärmdumpar, inte på riktig skärm. |
| M2 | Codex och Antigravity som ledare, YOLO, stopp-knapp | Alla tre fungerar | ✅ Codex och Claude verifierade som ledare mot riktiga CLI:er. agy-tolken testad mot riktig agy-utdata. Stopp testat (processträd dödas). |
| M3 | MCP-delegering med uppgiftskort | Opus delegerar till Codex och får svar | ✅ Verifierat: Claude delegerade till Codex och Codex till Claude och fick svar. Ej verifierat: agy som ledare med delegering. |
| M4 | Daemon och VM över SSH | Stäng appen, öppna, körningen lever | Daemon + attach testat med falsk agent. Appens SSH-tunnel ej verifierad. |
| M5 | Server-sync | Samma historik på två datorer | Sync testad med två databaser mot riktig server över HTTP. Ej verifierat mellan två riktiga datorer. |
| M6 | Remote Control, tray, global genväg, notiser | Chatten syns i telefonen | Byggt. Ej verifierat: tray/genväg/notiser på riktig skärm, Windows/macOS-specifik kod, Remote Control i telefonen. |

## 14. Beslut under bygget

- En process per tur, med leverantörens konversations-id.
- Projekt bär target.
- MCP-servern är appens egen binär.
- Codex får `mcp_servers.simplecoding.default_tools_approval_mode="approve"`,
  eftersom `codex exec` annars avbryter MCP-anrop.
- Hjälpagenter körs av appen eller daemonen och fortsätter när ledarens tur är slut. Stopp i
  ledarens chat stoppar dem. När alla är klara, eller så snart en misslyckas, startar en ny tur
  i ledarens chat med resultaten. Tills dess visar chatten *Waiting for helpers*.
- MCP-verktyg svarar inom 50 s (Codex tidsgräns är 60 s) och ger annars `task_id`.
- Högst 3 samtidiga hjälpagenter, 2 timmars tidsgräns (`SIMPLECODING_TASK_TIMEOUT` i sekunder).
- Sync: servern lagrar rader generiskt (tabell, id, updated_at, data, rev).
  Meddelanden är append-only, övrigt vinner senaste `updated_at`.
- v0.4: workflows är Markdown-filer (globala + projektets `.simplecoding/workflows/`) som skickas
  som extra instruktioner: Claude `--append-system-prompt`, Codex `developer_instructions`,
  agy före prompten. Frågor till användaren går via ett ```questions-block i svaret (JSON),
  eftersom `claude -p` saknar AskUserQuestion.
- v0.4: `/clear` lägger in en markör (Info-meddelande med titeln `clear`); äldre inlägg döljs men
  finns kvar (meddelanden är append-only för sync). `/compact` sparar sammanfattningen som
  Info-meddelande `summary` efter markören och skickar den med nästa prompt.
- v0.4: sidoagenten kör med samma leverantör som chatten (Claude: Sonnet), effort low och
  "edits only" (Claude `acceptEdits`, Codex `--sandbox workspace-write`, agy `--mode
  accept-edits`). Svarets sista rad `TO_AGENT: …` skickas till huvudagenten (eller köas).
- v0.4: projekt sorteras på namn (inte senaste chat) så att de inte hoppar.
- v0.4: kontext och kvot: under körning läses Claude ur `assistant.usage`,
  `modelUsage.contextWindow` och `rate_limit_event`, Codex ur sessionsfilens `token_count` och
  agy ur `result.usage`. Vid uppdatering i Usage hämtas kvoten direkt utan kvotförbrukning:
  Claude via `claude -p … /usage` (`usage_report`), Codex via `codex app-server`
  (`account/rateLimits/read`, reservväg ur `~/.codex/sessions`) och agy via `agy usage --json`.
  Tokens per tur sparas lokalt i tabellen `usage` (synkas inte).
- v0.4: `AgentEvent` har en `Unknown`-variant så att app och daemon i olika versioner tål nya
  händelser. Nya `RunSpec`-fält har `#[serde(default)]`; en gammal daemon ignorerar effort,
  workflow och sidoagentläget.
- v0.4.1: hjälpagenternas förlopp sparas i `tasks.log` som poster `Text:`/`Tool:`/`Error:`/`Failed:`
  (fortsättningsrader indragna två steg, högst 100 kB) och visas i agentvyn. Sidopanelen visar
  uppgifterna under chatten; chattar med körande hjälpagenter fälls ut av sig själva.
- v0.4.1: Summarize kör chattens leverantör med snabb modell (Claude: Haiku), effort low, utan
  verktyg, på en sammanställning av chatten och hjälpagenterna. Resultatet sparas inte.
- v0.4.1: automatisk uppdatering med `curl`/`tar` (finns i Windows 10+, macOS, Linux) mot GitHub
  Releases, så att appen inte behöver ett TLS-bibliotek. Windows byter namn på den körande
  filen till `.old.exe` (tas bort vid nästa start). VM:ens installationsskript uppdaterar en
  befintlig daemon om filen skiljer sig och startar om den.

