# SimpleCoding v0.34.0: borttagbara leverantörer, AI-skärmdumpar, strömmande röst, Auto-default och projektöversikt

Senast uppdaterad 2026-12-30. (Delegerings-MCP-verktyg saknades i denna session.)
- **Borttagbara leverantörer (`FIXES.md`):** nytt `disabled_providers` i `sc_core::config::Config`; användare kan ta bort leverantörer de inte använder (t.ex. Codex/Antigravity) i *Settings → Agents* (så att minst en alltid är kvar) och återaktivera dem via `+ Add <Provider>` i samma leverantörsväljare i chattens verktygsrad eller i *Settings*. Avstängda leverantörer hoppas över av `usage`, auto-CLI-uppdatering, `relay::capabilities` och MCP-serverns `list_agents`/`delegate_to_*` (`SIMPLECODING_DISABLED_PROVIDERS`).
- **AI-skärmdumpar i chatten (`ROADMAP.md`):** `AgentEvent::Image`, `HistoryItem.images`, `BridgeOp::SendImage`, MCP-verktyget `send_image` och automatisk extraktion av lokala Markdown-bildreferenser (`![caption](path)`) på både desktop och daemon (inkl. 16 MB WebSocket-gräns i daemonen). Större klickbara skärmdumpar och fullskärms-lightbox på desktop och mobil, med cachelagrade miniatyrer (`thumb_cache`).
- **Strömmande röstinmatning (`ROADMAP.md`):** tog bort `Win+H` helt på desktop och byggde in `sherpa-onnx` (`v2.0.4`, statisk länkning utan CMake/Clang) med NVIDIA Parakeet TDT 0.6B v3 INT8 (svenska & engelska, automatisk nedladdning via `curl` + `bzip2-rs`/`tar` första gången). Konstanttids-pipeline (`StreamingSession`) med 100 ms PCM-insamling, adaptiv RMS-VAD, 200 ms pre-roll, 800 ms paus-commit som fortsätter lyssna, 250 ms partial-avkodning och LocalAgreement-fönsterbegränsning vid 10 s. På Android: kontinuerlig `SpeechRecognizer` med `takeVoiceCommitted()` + `takeVoicePartial()` och automatisk omstart efter pauser tills användaren stoppar.
- **Auto som standardläge (`ROADMAP.md`):** `Session::new` och mobilens `Choice::default()` startar nu nya chattar i `RunMode::Auto`. `RunMode::default()`, okända värden, SQLite-standard och telefon-/godkännandespärrar förblir `Manual`, och hjälpagenter ärver bara `Auto` om föräldern kör i `Auto`.
- **Startsida med projektöversikt (`ROADMAP.md`):** ny *Projects*-vy (öppnas vid start och via knapp överst i sidopanelen) som listar alla lokala och VM-projekt med öppna/klara punkter och förloppsmätare för `ROADMAP.md` och `FIXES.md`. Klick på ett projekt öppnar dess checklistor direkt med interaktiva checkboxar som sparar och uppdaterar översiktsräknarna omedelbart.
Testat lokalt på Windows (efter uppdatering av `sc-store::sync::tests::two_computers_end_up_with_the_same_history` för säkerhetsspärren att synkade chattar tvingas till `Manual` och `simplecoding-mobile::compose::tests::a_new_chat_is_local_until_the_first_message_and_remembers_the_choices` för `"Default · Auto"`): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` (samt omkörd `clippy` för `sc-store` och `simplecoding-mobile`) och workspace-tester: **523 passerade, 8 ignorerade, 5 kända förbefintliga Windows-host-test** (`sc-adapters`: `project::tests::finds_every_file_that_claude_would_load`, `sc-core`: `pairing::tests::qr_size`, `simplecoding-daemon`: `tests::vm_model_catalog`, `simplecoding-mobile`: `folders::tests::hidden_filter_and_git_badge` och `folders::tests::single_child_only`).
Ej verifierat från CLI: fysisk mikrofon, riktig Android-telefon, riktig VM/SSH-daemon, manuell sida-vid-sida-jämförelse mot Claude-appen för röstinmatning samt riktig nedladdning av 665 MB-modellen över nätet i appen.

---

# SimpleCoding v0.33.0: fixes, checkboxar, miniatyrer, live-röst, git-vy, länkar och flera AI-konton

Senast uppdaterad 2026-12-29.
- **Roadmap & Fixes (desktop & mobil):** rättade `ComputerNotesRead`/`ComputerNotesWrite` i daemonens relay så att datorchattar inte längre fastnar på *Loading…*, lade till offline-/timeout-hantering (10 s) och återanslutning på mobil, samt interaktiva checkboxar (`- [ ]` / `- [x]`) som sparar och synkar direkt.
- **Kopiering & hjälpagenter:** slog ihop löpande punktlistor med enkel radbrytning i desktop-chatten (`document()`), lade till *Copy list*-knapp i Roadmap/Fixes och kopieringsknapp på mobilbubblor; lade till upptäckt av terminalstartade `claude`/`codex`/`agy`-processer under ledaren (lokalt och i daemonen) samt tydligare `LEADER`-workflow.
- **Ikoner, drag-and-drop & miniatyrbilder:** flyttade mikrofonknappen in i textfältet med mikrofonikon och bytte bildknappen till ikon (desktop & mobil), lade till drag-and-drop av bildfiler (desktop) samt miniatyrbilder i både inmatningen och skickade meddelanden (desktop & Android).
- **Live-röstinmatning:** inbyggd `SpeechRecognizer` med `EXTRA_PARTIAL_RESULTS` på Android (`RECORD_AUDIO` + `<queries>`), realtids-PCM-inspelning (`waveIn*`/pipe) med löpande deltranskribering för lokal Whisper/STT på desktop och fördröjd `Win+H`-fokusfix på Windows.
- **Git-branch & diff-panel:** delad `sc_adapters::git`-modul, branch-väljare i chatten (desktop & mobil) med stöd för lokala, VM- och datorreläade chattar samt hopfällbar högerpanel för ändrade filer och diff mot `main`/`master`/`HEAD` på desktop.
- **Klickbara länkar & filbadges:** automatisk länkning av webbadresser och klickbara `http`/`https`/`mailto`- och lokala `file://`-länkar på alla `StyledText`-ytor (desktop & mobil); icke-öppningsbara filreferenser visas som fetstilad monospace-badge i stället för döda blå länkar.
- **Flera AI-prenumerationer & utloggning:** stöd för extra konton per leverantör och target i `Settings → Agents` (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, isolerad `HOME`/XDG för `agy` med varning för delad OS-nyckelring), *Log out* (`claude auth logout`/`codex logout`/`agy logout`), *Remove* samt dynamisk kontoväljare i chattens verktygsrad.
Testat med `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` och workspace-tester (samma 5 kända Windows-host-test som i tidigare versioner). Ej verifierat på fysisk Android-telefon, riktig VM eller delad Windows-nyckelring med två Google-konton. På VM:en rekommenderas daemon v0.33.0 för notes-skrivning, git-branch/diff och kontoväxling.

