# Workflows och ledarflödet

## Workflows

Ett workflow är en kort Markdown-fil som säger hur agenten ska arbeta. Du väljer det per chat i
listan *Workflow: …* (eller `/workflow <namn>`), och det gäller från nästa meddelande.

Filerna finns här:

- `~/.config/simplecoding/workflows/*.md` (Windows: `%USERPROFILE%\.config\simplecoding\workflows`),
  delas av alla projekt.
- `<projekt>/.simplecoding/workflows/*.md`, bara för lokala projekt. En projektfil med samma namn
  ersätter den globala.

De globala filerna synkas mellan datorn och varje VM: när appen ansluter, efter varje ändring och
när workflow-dialogen öppnas. Det gäller även borttagningar; en ändrad fil vinner över en
borttagen. Har samma workflow ändrats på båda sidor behålls datorns text under namnet, och VM:ens
sparas som *Namn (VM-namn)*. Projektens filer synkas inte.

Du skapar, läser, redigerar, tar bort och återställer workflows direkt i desktopappen via
*Edit workflows…* i chattens workflow-lista eller via *Settings → Workflows → Manage workflows…*
(knappen *Open folder* i dialogen öppnar mappen på datorn). I redigeringsläget kan du även låta
standardledaren skriva eller förbättra texten åt dig (*Write with AI* / *Improve with AI*); svaret
läggs in som ett osparat utkast så att du kan granska innan du sparar. Inbyggda standardfiler
(`leader.md`, `solo.md`, `second-opinion.md`) kan redigeras och återställas med *Reset to default*.
Sparade ändringar gäller från nästa meddelande.

I mobilappen når du workflows via *Settings → Workflows* (eller via workflow-väljaren i en öppen
VM-chatt). Där kan du växla mellan VM:en och anslutna datorer för att läsa, skapa, redigera, ta bort
och AI-skriva globala workflows (AI-generering körs alltid på VM:en). För datorer är redigering
avstängd som standard och slås på under *Settings → Allow editing workflows from the phone* på
respektive dator. I ny och öppen VM-chatt väljer du vilket workflow som ska användas, och ändringen
gäller från nästa meddelande.

Första raden `# Namn` blir namnet i listan, annars filnamnet. Resten är fri text (max 64 KB).
Exempel som skapas första gången appen startar: `leader.md`, `solo.md` och `second-opinion.md`.

```markdown
# Leader

You are the project leader. You plan, delegate, review and decide. Other agents write the code, not you.

## Who does the work (in this order)
1. Coding (implementation, tests, bug fixes, refactoring, build errors): `delegate_to_codex`.
2. If Codex is out of quota, not logged in, or failed twice on the same task: `delegate_to_antigravity`.
3. Then `delegate_to_claude` with model `sonnet`.
4. Only if all of the above are unavailable, do it yourself, and say why in your reply.
- Documentation, searches and simple edits: `delegate_to_antigravity` first, then Codex.
- Code review or a second opinion: the helper that did NOT write the code.
- Plan, architecture decisions and the final check: you.
Fixes of a few lines are fine to do yourself. Everything bigger is delegated, even if doing it yourself would be faster.

## How to delegate
- Break the work into small tasks. Give each helper everything it needs: goal, files, constraints and the command that shows it is done (build/test). Helpers do not see this conversation.
- Let the helper build, test and fix its own errors. Do not let two helpers change the same files at the same time.
- Review every result yourself (`git diff --stat`, then the important parts, run the tests) before moving on.
- Keep a short plan in your replies so the user can follow along.
```

Ledaren ska alltså i första hand låta andra agenter koda (Codex, sedan Antigravity, sedan
Claude Sonnet) och bara koda själv när ingen av dem går att använda. En `leader.md` som inte
ändrats sedan v0.4.x byts automatiskt mot den nya texten när appen startar. Har du ändrat
filen lämnas den orörd.

Så skickas texten:

| Agent | Hur |
|---|---|
| Claude Code | `--append-system-prompt` (varje tur, hamnar inte i historiken) |
| Codex | `-c developer_instructions=…` (varje tur) |
| Antigravity | före prompten i ett `<instructions>`-block (agy saknar flagga för systemprompt) |

Appen skickar alltid också en kort instruktion om frågeformatet (se `QUESTION_PROTOCOL` i
`crates/app/src/workflow.rs`), så att frågor visas som frågeflöde.

