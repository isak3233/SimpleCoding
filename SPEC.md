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

Flaggor kontrollerade mot Claude Code 2.1.352, codex-cli 0.172.0 och agy 1.5.30.

| | Claude | Codex | Antigravity |
|---|---|---|---|
| Körning | `claude -p --output-format stream-json --verbose … -- PROMPT` | `codex exec --json --skip-git-repo-check … -- PROMPT` | `agy --output-format stream-json … -p PROMPT` |
| Fortsätt | `--resume ID` | `codex exec resume … -- ID PROMPT` | `--conversation ID` |
| Modell | `--model` | `--model` | `--model` |
| Fria händer | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | `--dangerously-skip-permissions` |
| Remote Control | `claude --remote-control NAMN` | `codex remote-control start` | `agy --remote-control` |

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
- **Öppen fråga:** Claudes `--remote-control` startar en *interaktiv* session.
  Det är inte verifierat att det går att kombinera med `-p`/stream-json. Testa
  först i M6. Alternativ: kör sessionen interaktivt i en PTY, eller
  `claude remote-control` som separat process.
- Codex fjärrstyrning är en daemon för hela maskinen (`remote-control pair` för
  parkoppling). YOLO styrs då av Codex egen config.
- `agy` har även `agy remote-control start|status|stop`.
- Chattar som startas från telefonen behöver importeras till den lokala
  databasen; format per leverantör måste utredas.

## 9. Daemon-protokoll

WebSocket på `127.0.0.1:7879`, JSON, `Authorization: Bearer`.

```
→ {"type":"start","session":{…},"prompt":"…"}
→ {"type":"cancel","session_id":"…"}
→ {"type":"attach","session_id":"…","after_seq":41}
← {"type":"event","session_id":"…","seq":42,"event":{…}}
← {"type":"done","session_id":"…","status":"ok|error|cancelled"}
```

Daemonen äger processerna och sparar händelser, så att appen kan stängas och
kopplas på igen med `attach`.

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

| # | Innehåll | Klart när |
|---|---|---|
| M0 | Skelett, CI, release | ✅ |
| M1 | Lokal Claude-chat med strömning, projektmapp, sparad historik | Du kan jobba i ett repo en hel dag |
| M2 | Codex och Antigravity som ledare, YOLO, stopp-knapp | Alla tre fungerar |
| M3 | MCP-delegering med uppgiftskort | Opus delegerar till Codex och får svar |
| M4 | Daemon och VM över SSH | Stäng appen, öppna, körningen lever |
| M5 | Server-sync | Samma historik på två datorer |
| M6 | Remote Control, tray, global genväg, notiser | Chatten syns i telefonen |
