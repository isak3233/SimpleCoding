# v0.7.0: telefonen – QR i appen, Markdown, sidoagent, nya chattar med mappväljare

Användarens uppgift (2026-12-20): skanna QR-koden direkt i appen med kameran; texten renderas
dåligt (`**` och `-` syns i stället för fetstil och punkter); sidoagenten på mobilen; starta
chattar på en VM från mobilen med ett snyggt gränssnitt för att välja mapp i filträdet.

## Val
- **Markdown:** desktopens `markdown.rs` flyttas till `sc-core` och används av båda. Mobilen ritar
  rubriker, punktlistor (•), numrerade listor, citat, kodblock och inline-fetstil/kursiv/kod/länkar
  (Slint `StyledText`, samma som desktop).
- **Sidoagent:** prompt- och svarslogik från `crates/app/src/side.rs` flyttas till `sc-core`.
  Mobilen kör den via daemonen som `edits_only`-körning, visar svaret i chatten och skickar vidare
  till huvudagenten (eller köar) precis som desktop.
- **Mappväljare:** ny `ClientMsg::ListDir { path }` → `ServerMsg::Dir { path, parent, entries }`
  i daemonen (bara mappar, git-markering, dolda mappar filtreras i appen). Kräver daemon v0.7.0;
  med äldre daemon faller appen tillbaka på textfält.
- **QR i appen:** NDK Camera2 (`libcamera2ndk`) + `AImageReader`, avkodning i Rust (`rqrr`),
  kamerabehörighet via JNI. Live-förhandsvisning i appen.

## Faser
| Fas | Innehåll | Utförare |
|---|---|---|
| M1 | Markdown + sidoagent + ListDir + ny chatt/mappväljare + e2e | Codex (worktree `mobile-v07`) |
| M2 | QR-skanner med kameran | Codex (worktree `mobile-qr`) |
