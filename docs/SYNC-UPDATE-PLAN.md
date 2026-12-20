# v0.6.0: sync överallt och automatisk uppdatering på telefonen

Användarens uppgift (2026-12-20): sätt upp en synkserver på VM:en, låt mobilappen uppdatera sig
automatiskt, och gör så att man kan synka.

## Val
- **Synkservern körs på VM:en** som `systemd --user`-tjänst `simplecoding-server.service`,
  `127.0.0.1:7878`, databas `~/.local/share/simplecoding-server/sync.db`, inställningar i
  `~/.config/simplecoding/server.env`. **Samma token som daemonen** (en hemlighet per VM).
  Uppsatt för hand på användarens VM 2026-12-20; *Install or update on VM* gör samma sak från v0.6.0.
- **Desktop:** Edit VM får *Sync chats through this VM*. Då öppnar appen själv tunneln till
  7878 (i samma `ssh -L` som daemonen) och använder daemonens token. Det manuella
  *Sync server*-fältet finns kvar för specialfall.
- **Desktop importerar VM-chattar från daemonen** (`Sessions` + `Attach`), så att chattar som
  startats på telefonen (eller en annan dator) syns och sedan synkas.
- **Telefonen synkar** via samma SSH-anslutning (`permitopen` även till 7878). Den hämtar
  (`/v1/changes`) och visar också chattar som bara körts lokalt på en dator, skrivskyddade.
  Gamla parkopplingar måste göras om för att se dem (appen säger till).
- **Automatisk uppdatering på telefonen:** kollar GitHub Releases vid start, var 6:e timme och
  med *Check for updates*. *Update to x.y.z* laddar ner APK:n och startar Androids
  installation (användaren bekräftar; Android kräver det för appar utanför Play).

## Faser
| Fas | Innehåll | Utförare |
|---|---|---|
| S1 | Synkservern på VM:en | Opus (klart) |
| S2 | Desktop: sync via VM, tunnel, install, import av daemon-chattar | Codex (worktree `sync-desktop`) |
| S3 | Mobil: uppdatering, sync, ny parkoppling, e2e i emulator | Codex (worktree `mobile-update`) |