---

# SimpleCoding v0.32.1: Android-UUID-feature och Linux-testrättningar

Senast uppdaterad 2026-12-28. Kod och granskning: Antigravity (Orchestrator Neon).
- **Android-bygge:** lade till feature `v5` för `uuid` i `Cargo.toml` så att `sc-core::standalone_project_id` (`Uuid::new_v5`) kompilerar på `aarch64-linux-android` utan hjälp av andra crates feature-unifiering.
- **Linux/Unix-tester:** kompletterade `images`/`attachments` i `#[cfg(unix)]`-testliteraler i `sc-adapters`, `simplecoding-daemon` och `simplecoding`.
Testat mot GitHub Actions `CI` och `Release` för alla plattformar inkl. Android APK.

---

# SimpleCoding v0.32.0: bilder, röstinmatning, fristående chattar och synkad Roadmap/Fixes

Senast uppdaterad 2026-12-28. Kod och granskning: Antigravity (Orchestrator Neon).
- **Bilduppladdning (dator & mobil):** välj bilder (`Image`/`Img`) eller klistra in från urklipp (`Paste` på datorn) och skicka upp till 4 bilder per meddelande (även bild-only och i kö) till Claude, Codex (`--image=`) och Antigravity (`--add-dir=`).
- **Röst-till-text:** `Mic`/`Stop mic`-knapp på datorn (lokal `whisper-cli`/`whisper` eller `SIMPLECODING_STT_CMD`, med Windows `Win+H`-fallback) och `Mic`-knapp i Android-appen via `MediaActivity.java` (`RecognizerIntent.ACTION_RECOGNIZE_SPEECH`).
- **Fristående chattar utanför projekt:** *New chat* bredvid *Add project* på datorn och *General chat (no project)* i mobilen öppnar chattar under *General* (`standalone`) utan projektmapp.
- **Auto-skapad & auto-synkad `ROADMAP.md`/`FIXES.md`:** skapas automatiskt i vanliga projekt (utan att skriva över befintliga filer) och trevägssynkas mellan dator och VM för matchande projektnamn utan GitHub.
- **Direktknappar för öppna punkter (dator & mobil):** separata `Roadmap (N)`- och `Fixes (M)`-knappar som som standard visar endast oavslutade (`- [ ]`) punkter, med *Show completed*-växel och *Refresh*.
Testat med enhetstester, `fmt` och `clippy` (508 tester passerade; 5 kända Windows-host-test). På VM:en rekommenderas daemon v0.32.0 för bildbilagor, `standalone`-mapp och notes-synk.

---

# SimpleCoding v0.31.2: Roadmap & Fixes-vy samt normaliserad Antigravity-effort

Senast uppdaterad 2026-12-28. Kod och granskning: Antigravity (Orchestrator Neon).
- **Roadmap & Fixes i datorappen:** ny *Roadmap & Fixes*-knapp bredvid *Summarize* som visar projektets `ROADMAP.md` och `FIXES.md` i flikar (lokalt och över SSH på VM).
- **Delad modell- och effort-väljare även mot äldre daemon/SQLite:** `Catalog::normalize_antigravity` och `split_agy_choice` delar upp råa `gemini-4-neon-high`-poster (även från äldre VM-daemon `<= v0.30.1` eller sparade i SQLite) i basmodell + separat effort, så `(High)`/`(Medium)` inte längre dyker upp dubbelt eller i modellnamnet.
- **Polish och skydd:** Effort-väljaren på desktop inaktiveras när vald modell saknar effort-stöd, `apply_phone_settings` rensar inkompatibel effort, `dismiss_plan` rensar väntande datorpush och Antigravity får tydligare instruktioner om att skriva ett kort meddelande före första verktygsanropet och mellan större steg.
Testat med enhetstester, `fmt` och `clippy`. På VM:en rekommenderas daemon v0.31.2.

---

# SimpleCoding v0.31.1: rättad kontextmätare för Antigravity

Senast uppdaterad 2026-12-28. Kod och granskning: Antigravity (Orchestrator Neon).
- **Antigravity-kontext:** kontextmätaren läser nu det senaste enskilda `agent_response`-stegets `usage` i stället för den ackumulerade summan över hela turen i `result.usage` (som kunde visa t.ex. `23.1M` efter långa körningar).
- **CI-test för Codex Plan mode:** uppdaterade daemon-testet `create_agent_chat_validates_inputs_and_announces_capability` för att acceptera `Codex` + `RunMode::Plan`.
Testat med enhetstester. På VM:en krävs daemon v0.31.1 för kontextfixen i VM-chattar.

---

# SimpleCoding v0.31.0: pushnotiser från datorn, Antigravity-effort och Plan mode överallt

Senast uppdaterad 2026-12-28. Kod och granskning: Antigravity (Orchestrator Neon).
- **Pushnotiser för datorchattar:** datorappen meddelar daemonen när en lokal chatt ber om godkännande, har en plan klar, blir färdig eller misslyckas. Femminutersregeln gäller som för VM-chattar, besvarade frågor skickar ingen notis och ett tryck öppnar datorns chatt i telefonen.
- **Antigravity modell och effort uppdelade:** `agy models` delas upp i basmodell och effort per modell (t.ex. inget `--effort` för Orchestrator-modeller och `xhigh`/`max` klampas per modell). Inkompatibel effort rensas automatiskt vid modellbyte på dator och mobil.
- **Plan, Manual och Auto på alla agenter:** Codex stödjer nu också Plan mode (read-only sandbox utan MCP-delegering), precis som Claude och Antigravity.
- **Antigravity Orchestrator i chatten:** `exit_plan_mode` visas som vanligt chattmeddelande i stället för ett verktygsblock, `update_steps` visas som korta steguppdateringar (`→`, `✓`, `✗`) och huvudchattar ber Antigravity om korta lägesuppdateringar under flerstegsarbete.
Testat med enhetstester och låtsasagenter. Ej verifierat: riktig VM och riktig Firebase-leverans. På VM:en krävs daemon v0.31.0 för datorpush och den nya modellkatalogen.

