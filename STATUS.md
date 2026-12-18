# STATUS

Pågår: M1–M3 verifiering. Senast uppdaterad 2026-12-18 ~16:55.

## Läge vid kvotpaus (Claude 97 %, åter 17:30)
- Commit f5ab7df pushad (allt byggt, fmt/clippy/test gröna lokalt). CI-körning väntar på resultat.
- Verifierat på riktigt: Claude (haiku) som ledare delegerade via `simplecoding mcp` till Codex,
  fick svaret och uppgiften sparades (test `real_leader_delegates_to_helper`, `--ignored`).
- Codex (bakgrund, codex3) bygger headless skärmdump: `SIMPLECODING_SCREENSHOT=<dir> cargo run -p simplecoding`.
  Svar i scratchpad/codex3.svar. Granska `git diff --stat`, titta på PNG:erna, committa.
- Nästa: kolla CI; M2-test med Codex som ledare (SC_LEADER=codex SC_HELPER=claude) och agy med
  Claude-modell; M6 till Codex; README + SPEC-bockar; tagg v0.2.0 när CI och release-bygget är gröna.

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
