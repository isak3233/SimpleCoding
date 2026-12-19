# SimpleCoding v0.3.0: UX-omtag

Projekt: SimpleCoding (Rust + Slint desktop-app), repo `isak3233/SimpleCoding`, mappen `~/SimpleCoding`
(`~/projects/simplecoding` är en symlänk dit). v0.2.0 är släppt och fungerar; läs README.md, SPEC.md och
den gamla STATUS.md för bakgrund. UI:t finns i `crates/app/ui/main.slint` och `crates/app/src/` (app.rs, ui.rs,
settings.rs, remote.rs, desktop.rs).

## Första steget
Kopiera den här uppgiften till `docs/UX-PLAN.md` i repot och committa den. Det är planeringsfilen.
Bryt ner den till en checklista i STATUS.md (ny sektion för v0.3.0; den gamla slutrapporten kan flyttas
till en rubrik "v0.2.0" längre ner). Ta bort `KLART` från första raden tills allt nedan är klart.

## Användarens klagomål (citat, fritt översatt)
"Appen ser skit ut och har otroligt dålig UX." Målet är en app som ser genomarbetad ut och där man förstår
varje kontroll utan att läsa README.

## Krav

1. **All text i appen på engelska.** Knappar, etiketter, platshållare, felmeddelanden, notiser, tray-meny,
   banderoller, dialoger, uppgiftskort. Inga svenska strängar kvar i UI:t (sök igenom .slint och .rs).
   "Gör vad du vill" blir t.ex. "Full access (YOLO)". README får gärna uppdateras så att namnen stämmer.

2. **Beskrivningar och tooltips.** Varje knapp, switch, combobox och ikon ska ha en tooltip som visas när man
   håller musen över den (egen Slint-komponent med `TouchArea.has-hover` + kort fördröjning är okej).
   Tooltipen säger vad kontrollen gör och vad konsekvensen är. Exempel för YOLO-switchen: "Let the agent run
   commands, edit/delete files and push without asking for approval. Only use in folders you trust."
   Viktiga inställningar ska dessutom ha en kort hjälptext under sig i inställningsvyn.

3. **Välj mapp med filutforskaren.** Projektets sökväg ska väljas med en native mappdialog (t.ex. crate `rfd`)
   via en "Browse…"-knapp. Textfältet får finnas kvar för den som vill klistra in, men det ska inte vara
   enda sättet. Visa mappens namn som projektnamn, hela sökvägen som sekundär text/tooltip.
   För VM-projekt där mappen ligger på VM:en: en enkel fjärrmappväljare (lista kataloger via daemonen/SSH)
   eller tydlig platshållare som `/home/user/project` med förklaring. Välj själv, skriv valet i STATUS.md.

4. **Riktiga ikoner.** Inställningsknappen visar idag en ruta (tecknet ⚙ saknas i typsnittet). Byt alla
   ikontecken (⚙, ⚠ och liknande) mot inbäddade SVG-ikoner (`@image-url`, t.ex. från Lucide, MIT-licens,
   lägg licensen i repot). Kontrollera i skärmdumparna att inga rutor/tofu finns kvar någonstans.

5. **App-ikon.** Gör en enkel app-ikon (får vara ful, t.ex. en SVG/PNG med "SC" eller en kodsymbol).
   Använd den som fönsterikon (Slint `Window.icon`), i tray-ikonen, och bädda in den i Windows-exe:n
   (t.ex. `winresource`/`embed-resource` i build.rs med en .ico). Mac-bygget får gärna en .icns men det är
   inte krav.

6. **Lättare att lägga till en VM.** Ersätt textrutan "namn ssh-värd [daemonport]" med en "Add VM"-dialog:
   fält för namn, SSH-värd (`user@host` eller en Host ur `~/.ssh/config`, gärna en combobox med Host-namnen
   ur ssh-config), valfri nyckelfil (välj med fildialog), daemonport med standardvärde. Knappen
   "Test connection" kör ssh och visar tydligt OK/fel med felmeddelandet. Lista befintliga VM:ar med
   redigera/ta bort. Bonus som räknas till klart om rimligt: knappen "Install SimpleCoding on VM" som
   kollar `uname -m`, laddar upp rätt daemon-binär från senaste release, skapar token och startar daemonen
   (användarnivå, t.ex. `systemd --user` eller nohup), så att man slipper README-stegen.
   Gamla inställningsformatet ska migreras automatiskt.

7. **Installera agent-CLI:erna automatiskt.** Appen ska upptäcka om `claude`, `codex` och `agy`
   (Antigravity) saknas, lokalt eller på vald VM, och visa en "Install"-knapp per CLI som kör den officiella
   installationen (t.ex. `npm i -g @openai/codex`, Claudes officiella installskript, Antigravitys officiella
   väg; kolla aktuella kommandon). Visa status (Installed vX / Not installed / Not logged in) i
   inställningarna under en sektion "Agents". Inloggning kan inte automatiseras: visa då en tydlig knapp
   eller instruktion som öppnar en terminal med inloggningskommandot. Om npm/node saknas, säg det tydligt.

8. **Modellen är en select.** Fritextfältet "Modell (standard)" ska bli en combobox per leverantör med
   "Default" först och sedan kända modeller. Hämta listan från CLI:n där det går (t.ex. `agy models`), annars
   en inbyggd lista med aktuella modellnamn. Visa vänliga namn (t.ex. "Opus", "Sonnet") och skicka rätt id
   till CLI:n. Sista valet "Custom…" får öppna ett textfält för den som vill skriva ett eget id.

9. **Allmän visuell genomgång.** Konsekvent avstånd, typsnittsstorlekar, färger, tomma lägen (t.ex. "No
   projects yet – click Add project" med knapp), tydlig primärknapp, rimliga fönsterstorlekar, mörkt och
   ljust tema ska båda se bra ut. Granska varje vy i headless-skärmdumparna
   (`SIMPLECODING_SCREENSHOT=<dir>`) och lägg till skärmdumpar för de nya dialogerna. Be gärna Antigravity
   eller Codex (den som inte skrev koden) om en UX-granskning av skärmdumparna och åtgärda fynden.

## Klart när
- Alla 9 punkter ovan är gjorda eller har ett ärligt skäl i STATUS.md.
- `cargo fmt --check`, `cargo clippy --workspace -- -D warnings` och `cargo test --workspace` är gröna.
- Skärmdumparna visar engelsk text, inga tofu-rutor och de nya dialogerna.
- Pushat till `main`, taggat `v0.3.0`, release-bygget i GitHub Actions grönt för alla plattformar.
- README uppdaterad (nya funktioner, engelska namn på kontrollerna).
- STATUS.md börjar med `KLART` och har en kort slutrapport med vad som inte kunde verifieras
  (t.ex. Windows-ikonen och native-dialogerna på en riktig skärm).

## Gränser
- Rör inte den körande simplecoding-daemonen/-servern eller annat på Oracle-servern. Testa installation
  mot VM med en tillfällig katalog/port eller en falsk ssh, inte genom att skriva över något som körs.
- Följ KBK-PASS: Codex skriver koden, du planerar och granskar.
