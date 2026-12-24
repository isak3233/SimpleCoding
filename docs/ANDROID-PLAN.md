# v0.5.0: Android-app (Pixel 7 Pro)

Användarens uppgift (2026-12-20): appen ska kunna laddas ner som APK på en Pixel 7 Pro,
version 0.5.0, APK:n i GitHub Releases, självsignerad. Ledaren delegerar koden (Leader-workflow,
`~/KBK-PASS.md`).

## Val

- **Telefonen är en klient till VM-daemonen.** Agenterna (claude, codex, agy) kan inte köra på
  telefonen. Telefonen pratar samma WebSocket-protokoll som desktopappen med `simplecoding-daemon`.
- **Inbyggd SSH (russh).** Inga portar öppnas mot internet. Telefonen öppnar en SSH-tunnel
  (direct-tcpip) till `127.0.0.1:<daemonport>` på VM:en, precis som desktopappen gör med `ssh -L`.
- **Parkoppling från desktopappen.** Settings → VM → *Pair phone…* skapar ett ed25519-nyckelpar,
  lägger den publika nyckeln i VM:ens `~/.ssh/authorized_keys` med
  `restrict,port-forwarding,permitopen="127.0.0.1:<port>"` (nyckeln kan bara nå daemonen),
  läser daemonens token och VM:ens värdnyckel och visar en QR-kod + text `SCPAIR2:…`.
  Telefonappen kan också läsa `scpair1:…` från äldre desktopappar.
  Pixel-kameran läser QR-koden och kopierar texten; den klistras in i telefonappen.
  Värdnyckeln i koden kontrolleras vid varje anslutning.
- **Daemonen kommer ihåg chattar.** Ny `ClientMsg::Sessions` → `ServerMsg::Sessions` med
  mapp, agent, modell, titel, senast ändrad, kör/kör inte, senaste konversations-id. Varje
  användarprompt sparas som händelsen `AgentEvent::User { text }` så att historiken kan visas
  på telefonen. Chattar som desktopappen startat på VM:en syns därför också på telefonen
  (från v0.5.0-daemonen och framåt).
- **Egen crate `crates/mobile`** (Slint, `backend-android-activity`), med mobil layout.
  Bygger även på Linux för tester och headless-skärmdumpar.
- **Bygge:** `android/build.sh` kompilerar `libsimplecoding_mobile.so` med cargo och NDK:ns
  länkare och paketerar den med Gradle-projektet i `android/` (bara Java), bara
  `aarch64-linux-android` (Pixel 7 Pro är arm64). Byggs i GitHub Actions (Android NDK finns
  inte för Linux aarch64, så inte på servern). `versionName` är workspace-versionen och
  `versionCode` är `(2<<24) | major<<16 | minor<<8 | patch`, alltid högre än de gamla
  `cargo-apk`-byggena.
- **Pushnotiser (FCM):** `Push.java`, `PushService.java`. Ingen `google-services.json` i
  repot; Firebase konfigureras vid körning med värden från användarens VM. Telefonen visar
  bara datameddelanden med `kind`, `session_id` och `title`, inte när appen syns.
- **Signering:** egen nyckel (PKCS12 skapad med openssl), lagrad som GitHub-secrets
  `ANDROID_KEYSTORE_B64` och `ANDROID_KEYSTORE_PASSWORD`. Samma nyckel för alla versioner så att
  nya APK:er installeras över den gamla. Säkerhetskopia utanför git (se STATUS.md).

## Faser

| Fas | Innehåll | Utförare |
|---|---|---|
| A | Protokoll: `Sessions`, `AgentEvent::User`, sessionstabell i daemonen, desktopappen ignorerar `User` vid replay | Codex |
| B | `crates/mobile`: SSH-tunnel, parkoppling, chattlista, chatt med strömning, ny chatt, stopp | Codex |
| C | Desktop: *Pair phone…* med QR | Codex |
| D | CI/release: APK-bygge och signering, version 0.5.0, README | Codex + Opus |