## Snabbare byggen i alla projekt

Utan att något ställs in per projekt får alla agenter, även hjälpagenterna:

- Regler för billig verifiering (`crates/core/src/build_rules.rs`): `cargo check` under arbetet,
  tester en gång för ändrade crates, `--release` bara vid behov och ingen rutinmässig
  `cargo clean`. Instruktioner från dig eller projektet går före.
- `CARGO_PROFILE_DEV_DEBUG=0`, alltså mindre debuginfo. Sätter du variabeln själv gäller ditt
  värde. Den går före `[profile.dev] debug` i projektets `Cargo.toml`.
- Delad target-mapp för hjälpagenternas worktrees, en per repo:
  `~/.cargo/worktree-target/<repo>-<nyckel>`. SimpleCoding skriver
  `worktrees/<nyckel>/.cargo/config.toml` i sin datamapp och rör inte en befintlig fil.
  Parallella byggen i samma repo väntar på varandra.
- Har disken med target-mapparna under 10 GB ledigt när en tur startar tas mapparna i
  `worktree-target` bort i bakgrunden, den som byggdes längst sedan först, tills det räcker.
  Mappar där ett bygge pågår hoppas över. Projektens egna `target/` rörs inte.

Hjälpagenternas modell och effort väljs av ledaren: `delegate_to_*` tar `model` och `effort`.
Ett workflow kan därför säga t.ex. "låt Codex med effort high skriva koden".

## Hur ledarflödet fungerar i dag (v0.4.1)

Appen byggdes för att en ledare (t.ex. Claude Opus) ska planera och låta andra agenter göra delar
av jobbet. Så här går det till i dag:

1. **En tur = en process.** När du skickar ett meddelande startar appen ledarens CLI
   (`claude -p`, `codex exec` eller `agy -p`) i projektmappen, lokalt eller på VM:en via daemonen.
   Fortsättning sker med leverantörens eget konversations-id (`--resume` och motsvarande).
2. **Ledaren får delegeringsverktyg.** Appen kopplar sin egen binär som MCP-server
   (`simplecoding mcp`) till ledaren. Den ger verktygen `delegate_to_claude`,
   `delegate_to_codex`, `delegate_to_antigravity`, `list_agents` och `get_task_result`.
3. **Ledaren bestämmer själv när den delegerar.** Utan workflow gör den det bara om du ber om
   det eller om den själv tycker att det passar. Med workflowet *Leader* uppmanas den att planera,
   delegera kod till Codex och granska resultatet.
4. **Hjälpagenten kör som en egen process** med den uppgift ledaren skrev, i projektmappen.
   Ändrar den filer i ett git-repo får den ett eget worktree på grenen `simplecoding/<id>`,
   så att flera hjälpagenter inte krockar. Ledaren får sedan slå ihop ändringarna.
5. **Svar eller task-id.** Verktyget väntar upp till 50 sekunder. Är hjälpagenten inte klar får
   ledaren ett task-id och kan avsluta sin tur. Hjälpagenten fortsätter, chatten visar
   *Waiting for helpers* och du kan skriva direkt. När alla är klara, eller så snart en
   misslyckas, startar en ny tur med resultaten. `get_task_result` hämtar ett resultat tidigare.
6. **Gränser:** högst 3 hjälpagenter samtidigt, 30 minuter per uppgift, hjälpagenter kan inte
   delegera vidare, och de får aldrig mer behörighet än chatten (YOLO ärvs, aldrig mer).
   Stopp dödar ledaren och alla hjälpagenter.
7. **Du ser allt:** varje delegerad uppgift blir ett kort i chatten, och chatten kan fällas ut i
   sidopanelen. Klicka på en hjälpagent för att se dess text, verktyg, fel och resultat live.
   **Summarize** sammanfattar vad ledaren och hjälpagenterna gör.

Begränsningar just nu:

- Antigravity som *ledare* kan bara delegera efter `agy mcp add simplecoding <sökväg> mcp`.
- Ledaren väljer hjälpagentens modell; appen har ingen egen regel för det utöver workflowet.
- Hjälpagentens worktree slås inte ihop automatiskt.
- Ledaren och hjälpagenterna delar inte kontext. Hjälpagenten vet bara det ledaren skriver i
  uppgiften.
