# FIXES

## Hjälpagenter startade i terminalen syns inte i sidopanelen (2026-12-20)

**Problem:** En Leader-chatt som startar Codex/Antigravity själv i terminalen
(t.ex. `codex exec … /tmp/sc5/A.md` enligt KBK-arbetssättet) i stället för med
`delegate_to_codex` / `delegate_to_antigravity` registrerar inga uppgifter. Chatten
går då inte att fälla ut och agentvyn är tom. Sett på VM:en: tabellen `tasks` var tom
trots att Codex körde under chatten.

**Fix:**
1. Upptäck `codex`/`agy`/`claude`-processer som körs under en chatts ledarprocess
   (lokalt och i daemonen) och visa dem som hjälpagenter: leverantör, status och
   vad de jobbar med (prompt-/svarsfil om den syns i argumenten). Skicka dem från
   daemonen till appen som vanliga uppgifter.
2. Leader-workflowen: säg tydligt att hjälpagenter ska startas med `delegate_to_*`
   och inte i terminalen, så att de får full logg och resultat i appen.

**Även:** VM-daemonen kör v0.4.0. Agentvyns live-logg kräver v0.4.1 på VM:en
(Settings → Edit VM → Install or update on VM när inget körs där).