---

# SimpleCoding v0.30.1: rättningar för hjälpare som överlever ledarens tur

Senast uppdaterad 2026-12-27. Kod: Antigravity. Granskning: Codex, Antigravity och Opus.
- En hjälpares resultat går inte längre förlorat när användaren skriver i hjälparens chat före rapporten.
- Att byta ledare, `/clear` och `/compact` på en VM stoppar inte längre hjälparna (`cancel` med `wakeup_only`).
- En pausad kö i datorappen förblir pausad när en hjälparrapport kommer.
- Tas en VM-chatt bort från en annan dator stoppas även dess hjälpare.
- Ingen hjälparrapport startar när automatisk fortsättning gett upp på grund av kvoten.
- Ledaren visas bara som väntande för hjälpare som faktiskt ska rapportera.
- VM:en väntar med rapporten även vid frågor och planer från Antigravity.
Känt men inte rättat: en VM-chatt som arkiveras medan hjälpare kör kan förbli arkiverad i datorappen.
Ej verifierat: en riktig VM. På VM:en krävs daemon v0.30.1 för rättningarna där.

---

# SimpleCoding v0.30.0: hjälpare som överlever ledarens tur och agenter som skapar chattar

Senast uppdaterad 2026-12-27. Kod: Codex och Antigravity. Planering, granskning och sammanslagning: Opus.
- **Hjälpare fortsätter när ledarens tur är slut.** Chatten visas som väntande (violett) och du kan skriva till ledaren
  under tiden. Resultaten kommer i en ny automatisk tur när alla är klara, eller när en hjälpare misslyckas. Stop på en
  väntande chatt stoppar hjälparna. Stängs appen avbryts lokala hjälpare, och ledaren får veta det efteråt.
- **Agenter kan skapa chattar i andra projekt** (`list_projects`, `create_chat`), även på en ansluten VM. En skapad chatt
  får aldrig Full access eller friare körläge än den som skapade den, högst tre per tur, och kan inte skapa fler.
  Chatten visar *Created by ...* under titeln.
- På en VM stoppas chattens hjälpare också när man avbryter enbart en väckning.
Testat med låtsasagenter. Ej verifierat: riktiga agenter och en riktig VM. Ingen oberoende granskning av hela ändringen
är gjord. På VM:en krävs daemon v0.30.0.

---

# SimpleCoding v0.29.0: skarpare text, egen fönsterram och hopfällbara projekt

Senast uppdaterad 2026-12-27. Kod: Codex och Claude Sonnet. Planering, granskning och sammanslagning: Opus.
- **Skarpare text på Windows:** samma sorts kantutjämning som ClearType, efter Windows egna inställningar. Ligger i en ändrad
  kopia av Slints renderare, se [vendor/README.md](vendor/README.md). Slint måste ligga kvar på 1.19.1 tills kopian uppdateras.
  Windowsappen ritar därför med processorn i stället för grafikkortet (`SLINT_BACKEND=winit-femtovg` ger det gamla sättet).
- Datorappen minns hopfällda projekt och tar bort egna oanvända nya chattar när de lämnas.
- **Egen fönsterram på Windows** (Linux och macOS behåller systemets). Maximera, återställ och minimera är provade i ett riktigt
  fönster. Dragning och storleksändring med musen är inte provade än.

---

# SimpleCoding v0.28.0: fortsätt när kvoten är tillbaka och automatiska uppdateringar

Senast uppdaterad 2026-12-26. Kod: Codex och Claude Sonnet. Planering, granskning och sammanslagning: Opus.
- **Continue when usage resets:** val per chatt (under inmatningsfältet, `/continue` och i telefonen). Stoppas chatten av
  kvoten skickas "continue" en minut efter återställningen. Av från början; nya chattar tar över det senaste valet.
  Claudes text "You've hit your 5-hour limit" känns nu igen. Det var därför chattarna aldrig fortsatte.
- **Uppdatera VM:en från telefonen** eller från *Edit VM*. VM:en väntar tills chattarna är klara, kontrollerar SHA-256
  och går tillbaka till den gamla versionen om den nya inte håller sig igång.
- **Automatiska uppdateringar** av VM:en och datorappen, var för sig. Båda är av från början.
Testat med låtsastjänster. Ej verifierat: en riktig uppdatering av en VM eller av datorappen, och en fortsättning efter
ett riktigt kvotstopp. VM:en måste uppdateras en gång från datorn till daemon v0.28.0. Android kräver fortfarande
att du godkänner installationen av appen.

---

# SimpleCoding v0.27.0: chattar pratar med varandra, snabbare Usage och riktig kopiering

Senast uppdaterad 2026-12-26. Kod: Antigravity, Codex och Claude Sonnet. Planering, granskning och sammanslagning: Opus.
- **Chatt till chatt:** `list_chats`, `read_chat` och `send_to_chat` mellan lokala chattar och VM-chattar. En chatt utan
  Full access når aldrig en chatt med Full access, inte heller via kön.
- **Usage:** Claude och Codex läses från leverantörernas API:er (0,3–0,5 s på datorn, cirka 1 s på VM:en). CLI:erna är
  reservväg. Antigravity går via `agy usage`, eftersom Google nekar andra klienter.
- **Projektlistan** har rubriken *Local* och en per VM i stället för VM-namn på varje projekt.
- **Kopiering** över radbrytningar, listor och kod, och kopieringsikoner. Markeringen stannar vid tabeller.
- **Kontextmätaren** nollställs när chatten byter CLI. Fönstret ritas inte om hela tiden medan en chatt kör.
Usage är provat mot riktiga konton på Windows och en riktig VM. Ej verifierat: chatt till chatt med riktiga agenter och
en riktig VM. På VM:en krävs daemon v0.27.0.

---

# SimpleCoding v0.26.0: krysset stoppar inte lokala agenter

