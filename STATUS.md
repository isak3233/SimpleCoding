KLART

# Slutrapport

SimpleCoding v0.2.0 är släppt (https://github.com/isak3233/SimpleCoding/releases/tag/v0.2.0).
M1–M6 är byggda; CI och release-bygget (Windows, macOS arm64/x64, Linux, VM x64/arm64) är gröna.
Den släppta ARM-VM-binären startades här: daemon och server svarar, token krävs.

Det som återstår kan inte verifieras på en headless server utan användarens medverkan; se
"Ej verifierat" nedan. Viktigast för användaren: kör `claude remote-control` en gång i en
terminal och svara y för att Remote Control ska fungera, och `agy mcp add simplecoding
<sökväg till simplecoding> mcp` om Antigravity ska kunna delegera som ledare.

Läge: v0.2.0 taggad (M1–M6 byggda). Senast uppdaterad 2026-12-18 ~18:00.

## Gjort och verifierat
- fmt, clippy -D warnings och alla tester gröna lokalt och i CI.
- Riktiga körningar: Claude→Codex och Codex→Claude delegering via `simplecoding mcp` (ignored-test
  `real_leader_delegates_to_helper`). agy-tolken mot verklig agy-utdata.
- UI kontrollerat via headless-skärmdumpar (`SIMPLECODING_SCREENSHOT=<dir>`), inte på riktig skärm.
- Daemon (start/attach/cancel/token) testad med falsk agent; server-sync över HTTP med två databaser.

## Ej verifierat
- Windows/macOS-specifik kod (tray, CREATE_NO_WINDOW, taskkill) förutom att release-bygget kompilerar.
- Appens SSH-tunnel mot en riktig VM; sync mellan två riktiga datorer.
- agy som ledare med delegering (kräver `agy mcp add`, ändrar global agy-config; inte gjort här).
- Remote Control i telefonen: kräver engångsgodkännande i terminal (svarade inte ja åt användaren).
- Global genväg, notiser och tray på riktig skärm.

## Plan och utförare

Regel från 2026-12-18 (KBK-PASS): all kod skrivs av Codex i första hand, Antigravity som reserv.
Jag (Opus) planerar, instruerar och granskar. Kod före regeln skrevs av mig.

| # | Deluppgift | Utförare | Läge |
|---|---|---|---|
| 0 | Testa SPEC §8: `--remote-control` + `-p` | Opus | ✅ ignoreras tyst i `-p` |
| 1a–c | Core, adaptrar, store + sync-logik | Opus (före regeln) | ✅ testat |
| 1d | App: chattmodell, markdown, Slint-UI, körning | Opus skrev, **Codex** gör det kompilerbart | pågår |
| 3 | MCP-delegering (`sc_mcp`) + uppgiftskort | Opus skrev, Codex bygger/testar | skrivet |
| 4 | Daemon (WebSocket) + VM-klient i appen | Opus skrev, Codex bygger/testar | skrivet |
| 5 | Server-endpoints + sync-klient | Opus skrev, Codex bygger/testar | skrivet |
| 2 | Codex/agy som ledare: verifiera mot riktiga CLI:er | Opus kör minimala test | |
| 6 | Remote Control, tray, genväg, notiser | Codex | |
| – | Granskning före release | Antigravity (Codex skrev) | |

## Val
- Claude `--remote-control` fungerar inte med `-p` (testat, 2.1.329): fjärrstyrning körs som
  separat `claude remote-control`-process (M6). Appens egen körning är alltid `-p` + stream-json.
- En process per tur, fortsättning med leverantörens konversations-id (`--resume` m.fl.).
- Byte av ledare mitt i en chat: ny konversation hos den nya ledaren, historiken skickas som text.
- Projekt bär target (lokalt/VM); chattar i projektet körs där.
- MCP-servern är appens egen binär (`simplecoding mcp`), så inget extra program behöver följa med.

## Ej verifierat
- Utseendet (headless server).
