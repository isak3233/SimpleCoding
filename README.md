# SimpleCoding

Egen desktop-app (Rust + Slint) för att köra Claude Code, Codex och Antigravity
från ett och samma chattfönster, lokalt eller på en VM. För eget bruk.

## Installera

Ladda ner filen för din dator från senaste releasen:

| Dator | Fil |
|---|---|
| Windows | [simplecoding-windows-x64.exe](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-windows-x64.exe) |
| Mac (Apple Silicon) | [simplecoding-macos-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-arm64.tar.gz) |
| Mac (Intel) | [simplecoding-macos-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-x64.tar.gz) |
| Linux (x64) | [simplecoding-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-linux-x64.tar.gz) |
| VM/server (x64) | [simplecoding-vm-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-x64.tar.gz) |
| VM/server (ARM, t.ex. Oracle Ampere) | [simplecoding-vm-linux-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-arm64.tar.gz) |
| Android (Pixel och andra arm64-telefoner) | [simplecoding-android-arm64.apk](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-android-arm64.apk) |

Binärerna är inte signerade:

- **Windows:** SmartScreen → *Mer info* → *Kör ändå*.
- **Mac:**
  ```sh
  tar -xzf simplecoding-macos-arm64.tar.gz
  xattr -d com.apple.quarantine simplecoding
  ./simplecoding
  ```
- **Linux:** `tar -xzf simplecoding-linux-x64.tar.gz && ./simplecoding`

### Android

- **Hjälpagenter:** fäll ut chatten i listan och tryck på en hjälpagent. Den öppnas som en vanlig
  chatt som du kan läsa och skriva i. De som arbetar ligger under *In progress*, de som är klara
  under *Done* (hopfälld tills du trycker).
- **Radera:** håll inne en chatt (eller använd menyn i chatten) och välj **Delete**. Chatten tas
  bort på VM:en, datorn och telefonen. Appen frågar först, men inte igen inom fem sekunder.
- **New chat** öppnar en tom chatt direkt, i samma mapp och med samma agent, modell och läge som
  senast. Tryck på mappen överst för att byta plats: VM:en eller ett lokalt projekt på en dator som
  är *Online*. Tryck på raden ovanför skrivfältet för att byta agent, modell, effort, läge,
  arbetsflöde och *Full access*, även senare i chatten. Telefonen
  skickar projektets id och kan inte ange en egen sökväg på datorn.
  Uppdatera daemonen och håll desktopappen öppen. Välj en chatt under *datornamn · Online*
  för att se historik, skicka meddelanden och följa svaren direkt. Agenten körs på datorn
  med chattens vanliga inställningar och behörigheter.
- **Krav:** en VM med SimpleCoding-daemonen v0.5.0 eller nyare (Settings → Edit VM →
  **Install or update on VM** i desktopappen). Äldre daemon ger ingen chattlista. Mappväljaren
  kräver att VM:ens daemon är v0.7.0 eller nyare (**Install or update on VM**); med äldre
  daemon skriver man sökvägen själv.
- **Installera:** öppna länken ovan på telefonen, ladda ner APK:n och öppna den. Android
  frågar om du vill tillåta installation från webbläsaren (*Installera okända appar*), svara ja.
  Play Protect kan varna för en okänd utvecklare: välj *Installera ändå*. APK:n är signerad med
  projektets egen nyckel (inte Google Play), SHA-256-fingeravtryck för certifikatet:
  `54:1C:37:AB:17:31:B9:45:BD:6F:38:55:5F:BA:C5:E3:A8:9D:DC:AE:95:26:7C:80:D2:A9:1E:30:A4:B5:39:CA`.
- **Parkoppla:** i desktopappen **Settings → Remote machines (VMs) → Edit → Pair phone…**.
  Appen skapar en egen SSH-nyckel för telefonen och lägger den i VM:ens `~/.ssh/authorized_keys`
  med `restrict,port-forwarding,command="/bin/false",permitopen="127.0.0.1:<port>"` och
  `permitlisten="127.0.0.1:1"`, så att nyckeln bara kan nå daemonen och synkservern. Öppna SimpleCoding på telefonen, tryck **Scan QR code** och
  rikta kameran mot QR-koden från **Pair phone…** (appen ber om kamerabehörighet första
  gången). Det går fortfarande att klistra in texten i stället (**Copy pairing text** på
  datorn). Koden börjar nu med `SCPAIR2:` och är mycket kortare (QR 49×49 i stället för
  105×105); koder från äldre desktopappar (`scpair1:`) fungerar fortfarande. Koden innehåller
  nyckeln: dela den inte.