Senast uppdaterad 2026-12-25. Kod: Antigravity. Granskning: Claude Sonnet och Opus.
- **Krysset** gömmer fönstret medan lokala agenter arbetar. Appen avslutas själv cirka 5 sekunder efter att allt är
  klart. Köade meddelanden och väntande `resume_later` räknas som arbete, men inte VM-körningar eller Remote Control.
- **En instans per datamapp:** en ny start visar det gömda fönstret i stället för att öppna en andra app.
Provat med riktigt fönster på Windows och Linux (låtsasagent). Ej verifierat: notisen, tray-menyn och macOS, där
ett klick i Dock inte visar ett gömt fönster.

---

# SimpleCoding v0.25.0: ledaren ser kvoten och fortsätter efter återställningen

Senast uppdaterad 2026-12-25. Kod: Antigravity. Granskning: Claude Sonnet och Opus.
- **Kvot:** `list_agents` visar använd kvot, återställningstid och inloggning, och vilken rad som är ledaren.
- **`resume_later`:** ledaren sparar tid och överlämning, och daemonen eller appen startar en ny tur i chatten då.
  Meddelande, Stop, `/clear` och ledarbyte avbokar. En tur från telefonen får inte fler rättigheter när den väcks.
- **Skyddsnät:** tar kvoten slut fortsätter chatten en minut efter återställningen, högst tre gånger i rad.
- **Leader-texten** använder verktygen. En egen ändrad `leader.md` skrivs aldrig över.
`list_agents` är provad mot riktiga konton. Ej verifierat: en riktig väntan över flera timmar. På VM:en krävs
daemon v0.25.0. En lokal chatt väcks bara när appen är igång.

---

# SimpleCoding v0.24.0: svar under arbetet och en sidoagent som svarar själv

Senast uppdaterad 2026-12-25. Kod, granskning och sammanslagning: Opus.
- **Frågor under arbetet:** Claude svarar kort direkt och ger detaljerna i slutrapporten. Längre text mellan två
  verktygsanrop visas nu i chatten; förut försvann den.
- **Sidoagenten** ser den senaste delen av konversationen, läser kod och git-historik och svarar själv. Bara det
  användaren vill ha gjort skickas till huvudagenten.
Provat mot riktiga Claude utanför appen. Ej verifierat: i appen och på telefon. På VM:en krävs daemon v0.24.0.

---

# SimpleCoding v0.23.0: CLI:erna uppdateras själva och tydligare sidolist

Senast uppdaterad 2026-12-25. Kod, granskning och sammanslagning: Opus.
- **CLI:er:** appen och daemonen uppdaterar Claude, Codex och Antigravity strax efter start och var sjätte timme, när
  ingen agent kör. **Settings → Agents → Update** gör det direkt.
- **Sidolisten:** chattar är indragna under sitt projekt, och projektnamnet går före VM-namnet när det är trångt.
- **Frågerutan** kan fällas ihop och upp.
Ej verifierat: uppdatering med riktiga CLI:er och på Windows. På VM:en krävs daemon v0.23.0.

---

# SimpleCoding v0.22.0: pushnotiser på mobilen och datorns chattar per projekt

Senast uppdaterad 2026-12-25. Kod: Claude Sonnet. Planering, granskning och sammanslagning: Opus.
- **Pushnotiser** på Android via Firebase, även när appen är stängd. Kräver ett eget Firebase-projekt, se `docs/PUSH.md`.
- **Används datorn** hålls mobilens notiser inne. Efter 5 minuter utan aktivitet skickas de, även det som hände under tiden.
- **Mobilen:** en dators chattar grupperas per projekt under datorns namn.
- **Android** byggs med Gradle i stället för cargo-apk.
Ej verifierat: riktig leverans via Firebase, riktig telefon och inaktivitet på macOS. Pushnotiser kräver daemon v0.22.0.

---

# SimpleCoding v0.21.0: Usage visas direkt och workflows synkas med VM:en

Senast uppdaterad 2026-12-24. Kod: Claude Sonnet. Planering, granskning och sammanslagning: Opus.
- **Usage** visar sparade värden direkt på datorn och mobilen, och varje agent uppdateras när den är klar. Agenter som
  lästs den senaste minuten hoppas över; *Refresh* kontrollerar alltid alla.
- **Workflows:** datorns globala workflows synkas åt båda hållen med varje VM, även borttagningar. Vid konflikt behålls båda.
Ej verifierat: riktig telefon och riktig VM. Snabbare Usage på mobilen kräver daemon v0.21.0, workflow-synken v0.18.0.

---

# SimpleCoding v0.20.0: körlägen, notiser, kö mellan stegen och hjälpagenter som chattar

Senast uppdaterad 2026-12-24. Kod: Claude Sonnet och Antigravity. Planering, granskning och sammanslagning: Opus.
- **Skrivfältet** på datorn får rullist när texten blir lång. Chattexten kan zoomas (Ctrl/Cmd och +, -, 0 eller scrollhjul).
- **Lägen:** Manual, Plan och Auto per chat. En klar plan visas som ett kort och godkänns där. Codex saknar Plan.
- **Notiser** när agenten ber om lov, när en plan är klar och när en körning är klar. Varje sort kan stängas av.
- **Modell och effort** visas exakt i stället för "Default".
- **Kön** sparas på VM:en och Claude får meddelandena mellan två arbetssteg. Byten av modell eller Full access gäller även kön.
- **Hjälpagenter** öppnas som vanliga chattar på datorn och mobilen. En hjälpare får aldrig fler rättigheter än sin huvudchatt
  när telefonen styr en dator.
- **Radera** på datorn och mobilen, med fråga först men inte igen inom fem sekunder. Raderade chattar kommer inte tillbaka.
- **Mobilen:** *New chat* öppnar en tom chatt direkt, och inställningarna ändras i chatten. Mindre infotext överallt.
- **CI:** grenar `ci/**` testas på GitHub Actions (ca 5 minuter).
Ej verifierat: riktig telefon och riktiga notiser på Windows/macOS. Kräver daemon v0.20.0.

---

# SimpleCoding v0.19.1: hjälpagenter bara i projektlistan, och ingen fastnar som "running"

Senast uppdaterad 2026-12-23. Kod: Antigravity och Claude Sonnet. Planering och granskning: Opus.
- **Fastnade hjälpagenter:** daemonen markerar kvarglömda hjälpare som avbrutna när huvudagenten avslutas och när tjänsten
  startar. Datorn gör samma sak för lokala chattar vid start. En sen loggrad kan inte väcka en avslutad hjälpare.
