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

## Sidoagentens anteckningar sparades inte och nådde aldrig huvudagenten (2026-12-20)

**Orsak:** VM-daemonen var byggd före v0.4.0 och kände inte till skrivläget för
sidoagenten (`edits_only` → `--permission-mode acceptEdits`), så Claude nekades att
skriva FIXES.md/ROADMAP.md. Meddelandena till huvudagenten köades bara i minnet och
försvann när appen startades om (t.ex. vid uppdatering), och kön skickades bara efter
en lyckad tur.

- [x] Sidoagenten skickar uppgifter (`TASK:`) till huvudagenten; formatet upprepas i varje prompt.
- [x] Kön sparas i databasen, skickas även efter ett fel och följer med nästa egna meddelande.
- [x] Appen säger till när sidoagenten nekas skriva filer (och föreslår att uppdatera VM-daemonen).
- [ ] Uppdatera VM-daemonen till v0.4.1+ (Settings → Edit VM → Install or update on VM).

## Från sidoagenten (sparades inte då)

- [x] Chatten hoppar när text strömmar in: autoscroll följer bara med när man är längst ner,
  pausar när man scrollat upp och återupptas när man scrollar ner igen.
- [x] Sidoagentens text är för liten och visas inte i sin helhet (kapas).
- [x] Chatten ska automatiskt hoppa längst ner (vid öppning av en chatt och när nya meddelanden kommer), på desktop och mobil. (v0.16.0)