- VM:ens SSH-port måste gå att nå från telefonen (samma som när du kör `ssh` från datorn). Inga
  nya portar öppnas.
- **Summarize** i en VM-chatt på telefonen visar vad agenten och dess hjälpagenter har gjort och vad som återstår.
- **Usage** (mätaren i chattlistan) visar agenternas kvoter, när de återställs och hur många
  token som använts på VM:en de senaste sju dagarna. Kvoterna hämtas direkt från leverantören
  utan att förbruka kvot.
- **I appen:** chattlista per projektmapp (alla chattar som körts via daemonen, även från
  datorn), chatten med svar som strömmar och visas formaterade (rubriker, fetstil,
  punktlistor, numrerade listor, citat, kodblock), verktygsanrop och **Stop**.
  **Kö** fungerar i både VM-chattar och datorchattar på Android. Tryck på **Queue** medan
  agenten arbetar. Ovanför skrivfältet kan du ta bort ett meddelande med **Remove** eller
  skicka det direkt med **Send now**. Claude tar med det i pågående arbete. Codex och
  Antigravity avbryter arbetet och fortsätter med meddelandet i en ny tur.
  **Sidoagenten** finns i VM-chatten (pratbubbla-knappen bredvid meddelandefältet): en anteckning
  skrivs i `FIXES.md`/`ROADMAP.md` och vidarebefordras automatiskt vid behov, även om du
  stänger appen. Claude får meddelandet direkt, övriga agenter när turen är klar. Mappväljaren för VM:en har senaste projekt, mappträd
  med brödsmulor, git-märkning, dolda mappar, **New folder** och **Use this folder**. På både VM och dator kan
  du välja en viss modellversion eller **Custom model…** för ett eget
  modell-id. Listan hämtas från maskinen som kör chatten. Med en äldre VM-tjänst visas
  en inbyggd lista. Värdnyckeln kontrolleras vid varje anslutning. Appen ansluter igen av
  sig själv när nätet kommer tillbaka.
- **Uppdatera:** appen kollar GitHub vid start och var sjätte timme (och med **Check for updates**
  under Settings). Finns en ny version visas **Update to x.y.z**. Appen laddar ner APK:n och
  öppnar Androids installation, du trycker *Uppdatera*. Första gången ber Android dig tillåta
  att SimpleCoding installerar appar. Inställningarna finns kvar (samma signeringsnyckel).
  v0.5.0 saknar funktionen, så den uppdateras en sista gång för hand från länken ovan.
- **Sync:** telefonen hämtar också chattar från VM:ens synkserver, alltså även chattar som bara
  körts lokalt på en dator. När datorn är offline är de skrivskyddade. Kräver en parkoppling
  gjord med v0.6.0 eller senare. Med en äldre visar appen *Pair again to see chats from your
  computers*.
- **Ta bort telefonens åtkomst:** ta bort raden som slutar med `simplecoding-phone-…` i VM:ens
  `~/.ssh/authorized_keys`. Nya rader slutar med datum, tid (UTC) och en kort kod, så att
  flera telefoner går att skilja åt. Telefonen känner också till daemonens token. Byt den om
  telefonen kommit bort.
- **Push-notiser** när appen inte körs, för chattar på VM:en, genom ditt eget
  Firebase-projekt. Se [docs/PUSH.md](docs/PUSH.md).

### Uppdatera

Datorappen söker vid start och var sjätte timme. Välj **Update to x.y.z** och sedan
**Restart to update**, eller slå på **Settings → Updates → Update automatically**.
Då laddas den nya versionen ner i bakgrunden. Appen väntar tills lokala agenter är
klara och du har lämnat fönstret orört i fem minuter eller gömt det. Appen väntar också om du har
text i ett inmatningsfält, en dialog öppen eller en väckning inom fem minuter. Programfilen måste ligga
i en mapp du kan skriva i.