- **Projektlistan:** *In progress* och *Done* är borttagna ur chatten på datorn och mobilen. På mobilen fälls hjälparna ut
  under sin chatt i listan ("1 running · 2 done"), och knappen *Helpers* är borta.
- **Mobilen:** kvotraden klipps inte, hjälparnas rubriker visas utan markdown-tecken, och historiken tappas inte om nya
  händelser kommer före uppspelningen. Loggar för klara hjälpare sparas inte i synkcachen.
Ej verifierat: riktig telefon. Kräver daemon v0.19.1 för antalet hjälpare i mobilens lista.

---

# SimpleCoding v0.19.0: kvot direkt från agenterna, riktiga tabeller och lugnare chattvy

Senast uppdaterad 2026-12-22. Kod: Antigravity. Planering, granskning och sammanslagning: Opus.
- **Usage direkt:** Refresh frågar alla tre CLI:erna utan att förbruka kvot, på datorn, mot VM:en och på mobilen: Claude med
  `/usage`, Codex med `app-server` (sessionsfilerna som reserv, med rätt ålder) och agy med `usage --json`. *Check Claude* är
  borttagen. Fel visas per agent och senast kända värden ligger kvar.
- **Tabeller:** Markdown-tabeller och ritade tabeller visas som riktiga tabeller, och kod använder systemets typsnitt med
  fast bredd.
- **Godkännanden** syns på verktygsraden i stället för som ett kort som ligger kvar.
- **Hjälpagenter** i chatten är hopfällda från början, och chatten behåller sin plats när de uppdateras.
- **Tokenbyte:** texten säger tydligt att det stoppar alla agenter på VM:en.
Ej verifierat: riktig telefon och SSH från en riktig dator. Kräver daemon v0.19.0 för direkt usage på mobilen.

---

# SimpleCoding v0.18.0: arkivera från mobilen, tydliga knappar och workflows i appen

Senast uppdaterad 2026-12-22. Kod: Antigravity (arkivering, knappar, workflows på mobilen och datorn), Claude Sonnet
(byggfixar). Codex hade slut på kvot. Planering, granskning och sammanslagning: Opus.
- **Arkivera på mobilen:** daemonen sparar `archived` för VM-chattar (ny begäran `archive`), datorn skickar sina
  arkiveringar till VM:en och reläet visar datorns arkiverade chattar med flagga. Telefonen döljer arkiverade chattar under
  *Archived (N)*, arkiverar med en knapp i chatten eller långt tryck i listan, och har Undo. Att skicka i en arkiverad
  VM-chatt plockar fram den igen. Arkivering och avarkivering synkas åt båda hållen; senaste ändringen vinner (`archived_at`).
- **Knappar:** tydligt tryckläge på mobilens knappar; Refresh, Send, Summarize, Start chat m.fl. visar spinner tills svaret
  kommer, och en toast talar om resultatet (*Updated*, *Refresh failed: no reply*).
- **Workflows i appen:** datorn har en Workflows-dialog (Settings eller *Edit workflows…*): läs, skapa, redigera, ta bort,
  *Reset to default*, *Write/Improve with AI* (dold engångskörning med standardledaren, resultatet blir ett osparat utkast).
  Telefonen har samma sak för VM:ens workflows och datorns globala (ändring kräver *Allow editing workflows from the phone*
  på datorn, av som standard). VM-chattar på telefonen väljer workflow i stället för Leader-reglaget. Gemensam logik i
  `sc_core::workflows`.
Verifierat lokalt på Windows: fmt, clippy, workspace-tester (utom 5 tester som bara faller på Windows), skärmdumpar.
Ej verifierat: riktig telefon, riktig VM, Linux-tester (CI). Kräver daemon v0.18.0 för arkivering och workflows på VM:en.

---

# SimpleCoding v0.17.0: grupperade hjälpagenter och växande sidoagentfält

- Hjälpagenterna under en chatt delas i *In progress* (utfälld) och *Done* (hopfälld, även misslyckade och avbrutna),
  i datorns sidopanel och chatt samt i mobilens chatt och *Helpers*-lista.
- Sidoagentens fält radbryter och växer till ungefär fem rader på dator och mobil. Enter skickar, Shift+Enter ger ny rad.
- Kontrollerat med tester och skärmbilder. Ej verifierat: riktig skärm och riktig telefon.

# SimpleCoding v0.16.0: säkerhet, kompakta verktygsrader och automatisk scroll

Senast uppdaterad 2026-12-22. Kod: Opus 5.6 (säkerhet), Antigravity (chattvy, knappar), Sonnet 5.6 (godkännandekort, ny mapp).
**Säkerhet:** den som tar över VM:en, synken eller telefonen ska inte kunna köra något på datorn som ägaren inte tillåtit. Synkade
rader är inte datorns egna (`owned`) förrän användaren använder dem här; synk kan inte styra egna chattar; telefonen får inte
godkänna verktyg i datorns chattar som standard; mappars egna inställningar hoppas över tills mappen är betrodd; telefoner kan
listas och tas bort och token bytas; godkännandekortet visar hela kommandot och dolda tecken; telefonens nyckel säkerhetskopieras
inte av Android; filer är 0600/0700. Se *Säkerhet* i README. Opus gjorde genomgången, Antigravity granskade Opus kod.
**Chattvy:** verktygsanrop i rad fälls ihop, chatten öppnar och följer längst ner, bara de senaste raderna ritas i långa chattar.
**Övrigt:** ny mapp i datorns VM-mappväljare, hjälpagenter får två timmar.
Verifierat: workspace-tester, clippy, emulator-e2e, skärmdumpar. Ej verifierat: riktig Pixel, att ta bort en telefon eller byta
token mot en riktig VM (bara med attrapper). Kräver daemon v0.16.0 på VM:en och ny app på datorn och telefonen.

---

# SimpleCoding v0.15.0: välj version av AI-modellerna

