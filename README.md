# SimpleCoding

SimpleCoding is an app (Rust + Slint) for running Claude Code, Codex and Antigravity
from one and the same chat window, locally or on a VM, on desktop and Android.

## Install

Download the file for your computer from the latest release:

| Computer | File |
|---|---|
| Windows | [simplecoding-windows-x64.exe](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-windows-x64.exe) |
| Mac (Apple Silicon) | [simplecoding-macos-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-arm64.tar.gz) |
| Mac (Intel) | [simplecoding-macos-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-macos-x64.tar.gz) |
| Linux (x64) | [simplecoding-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-linux-x64.tar.gz) |
| VM/server (x64) | [simplecoding-vm-linux-x64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-x64.tar.gz) |
| VM/server (ARM, e.g. Oracle Ampere) | [simplecoding-vm-linux-arm64.tar.gz](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-vm-linux-arm64.tar.gz) |
| Android (Pixel and other arm64 phones) | [simplecoding-android-arm64.apk](https://github.com/isak3233/SimpleCoding/releases/latest/download/simplecoding-android-arm64.apk) |

The binaries are not signed:

- **Windows:** SmartScreen → *More info* → *Run anyway*.
- **Mac:**
  ```sh
  tar -xzf simplecoding-macos-arm64.tar.gz
  xattr -d com.apple.quarantine simplecoding
  ./simplecoding
  ```
- **Linux:** `tar -xzf simplecoding-linux-x64.tar.gz && ./simplecoding`

### Android

- **Helper agents:** expand the chat in the list and tap a helper agent. It opens like a normal
  chat that you can read and write in. Those that are working are under *In progress*, those that
  are finished under *Done* (collapsed until you tap).
- **Delete:** long-press a chat (or use the menu in the chat) and choose **Delete**. The chat is
  removed on the VM, the computer and the phone. The app asks first, but not again within five seconds.
- **New chat** opens an empty chat right away, in the same folder and with the same agent, model and
  mode as last time. Tap the folder at the top to change location: the VM or a local project on a
  computer that is *Online*. Tap the row above the input field to change agent, model, effort, mode,
  workflow and *Full access*, also later in the chat. The phone
  sends the project's id and cannot enter a path of its own on the computer.
  Update the daemon and keep the desktop app open. Choose a chat under *computer name · Online*
  to see the history, send messages and follow the replies live. The agent runs on the computer
  with the chat's usual settings and permissions.
- **Requirements:** a VM with the SimpleCoding daemon v0.5.0 or newer (Settings → Sync & VMs → Edit →
  **Install or update on VM** in the desktop app). An older daemon gives no chat list. The folder
  picker requires the VM's daemon to be v0.7.0 or newer (**Install or update on VM**); with an older
  daemon you type the path yourself.
- **Install:** open the link above on the phone, download the APK and open it. Android
  asks whether you want to allow installation from the browser (*Install unknown apps*), answer yes.
  Play Protect may warn about an unknown developer: choose *Install anyway*. The APK is signed with
  the project's own key (not Google Play), SHA-256 fingerprint of the certificate:
  `54:1C:37:AB:17:31:B9:45:BD:6F:38:55:5F:BA:C5:E3:A8:9D:DC:AE:95:26:7C:80:D2:A9:1E:30:A4:B5:39:CA`.
- **Pair:** in the desktop app **Settings → Sync & VMs → Edit → Pair phone…**.
  The app creates a separate SSH key for the phone and adds it to the VM's `~/.ssh/authorized_keys`
  with `restrict,port-forwarding,command="/bin/false",permitopen="127.0.0.1:<port>"` and
  `permitlisten="127.0.0.1:1"`, so that the key can only reach the daemon and the sync server. Open SimpleCoding on the phone, tap **Scan QR code** and
  point the camera at the QR code from **Pair phone…** (the app asks for camera permission the first
  time). You can still paste the text instead (**Copy pairing text** on the
  computer). The code now starts with `SCPAIR2:` and is much shorter (QR 49×49 instead of
  105×105); codes from older desktop apps (`scpair1:`) still work. The code contains
  the key: do not share it.
- The VM's SSH port must be reachable from the phone (the same one as when you run `ssh` from the computer). No
  new ports are opened.
- **Usage** (the gauge in the chat list) shows the agents' quotas, when they reset and how many
  tokens have been used on the VM in the last seven days. The quotas are fetched directly from the provider
  without using up quota.
- **In the app:** chat list per project folder (all chats run through the daemon, also from
  the computer), the chat with replies that stream in and are shown formatted (headings, bold,
  bullet lists, numbered lists, quotes, code blocks), tool calls and **Stop**.
  **Queue** works in both VM chats and computer chats on Android. Tap **Queue** while
  the agent is working. Above the input field you can remove a message with **Remove** or
  send it right away with **Send now**. Claude includes it in the ongoing work. Codex and
  Antigravity interrupt the work and continue with the message in a new turn.
  The **side agent** is in the VM chat (the speech bubble button next to the message field): a note
  is written in `FIXES.md`/`ROADMAP.md` and forwarded automatically when needed, even if you
  close the app. Claude gets the message immediately, other agents when the turn is finished. The folder picker for the VM has recent projects, a folder tree
  with breadcrumbs, git marking, hidden folders, **New folder** and **Use this folder**. On both VM and computer you can
  choose a specific model version or **Custom model…** for your own
  model id. The list is fetched from the machine running the chat. With an older VM service a
  built-in list is shown. The host key is checked on every connection. The app reconnects by
  itself when the network comes back.
- **Update:** the app checks GitHub at startup and every six hours (and with **Check for updates**
  under Settings). If there is a new version, **Update to x.y.z** is shown. The app downloads the APK and
  opens Android's installer, you tap *Update*. The first time, Android asks you to allow
  SimpleCoding to install apps. The settings are kept (same signing key).
  v0.5.0 lacks this feature, so it is updated one last time by hand from the link above.
- **Sync:** the phone also fetches chats from the VM's sync server, that is, also chats that have only
  run locally on a computer. When the computer is offline they are read-only. Requires a pairing
  made with v0.6.0 or later. With an older one the app shows *Pair again to see chats from your
  computers*.
- **Remove the phone's access:** remove the line ending with `simplecoding-phone-…` in the VM's
  `~/.ssh/authorized_keys`. New lines end with date, time (UTC) and a short code, so that
  several phones can be told apart. The phone also knows the daemon's token. Change it if
  the phone has been lost.
- **Push notifications** when the app is not running, for chats on the VM, through your own
  Firebase project. See [docs/PUSH.md](docs/PUSH.md).

### Update

The desktop app checks at startup and every six hours. Choose **Update to x.y.z** and then
**Restart to update**, or turn on **Settings → System → Update automatically**.
The new version is then downloaded in the background. The app waits until local agents are
finished and you have left the window untouched for five minutes or hidden it. The app also waits if you have
text in an input field, a dialog open or a wake-up due within five minutes. The program file must be
in a folder you can write to.

On the phone there is **Update VM to x.y.z** in the settings for the selected VM.
The same button is under **Settings → Sync & VMs → Edit** on the computer. The VM waits until
the chats are finished. While it waits you can choose **Cancel**. The connection comes
back when the services have restarted. With **Update the VM automatically** the
VM itself checks for a new version every six hours. Both automatic options are off
to begin with. The desktop app and the VM check the download's SHA-256 before installing.

If you have an older daemon, wait until the chats on the VM are finished and choose
**Settings → Sync & VMs → Edit → Install or update on VM** on the computer once.
Updating from the phone requires the VM services to run as systemd user services.

### Prerequisites

Install and log in to the CLIs you want to use, on the machine where the agents
run: `claude`, `codex`, `agy`.

### VM / Oracle server

The normal way: **Settings → Sync & VMs → Add VM**, fill in the SSH host,
press **Test connection** and then **Install or update on VM**. Both the daemon and the sync server
are then installed and started. A VM that has already been set up by hand keeps working.
The app opens the SSH tunnel itself, so no ports need to be opened in Oracle's firewall.

#### Manually (fallback)

Check the architecture with `uname -m` (`aarch64` = ARM, `x86_64` = x64). Download the file
on your computer and copy it over:

```sh
gh release download --repo isak3233/SimpleCoding -p 'simplecoding-vm-linux-arm64.tar.gz'
scp simplecoding-vm-linux-arm64.tar.gz user@your-server:
ssh user@your-server 'mkdir -p ~/simplecoding && tar -xzf simplecoding-vm-linux-arm64.tar.gz -C ~/simplecoding'
```

On the server, create a token and start the data server:

```sh
mkdir -p ~/.config/simplecoding
(umask 077; echo "token = \"$(openssl rand -hex 32)\"" > ~/.config/simplecoding/config.toml)
~/simplecoding/simplecoding-server    # listens on 127.0.0.1:7878
```

Reach it from your computer through an SSH tunnel:

```sh
ssh -N -L 7878:127.0.0.1:7878 -L 7879:127.0.0.1:7879 user@your-server
curl http://127.0.0.1:7878/health
```

The daemon is started the same way, with the same token in `~/.config/simplecoding/config.toml`:

```sh
~/simplecoding/simplecoding-daemon    # listens on 127.0.0.1:7879
```

A systemd unit for keeping it running is in [SPEC.md](SPEC.md#11-server-api-auth-and-deploy).

## What the app does

The app's interface is in English. The controls below are given by their real names.
Only icon buttons and risky choices have a tooltip. The app follows the system's
dark/light theme.

### New in v0.35.0

- **Continue:** when there is nothing to send and the chat is idle, **Send** becomes **Continue**.
- **Providers:** **Settings → Agents** adds a provider with a select and **Add +**.
- **Agent rules:** view and edit the agents' `CLAUDE.md`, `AGENTS.md` and `GEMINI.md`, on desktop and phone, see [docs/RULES.md](docs/RULES.md).
- **Sender:** messages caused by an agent or by SimpleCoding show who sent them.
- **GitHub Actions:** a new tab in the right panel on desktop.
- **Git diff:** the improved tab in the right panel on desktop can show the whole file and has **Open file**.
- **Rust build cache:** **Clear…** under **Settings → System** clears it by hand; it is never cleared automatically.
- **Cheaper builds:** all agents get the same rules for cheap verification, see [docs/WORKFLOWS.md](docs/WORKFLOWS.md).

### Features

- **Chat** with Claude Code, Codex or Antigravity as leader in a project folder.
  Several tool calls in a row are gathered into a compact row on both desktop and Android that
  can be expanded when needed (on the computer each step still opens with full input, output and diff).
  The chat opens at the bottom, follows new replies when you are at the bottom and shows an arrow-down button when you have scrolled up.
  The history is saved locally in SQLite: Linux `~/.local/share/simplecoding`,
  Mac `~/Library/Application Support/simplecoding`, Windows `%APPDATA%\simplecoding`.
- **Projects:** **Add project** (bottom left or on the start page) opens a dialog where you
  choose *Where is the folder?* (this computer or a VM). **Browse…** opens a
  native folder dialog locally, or a built-in folder picker over SSH for a VM. In it you can also
  create a new folder (**New folder**). You can also paste the path. The project name is the folder's name. **New chat** starts a chat in the
  selected project.
- **Settings** (desktop) has a menu of categories; in a narrow window the menu is above the content.
  **Save** and **Cancel** apply to all categories, so unsaved changes are kept when you switch.
  - **Agents:** agents and accounts, the default agent for new chats, workflows and agent rules.
  - **Appearance:** theme (*System*, *Light* or *Dark*), previewed right away and kept with **Save**.
  - **Voice:** the language for voice input. *Automatic* gives the fastest live text; *Swedish* is more
    accurate for Swedish speech, but the text comes a few seconds later; *English* is for English
    speech only. The download size and the state of the speech model are shown, with **Retry** if
    the download failed. A newly chosen model is downloaded only after **Save**.
  - **Notifications**, **Phone** (phone access and what the phone may do), **Sync & VMs**,
    **Shortcuts** and **System** (updates and the Rust build cache).
- **Keyboard shortcuts:** Ctrl/Cmd+N *New chat*, Ctrl/Cmd+K *Switch chats*, Ctrl/Cmd+, *Settings*,
  Enter sends, Shift+Enter new line. In the message field Ctrl/Cmd+V pastes text, or attaches the
  copied image if there is no text, and Ctrl/Cmd+Shift+V attaches the copied image also when text
  was copied with it. **Stop** kills the leader and all helper agents.
- **The chat view:** the choices for a chat are in one row under the message field: attach
  images (paperclip; you can also paste with Ctrl/Cmd+V or drop image files on the window),
  voice input and the workflow on the left; mode, agent (with account), model and effort on the
  right, next to **Send**. In a narrow window some of them show only an icon. The top of the chat
  has the **GitHub** button (changed files, diff, branch and GitHub Actions) and a **⋯** menu with
  Roadmap, Fixes, Agent rules, *Full access*, *Allow remote access*, *Continue when usage resets*,
  archive and delete.
- **Agent and model** per chat: the **Agent** list changes leader (the new leader gets the history
  as text). The row shows exactly which model and effort the chat runs with. For Claude you can follow the latest
  version, e.g. **Opus (latest)**, or choose a specific version, e.g. **Opus 5.5**.
  Codex fetches the list from the CLI's `models_cache.json` and Antigravity from `agy models`.
  If that does not work, a built-in list is shown. With **Custom…** you type your own model id.
  Both agent and model are locked while the agent is running.
- **Updated CLIs:** the app and the VM's daemon run `claude update`, `codex update` and `agy update`
  shortly after startup and then every six hours, but only when no agent is running. **Settings → Agents → Update** does it right away.
  Turn it off with the environment variable `SIMPLECODING_NO_CLI_UPDATE=1`.
- **Full access (YOLO)** is turned on per chat. The agent may run commands, delete files and
  push without approval. It is in the chat's **⋯** menu. First a confirmation is shown (*Enable full access?*, with
  *Don’t ask again this session*) and a red banner is shown when it is on. **Turn off**
  in the banner turns it off.
- **Delegation:** the leader gets the tools `delegate_to_claude`/`_codex`/`_antigravity`,
  `list_agents` and `get_task_result`. The app's own binary runs as the MCP server
  (`simplecoding mcp`). Writing helper agents in a git repo get their own worktree
  on the branch `simplecoding/<id>`. The tasks appear as cards in the chat.
  Antigravity as *leader* can only delegate if you have once run:
  `agy mcp add simplecoding <path to simplecoding> mcp`
- **Settings → Agents:** shows for `claude`, `codex` and `agy` whether they are installed
  (version) or missing/not logged in, locally or on a selected VM (*Run agents on*).
  - **Install** runs the official installation: Claude
    `curl -fsSL https://claude.ai/install.sh | bash`, Antigravity
    `curl -fsSL https://antigravity.google/cli/install.sh | bash` (on Windows
    `irm …/install.ps1 | iex`) and Codex `npm i -g @openai/codex`. Codex requires
    Node.js/npm; if they are missing, **Get Node.js and npm** is shown.
  - **Log in** opens a terminal with the login command (`claude auth login`,
    `codex login`, `agy login`; for a VM it is run through `ssh -t`). **Copy command**
    copies the command instead. You do the login yourself in the terminal.
  - **Check again** reads the status again.
- **Settings → Sync & VMs:** under *Remote machines (VMs)*, **Add VM** opens a dialog with
  - *Name* (the projects' destination),
  - *SSH host*: type `user@host` or choose an alias from `~/.ssh/config` in the list,
  - *Key file (optional)* with **Browse…** (otherwise your usual SSH keys are used),
  - *Agent service port (on the VM)*, default 7879,
  - **Sync chats through this VM** for sync through a single selected VM,
  - **Test connection** (non-interactive SSH check with an 8 second timeout, shows OK or
    the error message),
  - **Install or update on VM** (see below) and **Save VM**.

  Existing VMs are listed with **Edit** and **Remove** (only removes the connection, nothing on
  the VM). VM changes are saved immediately. Old settings (`name ssh-host [daemonport]`)
  are migrated automatically. The app itself opens an SSH tunnel (`ssh -L`) and reconnects after a restart.
- **Install on a VM with one click:** On Linux **Install or update on VM** fetches both
  programs from the same GitHub release to `~/.local/bin`. The installation reuses
  the daemon's token or creates a new one and saves the VM in the app. The services run with
  `systemd --user` or `nohup`. The sync server listens on `127.0.0.1:7878` and uses
  `~/.config/simplecoding/server.env` and `~/.local/share/simplecoding-server/sync.db`.
  Existing service files and chats are kept. The VM needs `curl` and `openssl`.
- **Let the phone use chats on this computer** is on by default in **Settings → Phone**. Turn it off to
  prevent paired phones from controlling local chats. The connection goes through
  the VM with sync enabled, otherwise the first VM.
- **Allow Full access from the phone** is off by default. Turn it on in **Settings → Phone** if the phone
  should be allowed to start chats where the agent may run commands and change files without approval.
- **Pair phone…** (Edit VM) connects the Android app to the VM, see *Android* above.
- **Sync:** Choose **Edit VM → Sync chats through this VM**. The installation turns on sync
  if no other VM is selected. The app opens the SSH tunnel itself and syncs at startup, every
  five minutes, after runs and with **Sync now** (**Settings → Sync & VMs**). When the app is connected it
  also fetches VM chats from the phone or other computers every minute. Manual URL and token
  under **Sync server** are used for sync when no VM is selected.
- **Allow remote access** (the chat's remote control, in the chat's **⋯** menu): Claude starts `claude remote-control` for
  the chat's folder (requires that you have once run `claude remote-control` in a terminal and
  answered y). Codex and agy start the machine's remote-control. Note: the app's own chat
  does not show up on the phone. The phone can start and control sessions in the same folder.
- **Projects and chats in the sidebar:** the projects are under headings: **Local** first, then one
  heading per VM (alphabetically). Within a heading the projects are in alphabetical order and do not move
  when chats are created or removed. The trash can on a project (visible when the mouse is over it)
  removes the project and its chats from the app after a confirmation. The folder is not touched.
  The project arrow collapses the chats and shows the count. A new, unused chat is removed when you leave it.
  On Windows the app has its own window frame: the title bar is part of the app, with the buttons at the top right.
  The archive button on a chat hides it. **Archived (n)** at the bottom shows archived chats
  (grey, with a button to restore). An archived chat is also restored when you write in it.
- **Effort** per chat (the *Effort: …* list under the message field): Claude and Antigravity `--effort`,
  Codex `model_reasoning_effort` (Codex has `minimal … xhigh`, `max` becomes `xhigh`).
- **Workflows** (the *Workflow: …* list): a short Markdown file that says how the agent should work,
  e.g. which helper agents and models it should use. The default workflow *Leader* has
  Codex, then Antigravity and last Claude Sonnet write the code; the leader only codes itself when
  none of them can be used. Workflows require the VM's daemon to be v0.4.0 or newer, otherwise
  they are silently ignored. See [docs/WORKFLOWS.md](docs/WORKFLOWS.md).
- **Question flow:** when the agent needs decisions it ends its reply with a `questions` block.
  The app shows the questions one at a time with buttons (recommended option first), *Other answer…*,
  **Back** and **Use recommended**, which answers all of them with the recommended option. The answers are sent automatically.
- **Commands** in the chat field (type `/` for suggestions): `/clear` (reset the context; older posts
  are hidden), `/compact` (summarize, reset and send along the summary), `/new`, `/archive`,
  `/model <id>`, `/effort <level>`, `/workflow <name|none>`, `/agent <claude|codex|antigravity>`,
  `/side <note>`, `/usage`, `/context`, `/queue` (`/queue clear`) and `/help`.
  Unknown `/commands` are passed on to the agent (e.g. Claude skills).
- **Modes** per chat: **Manual** asks before tools are run, **Plan** lets the agent read and write a
  plan that you approve before anything is changed, and **Auto** works without asking about file changes.
  Codex has no Plan.
- **Zoom the chat text** with Ctrl/Cmd and + or -, or Ctrl/Cmd and the scroll wheel. Ctrl/Cmd+0 resets.
- **Queue:** while the agent is working you can type and press Enter (**Queue**). The messages are shown
  above the input field. Claude gets them between two steps, Codex and Antigravity when the turn is
  finished. **Remove** removes a message.
  **Send now** sends directly to Claude during the work. For Codex and Antigravity the work is
  stopped and a new turn starts with the message in the same chat. **Stop** and a used-up quota
  leave the queue in place. The VM queue is on the VM and continues even with the app closed. The computer
  handles the queue for local chats, also when you control them from the phone.
- **Side agent** (the *Ask the side agent…* field below the chat field): ask about the project or the chat
  while the main agent is working, e.g. why a certain option was chosen. The side agent (same
  provider as the chat, Claude with Sonnet) sees the latest part of the conversation, reads files
  and git history and answers itself. Questions are never sent to the main agent. Bugs it writes
  in `FIXES.md` and ideas in `ROADMAP.md`. What you want done now is sent to the main agent: Claude
  receives it during the work, Codex and Antigravity when the current turn is finished.
- **Questions to the main agent during the work:** Claude reads them between two steps and should answer before
  it continues. A long command has to finish first.
- **Select and copy** (desktop): drag anywhere in the chat, up or down, through paragraphs, lists,
  tables, code blocks and several posts; the chat scrolls when the pointer is near its top or bottom.
  Typing or pasting while the chat has the focus goes to the message field.
  Ctrl/Cmd+C copies the selection, with tables as markdown tables, and Ctrl/Cmd+A selects the whole
  chat, earlier posts that are not shown included. A selection within one table cell is that text;
  one that leaves the cell takes whole rows. Double click selects a word, triple click a line,
  Shift+click extends. What is folded away is not copied. The icon at the top right copies the whole
  post and *Copy code* copies a code block.
- **Chats that talk to each other:** ask the agent to read or send to another chat, locally or on
  a VM, in both directions (`list_chats`, `read_chat`, `send_to_chat`), or to start a new chat in another
  project (`list_projects`, `create_chat`). A chat without **Full access** can never read or send to
  a chat with Full access; in that case turn it on for the chat that is going to send. Chats created by an agent
  always get Full access off, never a freer run mode than the caller's current turn, at most 3 per turn, and cannot
  create new chats themselves. Chats on a VM only reach the computer's chats when the app is running and connected.
- **Helper agents in the sidebar:** when the leader starts another agent (e.g. with the
  *Leader* workflow) the chat gets an arrow in the sidebar. Expand it to see each helper agent
  (Codex, Claude, Antigravity) with status. Chats with working helper agents expand by
  themselves. Click a helper agent to open it as a normal chat: you see the task, the tools
  and the replies live and can write to it.
- **Context and quota** under the message field: *Context 45k / 1.0M (4%)* for the chat, and two bars,
  **5 h** and **Week**, showing how much is left for the chat's agent. They change colour when
  it runs low; hover for the exact figure and reset time, click to open Usage. **Usage** (the gauge icon at the top left, Ctrl/Cmd+U or
  `/usage`) shows all agents' quota windows for the selected computer (local or VM) and tokens
  run through the app in the last 7 days. The quotas are read without using up quota: Claude and Codex
  directly from the providers' own (unofficial) APIs with the CLIs' logins on that computer,
  and Antigravity with `agy usage --json` (a couple of seconds). The app never renews tokens. If an
  API does not respond, `claude -p … /usage` and `codex app-server` are used, and last `~/.codex/sessions`.
- **Continue when usage resets** (in the chat's **⋯** menu and in the phone's chat settings, or
  `/continue`): if the quota runs out, the chat continues by itself when it resets. Off to begin with.
- **Other agents in the same folder:** when you open a chat the app looks for other `claude`,
  `codex` or `agy` processes whose working directory is the project folder (locally on Linux/macOS, and on
  the VM over SSH) and shows a warning, e.g. an interactive Claude in tmux. Not on Windows.
- **Login status** asks the CLIs themselves (`claude auth status`, `codex login status`,
  `agy login --status`), locally and on the VM. Previously it was enough that a file existed, which gave the wrong
  answer for agy on Windows/macOS (token in the keyring) and for logged-out accounts.
- **Quick access:** global shortcut (*Global shortcut*, default Ctrl/Cmd+Shift+Space, changed
  with **Record**), notifications when the agent asks for permission, when a plan is ready and when a run is finished, tray menu on Windows/macOS. If you close the window while local agents are working (or have scheduled wake-ups), the window is hidden instead of cancelling them, and the app quits by itself when the work is done. Open the app again (or use the shortcut/tray menu) to show the window; only one instance at a time runs per data folder. **Quit** in the tray menu quits immediately.

## Approve tools on the computer and Android

When **Full access** is off, Claude can ask for permission directly in the chat.
On the computer you get a notification and on Android the chat is marked **Needs approval**.
Open **Details** to review the whole call and choose **Approve** or **Deny**.
The first answer counts on all devices. Without an answer the call is denied after 15 minutes.

**Always allow Bash in this chat** applies to all future Bash commands in that particular
chat, also after a restart. The same option exists for other tools. Also update
the VM service if you use the phone or run on a VM. Approvals in the app
only work with Claude.

## Security

**Reachable from outside:** only the VM's SSH port. The daemon (7879) and the sync server (7878) listen on
`127.0.0.1`, require a token and are reached through an SSH tunnel. The computer opens no ports; it
connects to the VM itself. Whoever has the token can run agents as your user on the VM.

**The phone on the VM:** may start chats in any folder, also with *Full access*, and approve
tools. Its SSH key cannot open a shell or reach other ports.

**The phone (and the VM) on the computer:** may read and write in local chats, create chats in
existing projects, stop agents and deny tools. The rest you decide on the computer:

| Setting on the computer | Default | Needed for the phone to |
|---|---|---|
| *Let the phone use chats on this computer* | on | use local chats at all |
| *Allow Full access from the phone* (`allow_phone_yolo`) | off | start or write in chats with *Full access* |
| *Approve tools from the phone* (`allow_phone_approvals`) | **off (new)** | approve tools in local chats |

All three are under **Settings → Phone**. *Always allow* can only be chosen on
the computer for local chats.

- **Sync** cannot turn on *Full access*, change folder or move a chat between computer and VM. On
  a new computer the chats come back with *Full access* off.
- **Synced chats from another computer** are not reached by the phone through this computer until you yourself
  have written in the chat, or chosen the project for a new chat, here. A chat that belongs to this
  computer does not accept messages through sync. If you continue it on another computer, the new
  messages are only visible there.
- **Foreign folders:** if the project has its own Claude settings (`.claude/settings.json`,
  `.claude/settings.local.json` or `.mcp.json`) the app skips them, since they can run
  programs without asking. This does not apply with *Full access*. Antigravity starts MCP servers from
  `.agents/` without asking. The app therefore does not start Antigravity as a helper agent in such a
  project until you trust the folder. Do not open unknown repos with Antigravity as the main agent.
  That you trust a folder is saved per computer or VM. The phone can never change it for the computer's
  folders.
- ***Always allow*** applies to one chat at a time and can be reset, even while the agent is working.
  It does not apply to messages from the phone to the computer's chats unless *Approve tools from
  the phone* is on.
- **Lost phone:** its key can be removed from the VM without touching other keys. Its
  open connection is closed, as are other SSH connections without a terminal; the computer reconnects by
  itself. The phone has also seen the token. If that is changed too, all agents on the VM are stopped
  (also those started from the computer), since whoever had the token may have started them. The chats
  remain and continue when you send a new message. Other phones and computers have to be connected again.
- **In the desktop app:** trusted folders are shown above the input field (**Trust this folder**) and can
  be removed in the chat's **⋯** menu (**Stop trusting this folder**); *Always allow* is reset with
  **Reset always allowed tools** in the same menu; paired phones are managed under **Settings → Sync & VMs → Edit → Paired
  phones…** (**Remove** / **Remove and change token**).
  The token can also be changed without removing any phone, with **Change token…** in the same dialog.
- **Helper agents** stick to the chat's project when *Full access* is off. They are stopped after two
  hours (`SIMPLECODING_TASK_TIMEOUT` in seconds); the work remains in their worktree.
- **Files:** data folders and databases can only be read by your user (Linux and macOS).

## Screenshots

![The main view](docs/screenshots/main.png)

![Helper agents in the sidebar](docs/screenshots/helpers.png)

![A helper agent](docs/screenshots/agent.png)

![Question flow](docs/screenshots/questions.png)

![Usage](docs/screenshots/usage.png)

![Queue, side agent and warning about another agent](docs/screenshots/presence-queue-side.png)

![Empty state](docs/screenshots/empty.png)

![Settings](docs/screenshots/settings.png)

![Voice settings](docs/screenshots/settings-voice.png)

![Add VM (light theme)](docs/screenshots/add-vm-light.png)

![Dark theme](docs/screenshots/dark.png)

## Build it yourself

Requires [Rust](https://rustup.rs). On Linux also
`libfontconfig1-dev libxkbcommon-dev pkg-config`.

```sh
cargo run -p simplecoding     # the app
cargo test --workspace
```

Render the UI to PNG without a screen:

```sh
SIMPLECODING_SCREENSHOT=/tmp/shots cargo run -p simplecoding
```

The Android app is built on x86_64 Linux with the Android SDK, NDK and JDK 17 (`ANDROID_HOME`,
`ANDROID_NDK_ROOT`, `JAVA_HOME`): `rustup target add aarch64-linux-android` and then
`android/build.sh release`. Cargo builds the native library and the Gradle project in
`android/` packages an unsigned APK (`android/build.sh debug` gives a signed one for testing).

## New release

```sh
git tag v0.1.1 && git push origin v0.1.1
```

GitHub Actions builds Windows, Linux, VM and Android (about 10 min). Mac is optional and is built by hand
once the release exists: `gh workflow run macos.yml -f tag=v0.1.1`. Without that the release has no Mac files.

## License

SimpleCoding is released under the [MIT License](LICENSE). The bundled renderer in
`vendor/i-slint-renderer-software` is from Slint and keeps its own license (GPL-3.0-only OR
Slint Royalty-free 2.0 OR Slint Software 3.0), see [vendor/README.md](vendor/README.md).

Made with [Slint](https://slint.dev).