På telefonen finns **Update VM to x.y.z** i inställningarna för den valda VM:en.
Samma knapp finns under **Settings → Edit VM** på datorn. VM:en väntar tills
chattarna är klara. Under väntan kan du välja **Cancel**. Anslutningen kommer
tillbaka när tjänsterna har startat om. Med **Update the VM automatically** söker
VM:en själv efter en ny version var sjätte timme. Båda automatiska valen är av
från början. Datorappen och VM:en kontrollerar nedladdningens SHA-256 före installation.

Har du en äldre daemon, vänta tills chattarna på VM:en är klara och välj
**Settings → Edit VM → Install or update on VM** på datorn en gång.
Uppdatering från telefonen kräver att VM-tjänsterna körs som systemd-användartjänster.

### Förkrav

Installera och logga in på de CLI:er du vill använda, på den maskin där agenterna
körs: `claude`, `codex`, `agy`.

### VM / Oracle-server

Det normala sättet: **Settings → Remote machines (VMs) → Add VM**, fyll i SSH-värd,
tryck **Test connection** och sedan **Install or update on VM**. Då installeras och
startas både daemonen och synkservern. En VM som redan är inställd för hand fortsätter fungera.
Appen öppnar SSH-tunneln själv, så inga portar behöver öppnas i Oracles brandvägg.

#### Manuellt (reservlösning)

Kolla arkitekturen med `uname -m` (`aarch64` = ARM, `x86_64` = x64). Hämta filen
på din dator och kopiera över den:

```sh
gh release download --repo isak3233/SimpleCoding -p 'simplecoding-vm-linux-arm64.tar.gz'
scp simplecoding-vm-linux-arm64.tar.gz user@din-server:
ssh user@din-server 'mkdir -p ~/simplecoding && tar -xzf simplecoding-vm-linux-arm64.tar.gz -C ~/simplecoding'
```

På servern, skapa en token och starta dataservern:

```sh
mkdir -p ~/.config/simplecoding
(umask 077; echo "token = \"$(openssl rand -hex 32)\"" > ~/.config/simplecoding/config.toml)
~/simplecoding/simplecoding-server    # lyssnar på 127.0.0.1:7878
```

Nå den från din dator via SSH-tunnel:

```sh
ssh -N -L 7878:127.0.0.1:7878 -L 7879:127.0.0.1:7879 user@din-server
curl http://127.0.0.1:7878/health
```

Daemonen startas likadant, med samma token i `~/.config/simplecoding/config.toml`:

```sh
~/simplecoding/simplecoding-daemon    # lyssnar på 127.0.0.1:7879
```