Senast uppdaterad 2026-12-21. Kod: Codex. En gemensam modellista (`sc_core::models`) för desktop, daemon och Android. Claude:
*Opus/Sonnet/Haiku (latest)* plus varje version (Fable 5–5.2, Opus 4.6–5.6, Sonnet 4.6–5.6, Haiku 4.5–5.5). Codex-listan läses
ur CLI:ns `models_cache.json` och Antigravitys ur `agy models`, med inbyggd reservlista. Telefonens New chat har samma väljare
för VM-chattar (ny begäran `model_catalog`, äldre daemon ger reservlistan) och visar namn i stället för id för datorns chattar.
Granskat av Antigravity. Verifierat: emulator-e2e, alla Claude-id:n mot riktiga claude (Fable kräver usage credits på kontot), workspace-tester, skärmdumpar.
Ej verifierat: riktig Pixel. VM:ens egen lista på telefonen kräver daemon v0.15.0.

---

# SimpleCoding v0.14.0: godkänn eller neka verktygsanrop från telefonen och datorn

Senast uppdaterad 2026-12-21. Kod: Codex. När Full access är av kör Claude med `--permission-prompt-tool stdio`; varje
verktygsbegäran visas som ett Approve/Deny-kort (med Details) på datorn och i Android-appen, även för VM-chattar och datorns
chattar via reläet. Första svaret gäller, utan svar nekas anropet efter 15 minuter. *Always allow <verktyg> in this chat*
sparas per chatt. Svaret kan bara godkänna eller neka Claudes egen begäran, aldrig ändra den. Verifierat: protokollet mot
riktiga claude (Haiku, allow och deny), workspace-tester, emulator-e2e (allow sedan deny). Ej verifierat: riktig Pixel,
skrivbordsnotisen. Gäller bara Claude. Kräver daemon v0.14.0.

---

# SimpleCoding v0.13.0: meddelandekö och sidoagentens anteckningar under arbetet

Senast uppdaterad 2026-12-21. Kod: Codex. En kö per chatt (sc-core), ägd av maskinen som kör agenten: daemonen för VM-chattar
(sparad i events.db, levererar utan öppen app), desktop för lokala chattar och datorns chattar på telefonen. Send now: Claude får
meddelandet mitt i arbetet (`--input-format stream-json`, verifierat mot riktiga claude med Haiku); Codex/Antigravity stoppas och
fortsätter med meddelandet. Sidoagentens meddelanden till huvudagenten går in i kön och levereras automatiskt.
Verifierat: 173 tester, emulator-e2e (automatisk leverans, Remove, inskick mitt i körning med falsk claude). Ej verifierat:
riktiga Codex/Antigravity-körningar, riktig Pixel. Kräver daemon v0.13.0.

---

# SimpleCoding v0.12.0: starta chattar på datorn från telefonen

Senast uppdaterad 2026-12-21. Kod: Codex. Telefonen: New chat → välj VM eller en dator som är online. Datorn annonserar sina
projekt, agenter, modeller och workflows; telefonen väljer bland dem (aldrig en egen sökväg). Full access från telefonen kräver
*Allow Full access from the phone* på datorn (av som standard). Verifierat: 163 tester, emulator-e2e (ny chatt skapad på
datorn, svar sparat), avvisad Full access. Ej verifierat: riktig Pixel mot riktig dator.

---

# SimpleCoding v0.11.0: hjälpagenter på telefonen

Senast uppdaterad 2026-12-21. Kod: Codex (avbröts av kvoten och fortsatte efter återställning). Telefonen visar hjälpagenterna
som desktop: kort i chatten (agent, modell, status, tid), Helpers (n) med lista, detaljvy med uppgift, aktivitet, fel och resultat,
live. Datorns chattar vidarebefordrar uppgifterna via daemonen. Verifierat: tester, emulator-e2e (running → done, detaljvy),
skärmdumpar. Ej verifierat: riktig delegering på riktig Pixel.

---

# SimpleCoding v0.10.0: chatta i datorns chattar från telefonen

Senast uppdaterad 2026-12-21. Kod: Codex. Plan: docs/COMPUTER-RELAY-PLAN.md. Datorn anmäler sig hos daemonen på VM:en
(den som har sync på, annars första VM:en). Daemonen växlar mellan telefon och dator. Telefonen skickar bara chatt-id + text;
datorn kör turen med chattens egna inställningar och bara för egna lokala chattar. Av/på: Settings på datorn.
Verifierat: 159 tester, integrationstest (riktig daemon + desktop-relä + falsk agent + falsk telefon), emulator-e2e
(lista, historik, skicka, svar live, sparat i datorns databas). Ej verifierat: riktig Pixel, riktig dator mot riktig VM.
Kräver daemon v0.10.0 och desktopapp v0.10.0.

---

# SimpleCoding v0.9.0: Summarize och sändtider på telefonen

Senast uppdaterad 2026-12-21. Kod: Codex. Summarize på telefonen (samma prompt och logik som desktop, nu i sc-core).
Sammanfattningskörningar är dolda (`RunSpec.hidden`) och syns inte längre som chattar i daemonen.
Sändtid per meddelande på telefon och desktop (desktop saknade det); daemonen sparar och skickar händelsens tid.
Verifierat: 152 tester, emulator-e2e (Summarize, dold session, tidsstämplar), skärmdumpar. Ej verifierat: riktig Pixel.
Daemon v0.9.0 krävs för tider på VM-meddelanden (äldre daemon: ingen tid visas).

---

# SimpleCoding v0.8.0: Usage på telefonen

Senast uppdaterad 2026-12-21. Kod: Codex. Daemonen svarar på `Usage` (kvotfönster per agent, senast kända
gränser sparas i events.db, tokens senaste 7 dagarna). Telefonen har en Usage-skärm och kvot/kontext i chattens rubrik.
Verifierat: tester, emulator-e2e (falsk Claude med kvot- och token-händelser), skärmdumpar. Ej verifierat: riktiga
CLI-avläsningar via daemonen på VM:en, riktig Pixel. Kräver daemon v0.8.0.

---

# SimpleCoding v0.7.0: QR i appen, Markdown, sidoagent och mappväljare på telefonen

Senast uppdaterad 2026-12-20. Plan: docs/MOBILE-V07-PLAN.md. Codex fick slut på kvot mitt i;
Antigravity (Gemini) tog över Markdown/sidoagent/mappväljare och QR-skannern. Codex gjorde den kompakta
parkopplingen när kvoten var tillbaka. Opus planerade, löste merge-konflikter och rättade att skannern
bara godtog `scpair1:`.

