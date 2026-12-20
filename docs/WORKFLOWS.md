# Workflows och ledarflödet

## Workflows

Ett workflow är en kort Markdown-fil som säger hur agenten ska arbeta. Du väljer det per chat i
listan *Workflow: …* (eller `/workflow <namn>`), och det gäller från nästa meddelande.

Filerna finns här:

- `~/.config/simplecoding/workflows/*.md` (Windows: `%USERPROFILE%\.config\simplecoding\workflows`),
  delas av alla projekt. *Edit workflows…* sist i listan öppnar mappen.
- `<projekt>/.simplecoding/workflows/*.md`, bara för lokala projekt. En projektfil med samma namn
  ersätter den globala.

Första raden `# Namn` blir namnet i listan, annars filnamnet. Resten är fri text. Exempel som skapas
första gången appen startar: `leader.md`, `solo.md` och `second-opinion.md`.

```markdown
# Leader

You are the project leader. Plan, review and decide; let helpers write most of the code.

- Delegate coding tasks with `delegate_to_codex`.
- Use `delegate_to_claude` with model `sonnet` for careful reasoning.
- Review every result yourself before moving on.
```

Så skickas texten:

| Agent | Hur |
|---|---|
| Claude Code | `--append-system-prompt` (varje tur, hamnar inte i historiken) |
| Codex | `-c developer_instructions=…` (varje tur) |
| Antigravity | före prompten i ett `<instructions>`-block (agy saknar flagga för systemprompt) |

Appen skickar alltid också en kort instruktion om frågeformatet (se `QUESTION_PROTOCOL` i
`crates/app/src/workflow.rs`), så att frågor visas som frågeflöde.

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
   ledaren ett task-id och hämtar resultatet senare med `get_task_result`.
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