systemd-unit för att hålla den igång finns i [SPEC.md](SPEC.md#11-server-api-auth-och-deploy).

## Vad appen gör (v0.31.2)

Appens gränssnitt är på engelska. Kontrollerna nedan anges med sina riktiga namn.
Bara ikonknappar och riskabla val har en tooltip. Appen följer systemets
mörka/ljusa tema.

- **Chatta** med Claude Code, Codex eller Antigravity som ledare i en projektmapp.
  Flera verktygsanrop i rad samlas i en kompakt rad på både dator och Android som går
  att fälla ut vid behov (på datorn öppnar varje steg fortfarande med full indata, utdata och diff).
  Chatten öppnar längst ner, följer nya svar när du är längst ner och visar en pil-ner-knapp när du har skrollat upp.
  Historiken sparas lokalt i SQLite: Linux `~/.local/share/simplecoding`,
  Mac `~/Library/Application Support/simplecoding`, Windows `%APPDATA%\simplecoding`.
- **Projekt:** **Add project** (nere till vänster eller på startsidan) öppnar en dialog där du
  väljer *Where is the folder?* (den här datorn eller en VM). **Browse…** öppnar en
  native mappdialog lokalt, eller en inbyggd mappväljare över SSH för en VM. I den kan du även
  skapa en ny mapp (**New folder**). Du kan också klistra in sökvägen. Projektnamnet är mappens namn. **New chat** startar en chat i
  valt projekt.
- **Kortkommandon:** Ctrl/Cmd+N *New chat*, Ctrl/Cmd+K *Switch chats*, Ctrl/Cmd+, *Settings*,
  Enter skickar, Shift+Enter ny rad. **Stop** dödar ledaren och alla hjälpagenter.
- **Agent och modell** per chat: listan **Agent** byter ledare (den nya ledaren får historiken
  som text). Raden visar exakt vilken modell och effort chatten kör med. För Claude kan du följa den senaste
  versionen, t.ex. **Opus (latest)**, eller välja en viss version, t.ex. **Opus 5.5**.
  Codex hämtar listan från CLI:ns `models_cache.json` och Antigravity från `agy models`.
  Om det inte går visas en inbyggd lista. Med **Custom…** skriver du ett eget modell-id.
  Både agent och modell är låsta medan agenten kör.
- **Uppdaterade CLI:er:** appen och VM:ens daemon kör `claude update`, `codex update` och `agy update`
  strax efter start och sedan var sjätte timme, men bara när ingen agent kör. **Settings → Agents → Update** gör det direkt.
  Stäng av det med miljövariabeln `SIMPLECODING_NO_CLI_UPDATE=1`.
- **Full access (YOLO)** slås på per chat. Agenten får köra kommandon, ta bort filer och
  pusha utan godkännande. Först visas en bekräftelse (*Enable full access?*, med
  *Don’t ask again this session*) och en röd banderoll visas när det är på. **Turn off**
  i banderollen stänger av det.
- **Delegering:** ledaren får verktygen `delegate_to_claude`/`_codex`/`_antigravity`,
  `list_agents` och `get_task_result`. Appens egen binär körs som MCP-server
  (`simplecoding mcp`). Skrivande hjälpagenter i ett git-repo får ett eget worktree
  på grenen `simplecoding/<id>`. Uppgifterna syns som kort i chatten.
  Antigravity som *ledare* kan bara delegera om du en gång kört:
  `agy mcp add simplecoding <sökväg till simplecoding> mcp`
- **Settings → Agents:** visar för `claude`, `codex` och `agy` om de är installerade
  (version) eller saknas/inte inloggade, lokalt eller på en vald VM (*Run agents on*).
  - **Install** kör den officiella installationen: Claude
    `curl -fsSL https://claude.ai/install.sh | bash`, Antigravity
    `curl -fsSL https://antigravity.google/cli/install.sh | bash` (på Windows
    `irm …/install.ps1 | iex`) och Codex `npm i -g @openai/codex`. Codex kräver
    Node.js/npm; saknas de visas **Get Node.js and npm**.
  - **Log in** öppnar en terminal med inloggningskommandot (`claude auth login`,
    `codex login`, `agy login`; för en VM körs det via `ssh -t`). **Copy command**
    kopierar kommandot i stället. Inloggningen gör du själv i terminalen.
  - **Check again** läser om status.
- **Settings → Remote machines (VMs):** **Add VM** öppnar en dialog med
  - *Name* (projektens destination),
  - *SSH host*: skriv `user@host` eller välj ett alias ur `~/.ssh/config` i listan,
  - *Key file (optional)* med **Browse…** (annars används dina vanliga SSH-nycklar),
  - *Agent service port (on the VM)*, standard 7879,
  - **Sync chats through this VM** för synk via en enda vald VM,
  - **Test connection** (icke-interaktiv SSH-kontroll med 8 sekunders timeout, visar OK eller
    felmeddelandet),
  - **Install or update on VM** (se nedan) och **Save VM**.

  Befintliga VM:ar listas med **Edit** och **Remove** (tar bara bort anslutningen, inget på
  VM:en). VM-ändringar sparas direkt. Gamla inställningar (`namn ssh-värd [daemonport]`)
  migreras automatiskt. Appen öppnar själv en SSH-tunnel (`ssh -L`) och kopplar på igen efter omstart.
- **Installera på VM med ett klick:** På Linux hämtar **Install or update on VM** båda
  programmen från samma GitHub-release till `~/.local/bin`. Installationen återanvänder
  daemonens token eller skapar en ny och sparar VM:en i appen. Tjänsterna körs med
  `systemd --user` eller `nohup`. Synkservern lyssnar på `127.0.0.1:7878` och använder
  `~/.config/simplecoding/server.env` och `~/.local/share/simplecoding-server/sync.db`.
  Befintliga tjänstefiler och chattar behålls. VM:en behöver `curl` och `openssl`.
- **Let the phone use chats on this computer** är på som standard i Settings. Stäng av för
  att hindra parkopplade telefoner från att styra lokala chattar. Anslutningen går via
  VM:en med synk aktiverad, annars den första VM:en.
- **Allow Full access from the phone** är av som standard. Slå på i Settings om telefonen
  ska få starta chattar där agenten får köra kommandon och ändra filer utan godkännande.
- **Pair phone…** (Edit VM) kopplar Android-appen till VM:en, se *Android* ovan.
- **Sync:** Välj **Edit VM → Sync chats through this VM**. Installationen slår på synk
  om ingen annan VM är vald. Appen öppnar SSH-tunneln själv och synkar vid start, var
  femte minut, efter körningar och med **Sync now**. När appen är ansluten hämtar den
  även VM-chattar från telefonen eller andra datorer varje minut. Manuell URL och token
  under **Sync server** används för synk när ingen VM är vald.
- **Allow remote access** (chattens remote control): Claude startar `claude remote-control` för
  chattens mapp (kräver att du en gång kört `claude remote-control` i en terminal och
  svarat y). Codex och agy startar maskinens remote-control. Obs: appens egen chatt
  syns inte i telefonen. Telefonen kan starta och styra sessioner i samma mapp.
- **Projekt och chattar i sidopanelen:** projekten ligger under rubriker: **Local** först, sedan en
  rubrik per VM (i bokstavsordning). Inom en rubrik står projekten i bokstavsordning och flyttar sig inte
  när chattar skapas eller tas bort. Papperskorgen på ett projekt (syns när musen är över det)
  tar bort projektet och dess chattar ur appen efter en bekräftelse. Mappen rörs inte.
  Projektpilen fäller ihop chattarna och visar antalet. En ny, oanvänd chat tas bort när du lämnar den.
  På Windows har appen en egen fönsterram: titelraden är en del av appen, med knapparna uppe till höger.
  Arkivknappen på en chat döljer den. **Archived (n)** längst ned visar arkiverade chattar
  (gråa, med knapp för att återställa). En arkiverad chat återställs också när du skriver i den.
- **Effort** per chat (listan *Effort: …* i verktygsraden): Claude och Antigravity `--effort`,
  Codex `model_reasoning_effort` (Codex har `minimal … xhigh`, `max` blir `xhigh`).
- **Workflows** (listan *Workflow: …*): en kort Markdown-fil som säger hur agenten ska arbeta,
  t.ex. vilka hjälpagenter och modeller den ska använda. Standard-workflowet *Leader* låter
  Codex, sedan Antigravity och sist Claude Sonnet skriva koden; ledaren kodar bara själv när
  ingen av dem går att använda. Workflows kräver att VM:ens daemon är v0.4.0 eller nyare, annars
  ignoreras de tyst. Se [docs/WORKFLOWS.md](docs/WORKFLOWS.md).
- **Frågeflöde:** när agenten behöver beslut avslutar den svaret med ett `questions`-block.
  Appen visar frågorna en i taget med knappar (rekommenderat alternativ först), *Other answer…*,
  **Back** och **Use recommended** som svarar rekommenderat på alla. Svaren skickas automatiskt.
- **Kommandon** i chattfältet (skriv `/` för förslag): `/clear` (nollställ kontexten; äldre inlägg
  döljs), `/compact` (sammanfatta, nollställ och skicka med sammanfattningen), `/new`, `/archive`,
  `/model <id>`, `/effort <nivå>`, `/workflow <namn|none>`, `/agent <claude|codex|antigravity>`,
  `/side <anteckning>`, `/usage`, `/context`, `/queue` (`/queue clear`) och `/help`.
  Okända `/kommandon` skickas vidare till agenten (t.ex. Claude-skills).
- **Lägen** per chat: **Manual** frågar innan verktyg körs, **Plan** låter agenten läsa och skriva en
  plan som du godkänner innan något ändras, och **Auto** arbetar utan att fråga om filändringar.
  Codex saknar Plan.
- **Zooma chattexten** med Ctrl/Cmd och + eller -, eller Ctrl/Cmd och scrollhjulet. Ctrl/Cmd+0 återställer.
- **Kö:** medan agenten arbetar kan du skriva och trycka Enter (**Queue**). Meddelandena visas
  ovanför skrivfältet. Claude får dem mellan två arbetssteg, Codex och Antigravity när turen är
  klar. **Remove** tar bort ett meddelande.
  **Send now** skickar direkt till Claude under arbetet. För Codex och Antigravity stoppas
  arbetet och en ny tur startar med meddelandet i samma chatt. **Stop** och förbrukad kvot
  lämnar kön kvar. VM-kön finns på VM:en och fortsätter även med appen stängd. Datorn
  sköter kön för lokala chattar, även när du styr dem från telefonen.
- **Sidoagent** (fältet *Ask the side agent…* under chattfältet): fråga om projektet eller chatten
  medan huvudagenten arbetar, t.ex. varför ett visst alternativ valdes. Sidoagenten (samma
  leverantör som chatten, Claude med Sonnet) ser den senaste delen av konversationen, läser filer
  och git-historik och svarar själv. Frågor skickas aldrig till huvudagenten. Buggar skriver den
  i `FIXES.md` och idéer i `ROADMAP.md`. Det du vill ha gjort nu skickas till huvudagenten: Claude
  tar emot det under arbetet, Codex och Antigravity när pågående tur är klar.
- **Frågor till huvudagenten under arbetet:** Claude läser dem mellan två steg och ska svara innan
  den fortsätter. Ett långt kommando måste bli klart först.
- **Summarize** (uppe till höger i chatten): en snabb modell (Claude: Haiku) läser chattens
  senaste inlägg, verktygsanrop och hjälpagenter och sammanfattar under *Goal*, *Done*, *Now*,
  *Helper agents* och *Next / blocked*. Fungerar också medan agenten arbetar. Per chat.
- **Kopiera text:** markera över flera rader, listor och kodblock i ett inlägg och tryck Ctrl/Cmd+C.
  Ikonen uppe till höger kopierar hela inlägget och *Copy code* kopierar ett kodblock.
- **Chattar som pratar med varandra:** be agenten läsa eller skicka till en annan chatt, lokalt eller på
  en VM, åt båda hållen (`list_chats`, `read_chat`, `send_to_chat`), eller starta en ny chatt i ett annat
  projekt (`list_projects`, `create_chat`). En chatt utan **Full access** kan aldrig läsa eller skicka till
  en chatt med Full access; slå då på det för chatten som ska skicka. Chattar som skapas av en agent får
  alltid Full access av, aldrig ett friare körläge än anroparens pågående tur, högst 3 per tur, och kan inte
  själva skapa nya chattar. Chattar på en VM når datorns chattar bara när appen är igång och ansluten.
- **Hjälpagenter i sidopanelen:** när ledaren startar en annan agent (t.ex. med workflowet
  *Leader*) får chatten en pil i sidopanelen. Fäll ut den för att se varje hjälpagent
  (Codex, Claude, Antigravity) med status. Chattar med hjälpagenter som arbetar fälls ut av sig
  själva. Klicka på en hjälpagent för att öppna den som en vanlig chatt: du ser uppgiften, verktygen
  och svaren live och kan skriva till den.
- **Kontext och kvot** i sidfoten: *Context 45k / 1.0M (4%)* för chatten och kvoten för chattens
  agent (*5h 31% · Week 32%*). **Usage** (mätarikonen uppe till vänster, Ctrl/Cmd+U eller
  `/usage`) visar alla agenters kvotfönster för den valda datorn (lokalt eller VM) och tokens som
  körts via appen senaste 7 dagarna. Kvoterna läses utan att förbruka kvot: Claude och Codex
  direkt från leverantörernas egna (inofficiella) API:er med CLI:ernas inloggningar på den datorn,
  och Antigravity med `agy usage --json` (ett par sekunder). Appen förnyar aldrig token. Svarar ett
  API inte används `claude -p … /usage` och `codex app-server`, och sist `~/.codex/sessions`.
- **Continue when usage resets** (reglage i sidfoten och i telefonens chattinställningar, eller
  `/continue`): tar kvoten slut fortsätter chatten av sig själv när den återställs. Av från början.
- **Andra agenter i samma mapp:** när du öppnar en chat letar appen efter andra `claude`,
  `codex` eller `agy`-processer vars arbetsmapp är projektmappen (lokalt på Linux/macOS, och på
  VM:en via SSH) och visar en varning, t.ex. en interaktiv Claude i tmux. Inte på Windows.
- **Inloggningsstatus** frågar CLI:erna själva (`claude auth status`, `codex login status`,
  `agy login --status`), lokalt och på VM:en. Tidigare räckte det att en fil fanns, vilket gav fel
  svar för agy på Windows/macOS (token i nyckelringen) och för utloggade konton.
- **Snabbåtkomst:** global genväg (*Global shortcut*, standard Ctrl/Cmd+Shift+Space, ändras
  med **Record**), notiser när agenten ber om lov, när en plan är klar och när en körning är klar, tray-meny på Windows/macOS. Stänger du fönstret medan lokala agenter arbetar (eller har schemalagda väckningar) göms fönstret i stället för att avbryta dem, och appen avslutas av sig själv när arbetet är klart. Öppna appen igen (eller använd genvägen/tray-menyn) för att visa fönstret; bara en instans åt gången körs per datamapp. **Quit** i tray-menyn avslutar direkt.

## Godkänn verktyg på datorn och Android

När **Full access** är avstängt kan Claude be om lov direkt i chatten.
På datorn får du en avisering och på Android markeras chatten med **Needs approval**.
Öppna **Details** för att granska hela anropet och välj **Approve** eller **Deny**.
Det första svaret gäller på alla enheter. Utan svar nekas anropet efter 15 minuter.

**Always allow Bash in this chat** gäller alla framtida Bash-kommandon i just den
chatten, även efter omstart. Samma val finns för andra verktyg. Uppdatera även
VM-tjänsten om du använder telefonen eller kör på en VM. Godkännanden i appen
fungerar bara med Claude.

## Säkerhet

**Nåbart utifrån:** bara VM:ens SSH-port. Daemonen (7879) och synkservern (7878) lyssnar på
`127.0.0.1`, kräver en token och nås genom SSH-tunnel. Datorn öppnar inga portar; den ansluter
själv till VM:en. Den som har token kan köra agenter som din användare på VM:en.

**Telefonen på VM:en:** får starta chattar i valfri mapp, även med *Full access*, och godkänna
verktyg. Dess SSH-nyckel kan inte öppna ett skal eller nå andra portar.

**Telefonen (och VM:en) på datorn:** får läsa och skriva i lokala chattar, skapa chattar i
befintliga projekt, stoppa agenter och neka verktyg. Resten bestämmer du på datorn:

| Inställning på datorn | Standard | Behövs för att telefonen ska få |
|---|---|---|
| *Let the phone use chats on this computer* | på | använda lokala chattar alls |
| *Allow Full access from the phone* (`allow_phone_yolo`) | av | starta eller skriva i chattar med *Full access* |
| *Approve tools from the phone* (`allow_phone_approvals`) | **av (nytt)** | godkänna verktyg i lokala chattar |

Alla tre finns under **Settings → Phone access**. *Always allow* går bara att välja på
datorn för lokala chattar.

- **Sync** kan inte slå på *Full access*, byta mapp eller flytta en chat mellan dator och VM. På
  en ny dator kommer chattarna tillbaka med *Full access* av.
- **Synkade chattar från en annan dator** når telefonen inte genom den här datorn förrän du själv
  har skrivit i chatten, eller valt projektet för en ny chat, här. En chat som hör till den här
  datorn tar inte emot meddelanden via sync. Fortsätter du den på en annan dator syns de nya
  meddelandena bara där.
- **Främmande mappar:** har projektet egna Claude-inställningar (`.claude/settings.json`,
  `.claude/settings.local.json` eller `.mcp.json`) hoppar appen över dem, eftersom de kan köra
  program utan att fråga. Det gäller inte med *Full access*. Antigravity startar MCP-servrar från
  `.agents/` utan att fråga. Därför startar appen inte Antigravity som hjälpagent i ett sådant
  projekt förrän du litar på mappen. Öppna inte okända repon med Antigravity som huvudagent.
  Att du litar på en mapp sparas per dator eller VM. Telefonen kan aldrig ändra det för datorns
  mappar.
- ***Always allow*** gäller en chat i taget och kan nollställas, även medan agenten arbetar.
  Det gäller inte meddelanden från telefonen till datorns chattar, om inte *Approve tools from
  the phone* är på.
- **Borttappad telefon:** dess nyckel kan tas bort från VM:en utan att röra andra nycklar. Dess
  öppna anslutning stängs, liksom andra SSH-anslutningar utan terminal; datorn ansluter igen av
  sig själv. Telefonen har också sett token. Byts även den stoppas alla agenter på VM:en
  (även de som startats från datorn), eftersom den som haft token kan ha startat dem. Chattarna finns
  kvar och fortsätter när du skickar ett nytt meddelande. Andra telefoner och datorer måste kopplas på nytt.
- **I desktopappen:** betrodda mappar visas ovanför skrivfältet (**Trust this folder**) och kan
  tas bort i chattens verktygsrad (**Stop trusting this folder**); *Always allow* nollställs med
  **Reset** i samma rad; parkopplade telefoner hanteras under **Settings → Edit VM → Paired
  phones…** (**Remove** / **Remove and change token**).
  Token kan också bytas utan att någon telefon tas bort, med **Change token…** i samma dialog.
- **Hjälpagenter** håller sig till chattens projekt när *Full access* är av. De stoppas efter två
  timmar (`SIMPLECODING_TASK_TIMEOUT` i sekunder); arbetet finns kvar i deras worktree.
- **Filer:** datamappar och databaser kan bara läsas av din användare (Linux och macOS).

## Skärmdumpar

![Huvudvyn](docs/screenshots/main.png)

![Hjälpagenter i sidopanelen](docs/screenshots/helpers.png)

![En hjälpagent](docs/screenshots/agent.png)

![Summarize](docs/screenshots/summary.png)

![Frågeflöde](docs/screenshots/questions.png)

![Usage](docs/screenshots/usage.png)

![Kö, sidoagent och varning om en annan agent](docs/screenshots/presence-queue-side.png)

![Tomt läge](docs/screenshots/empty.png)

![Settings](docs/screenshots/settings.png)

![Add VM (ljust tema)](docs/screenshots/add-vm-light.png)

![Mörkt tema](docs/screenshots/dark.png)

## Bygga själv

Kräver [Rust](https://rustup.rs). På Linux även
`libfontconfig1-dev libxkbcommon-dev pkg-config`.

```sh
cargo run -p simplecoding     # appen
cargo test --workspace
```

Rendera UI:t till PNG utan skärm:

```sh
SIMPLECODING_SCREENSHOT=/tmp/shots cargo run -p simplecoding
```

Android-appen byggs på x86_64-Linux med Android SDK, NDK och JDK 17 (`ANDROID_HOME`,
`ANDROID_NDK_ROOT`, `JAVA_HOME`): `rustup target add aarch64-linux-android` och sedan
`android/build.sh release`. Cargo bygger det nativa biblioteket och Gradle-projektet i
`android/` paketerar en osignerad APK (`android/build.sh debug` ger en signerad för test).

## Ny release

```sh
git tag v0.1.1 && git push origin v0.1.1
```

GitHub Actions bygger Windows, Linux, VM och Android (ca 10 min). Mac är valfritt och byggs för hand
när släppet finns: `gh workflow run macos.yml -f tag=v0.1.1`. Utan det saknar släppet Mac-filer.