| Krav | Läge |
|---|---|
| Skanna QR i appen med kameran | ✅ emulator: riktig QR i virtuell kamerascen → avkodad → ansluten via SSH |
| Kortare QR (`SCPAIR2:`, Base45) | ✅ 956 → 206 tecken, QR 105×105 → 49×49, felkorrigering M |
| Markdown på telefonen | ✅ rubriker, fetstil, punkter, numrerade listor, citat, kod; logcat-kontroll i emulator |
| Sidoagent på telefonen | ✅ emulator: anteckning → edits-only-körning → svarskort |
| Starta VM-chattar med mappväljare | ✅ emulator: bläddra till mapp med git-märke, starta chatt, kontrollerat i daemonens databas |

Ej verifierat: riktig Pixel (kamera i verkligt ljus, nekad kamerabehörighet), New folder/dolda mappar i
emulatorn (bara enhetstester), daemonen v0.7.0 på den riktiga VM:en.

---

# SimpleCoding v0.6.0: sync via VM:en och automatisk uppdatering på telefonen

Senast uppdaterad 2026-12-20. Ledare Opus; koden skrevs av Codex (desktop-sync, mobil). Plan: docs/SYNC-UPDATE-PLAN.md.

| Krav | Läge |
|---|---|
| Synkserver på VM:en | ✅ `simplecoding-server.service` (systemd --user), 127.0.0.1:7878, samma token som daemonen. Health 200, 401 utan token |
| Desktop: *Sync chats through this VM*, egen tunnel, Install on VM installerar servern | ✅ tester + integrationstest (riktig daemon och synkserver) |
| Desktop importerar VM-chattar från daemonen (även från telefonen) | ✅ integrationstest |
| Telefonen: automatisk uppdatering | ✅ i emulator: banner, nedladdning, Androids dialog, paketet uppdaterat och appen startad igen |
| Telefonen: sync (datorns chattar, skrivskyddade) | ✅ i emulator, över SSH till synkservern |

Ej verifierat: riktig Pixel, riktig nedladdning från GitHub (testet använde en lokal låtsasrelease),
desktop-sync mellan två riktiga datorer, Install or update on VM mot den riktiga VM:en.

---

# SimpleCoding v0.5.0: Android-app

Senast uppdaterad 2026-12-20. Ledare Opus; koden skrevs av Codex (daemon, telefonapp, Pair phone,
emulatortest) och Antigravity (release-signering, röktest, README). Plan: docs/ANDROID-PLAN.md.

| Krav | Läge |
|---|---|
| APK för Pixel 7 Pro (arm64) i GitHub Releases | ✅ `simplecoding-android-arm64.apk`, byggs av release.yml |
| Självsignerad | ✅ egen RSA 4096-nyckel (PKCS12) i GitHub-secrets, apksigner v2/v3. Kopia i `~/SimpleCoding/.android-signing/` (ignoreras av git) |
| Telefonen styr agenter på VM:en | ✅ inbyggd SSH (russh) med låst värdnyckel → daemonens WebSocket |
| Parkoppling | ✅ desktop *Pair phone…* (QR + text), nyckeln begränsad till daemonporten |
| Chattlista, historik, skicka, strömning, stopp, ny chatt | ✅ |
| Leader-workflowet tydligt om att andra agenter kodar först | ✅ ny standardtext, oförändrad gammal leader.md uppgraderas |

Verifierat:
- fmt, clippy -D warnings, alla tester lokalt; CI grön.
- Röktest: appen startar i Android 14-emulator (x86_64) utan krasch.
- End-to-end i emulator med Pixel 7 Pro-profil (`android-e2e.yml`): parkoppling, SSH med publik nyckel,
  chattlista, historik, meddelande skickat från telefonen och svar från (falsk) agent tillbaka.

Ej verifierat:
- På en riktig Pixel 7 Pro (arm64-bygget är bara installerat i CI, inte kört). Emulatortestet kör x86_64-bygget.
- QR-skanning med kameran, *Pair phone…* mot en riktig VM (bara med falsk ssh), Windows.
- Riktig agent via telefonen (testet använder en falsk `claude`).

Viktigt: VM-daemonen på servern är från före v0.4.0 och ignorerar workflows tyst (därför kom Leader-
workflowet aldrig fram i chatten som byggde detta). Uppdatera: Settings → Edit VM → Install or update on VM.

---

# SimpleCoding v0.4.1: Summarize, hjälpagenter i sidopanelen, automatisk uppdatering

Senast uppdaterad 2026-12-20.

| Krav | Läge |
|---|---|
| Summarize per chat (vad AI:n gör och har gjort, även medan den kör) | ✅ logik + skärmdump; körvägen är samma som sidoagentens (verifierad mot riktiga CLI:er) |
| Fäll ut chatten och se hjälpagenterna (Codex/Claude/Antigravity) live | ✅ riktig Claude → Codex-delegering ger loggen som visas; vyn sedd i skärmdump |
| Installation överst i README, README uppdaterad | ✅ |
| Automatisk uppdatering av appen | ✅ versionskoll mot GitHub och filbyte testade här (Linux); nedladdning + omstart på Windows/macOS ej verifierad |
| Uppdatera VM-daemonen från appen | ✅ skriptet syntaxkontrollerat; ej kört mot en riktig VM |

---

# SimpleCoding v0.4.0: arbetsflöde, frågor, sidoagent, användning

Senast uppdaterad 2026-12-20. Byggt i en session (Opus) på användarens begäran, utan delegering.

| # | Krav | Läge |
|---|---|---|
| 1 | Ta bort projekt (bekräftelse, mappen rörs inte) | ✅ |
| 2 | Projekten hoppar inte (fast ordning på namn) | ✅ |
| 3 | Arkivera chat, visa/dölj arkiverade | ✅ |
| 4 | Workflows (Markdown-filer, väljs per chat) | ✅ verifierat mot riktiga CLI:er (instruktionerna följs) |
| 5 | Effort per chat | ✅ verifierat mot claude, codex och agy |
| 6 | Inloggningsstatus via CLI:erna, även på VM | ✅ lokalt här; VM-varianten samma skript via SSH, ej testad mot en utloggad VM |
| 7 | Sidoagent → FIXES.md/ROADMAP.md, meddelar huvudagenten | ✅ edits-only verifierat (claude, codex skrev FIXES.md); hela flödet i appen ej klickat |
| 8 | Usage-panel (alla agenter, lokalt/VM) + kvot i sidfoten | ✅ tolkning verifierad mot riktig utdata |
| 9 | Kommandon (/clear, /compact, /model …) med förslag | ✅ enhetstester |
| 10 | Kontextanvändning i sidfoten | ✅ claude och codex ger fönster, agy bara tokens |
| 11 | Varning om annan agent i samma mapp | ✅ enhetstester; Linux/macOS/VM, inte Windows |
| 12 | Frågeflöde med knappar, "Use recommended" | ✅ Claude följer formatet (testat med Haiku) |
| 13 | Kö: skriv medan agenten arbetar | ✅ |

