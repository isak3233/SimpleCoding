# STATUS

Pågår: M1 (lokal Claude-chat). Senast uppdaterad 2026-12-18.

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