Ej verifierat: utseendet på en riktig skärm (bara headless-skärmdumpar), klickflöden i appen,
sidoagent och usage mot en VM. VM-daemonen måste uppdateras för effort, workflows och sidoagent
(en gammal daemon ignorerar dem tyst).

---

# SimpleCoding v0.3.0: UX-omtag

## Slutrapport v0.3.0
v0.3.0 är taggad och släppt (https://github.com/isak3233/SimpleCoding/releases/tag/v0.3.0).
CI och release-bygget (Windows, macOS arm64/x64, Linux, VM x64/arm64) är gröna.
Alla 9 krav är gjorda (checklistan nedan). Koden skrevs av Codex i fyra faser, UX-granskningen
och README gjordes av Antigravity, och planering, granskning och release av Opus.

Verifierat:
- fmt, clippy -D warnings och tester (76 st) gröna lokalt och i CI.
- 22 headless-skärmdumpar (ljust/mörkt, tomt läge, Settings, Add VM med OK/fel, VM-mappväljare,
  tooltip, YOLO) visar engelsk text, inga tofu-rutor och de nya dialogerna. Ett urval finns i docs/screenshots/.
- Alla storlekar i app.ico finns inbäddade i den släppta Windows-exe-filen.
- Install-skriptets release-URL finns och arkivet innehåller simplecoding-daemon (nedladdat, inte installerat).

Ej verifierat:
- Fönster-/tray-/aktivitetsfältsikon och native mapp-/fildialoger (rfd) på en riktig skärm (Windows/macOS/Linux).
- "Install SimpleCoding on VM" mot en riktig VM (testat med falsk ssh, för att inte röra daemonen som kör här).
- Agents → Install/Log in på riktigt (inget installerades eller loggades in här). Inloggningsstatus
  bygger på att credential-filer finns, så ett utgånget konto kan visas som inloggat.
- Codex-modellistan är inbyggd (slugs från codex models-cache 2026-12-19) och kan bli inaktuell.
- Ingen .icns för macOS (frivilligt).

Plan: `docs/UX-PLAN.md` (uppgiften ordagrant). Senast uppdaterad 2026-12-19.

## Checklista v0.3.0
| # | Krav | Fas | Utförare | Läge |
|---|---|---|---|---|
| 1 | All UI-text på engelska (.slint + .rs, notiser, tray) | A | Codex | ✅ 00bd46d |
| 2 | Tooltip-komponent på alla kontroller + hjälptext i inställningar | A | Codex | ✅ 00bd46d |
| 4 | Lucide SVG-ikoner (`@image-url`), licens i repot, ingen tofu | A | Codex | ✅ 00bd46d |
| 5 | App-ikon: Window.icon, tray, Windows-exe (.ico via build.rs) | A | Codex | ✅ 00bd46d (ingen .icns) |
| 3 | Browse…-knapp (rfd), projektnamn = mappnamn, fjärrmappväljare för VM | B | Codex | ✅ |
| 6 | Add VM-dialog, ssh-config Hosts, nyckelfil, Test connection, edit/delete, Install on VM, migrering | B | Codex | ✅ |
| 7 | Agents-sektion: status + Install + login-terminal för claude/codex/agy, lokalt och VM | C | Codex | ✅ d5774f1 |
| 8 | Modell-combobox per leverantör (Default, kända, Custom…) | C | Codex | ✅ d5774f1 |
| 9 | Visuell genomgång, tomma lägen, teman, skärmdumpar av nya dialoger, UX-granskning | D | Codex + Antigravity granskar | ✅ 779403f, docs/UX-REVIEW.md |
| – | README, fmt/clippy/test, push, tagg v0.3.0, release grön | E | Opus + Antigravity (README) | ✅ |

## Val
- Phase B uses the native folder picker locally and SSH with NUL-delimited directory names on VMs. Users can paste a path when SSH is unavailable. Fresh Linux installs use the latest VM release and a user service with a nohup fallback. Installation tests use a fake SSH runner.
- Faserna körs i följd (samma filer: main.slint, app.rs), en Codex-uppgift per fas.
- Granskning: Antigravity (Claude/GPT-kvot; Gemini-kvoten är 0 % till 2026-12-20).

## Logg
- Fas D 779403f: alla P0/P1 i docs/UX-REVIEW.md åtgärdade (retry-knapp på fel hoppades över). YOLO-etiketten återställd till "Full access (YOLO)" av Opus.
- README uppdaterad av Antigravity; skärmdumpar i docs/screenshots/. fmt/clippy/test gröna lokalt.
- Fas A 00bd46d, B 148d184, C d5774f1 (Codex). Granskat via skärmdumpar. Codex-modellistan är inbyggd (verkliga slugs ur ~/.codex/models_cache.json), agy-listan läses ur `agy models`.
- Fas D: UX-granskning av skärmdumpar körs av Antigravity (claude-sonnet-5-5-high), Codex åtgärdar.

---

# v0.2.0

## Slutrapport v0.2.0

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
- Phase B uses the native folder picker locally and SSH with NUL-delimited directory names on VMs. Users can paste a path when SSH is unavailable. Fresh Linux installs use the latest VM release and a user service with a nohup fallback. Installation tests use a fake SSH runner.
- Claude `--remote-control` fungerar inte med `-p` (testat, 2.1.329): fjärrstyrning körs som
  separat `claude remote-control`-process (M6). Appens egen körning är alltid `-p` + stream-json.
- En process per tur, fortsättning med leverantörens konversations-id (`--resume` m.fl.).
- Byte av ledare mitt i en chat: ny konversation hos den nya ledaren, historiken skickas som text.
- Projekt bär target (lokalt/VM); chattar i projektet körs där.
- MCP-servern är appens egen binär (`simplecoding mcp`), så inget extra program behöver följa med.

## Ej verifierat
- Utseendet (headless server).
