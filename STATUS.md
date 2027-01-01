# SimpleCoding v0.36.2: answer questions on the phone, working desktop menus, cleaner phone chat

Last updated 2027-01-01.
- **Questions (phone):** an agent's questions are a card above the message field: one at a time, several choices, an own answer, Back and "Use recommended". The raw block is never shown. The logic is shared in `sc_core::questions`.
- **Menus (desktop):** the pickers under the message field and every row of the **⋯** menu work again (broken since v0.36.0). A handler inside a `PopupWindow` must make a single call to a function outside it, because nothing after `close()` runs.
- **Chat view (phone):** camera, microphone and an arrow for Send are inside the message field on a row of their own; Roadmap, Fixes, Git branch, Side agent, Archive and Delete are in the panel under **⋮**.
- **Roadmap and Fixes (phone):** the sheet is as tall as its list needs.
- **Quota per account (phone):** stored per agent and account, and a message from the phone keeps the chat on its account. Needs the new version on both the phone and the VM.

Known: an old phone with a new daemon still moves an account chat to the usual login, the phone's side agent runs on the usual login, and an extra account's quota shows once a turn has reported it.
Verified: workspace tests on Windows (only the known Windows failures) and Linux, real clicks in headless windows, screenshots. Not verified: a real phone (keyboard, paste, voice).

---

# SimpleCoding v0.36.1: quota of extra accounts on a VM

Last updated 2027-01-01.
- **VM:** "Continue when usage resets" reads the quota of the account the chat runs on, and an extra account's limits are no longer remembered as the default login's.
- Known: the phone stores quota per provider, so an extra account's quota can show on other chats on the same VM until the next reading.

---

# SimpleCoding v0.36.0: cleaner chat, Settings tabs, agent quota, voice languages, selection across the chat

Last updated 2027-01-01.
- **Chat view (desktop):** the pickers are under the message field; rarely used choices are in the **⋯** menu; the branch picker is in the panel now called **GitHub**; one attach button and Ctrl+V for images; two quota bars. Summarize is removed on desktop and phone.
- **Projects page (desktop):** a card grid, quota per agent and account, most used agents (turns and helper runs) and a centred Roadmap/Fixes column. Extra accounts have their own saved quota.
- **Settings (desktop):** eight tabs, one Save/Cancel for all, and long texts wrap instead of pushing buttons out of view.
- **Voice:** the model is downloaded in the background. Automatic uses Parakeet v3 (cannot be locked to a language), Swedish KB-Whisper small and English Whisper small.en. The phone passes its language choice to Android.
- **Selection (desktop):** drag and copy across blocks, tables and messages. Uses Slint's internal API, so `i-slint-core` is pinned to Slint's version and must be bumped with it.
- **Detected helpers:** processes started by SimpleCoding's own MCP server are no longer shown as helpers.

Verified: workspace tests on Windows (only the 5 known Windows failures) and Linux, the Android build, screenshots, a separate code review. Not verified: a real window, microphone, clipboard image or phone, and running on a Mac.

---

# SimpleCoding v0.35.0: Continue button, agent rules, GitHub Actions, better diff and message senders

Last updated 2026-12-31.
- **Providers in Settings:** the "+ Add <provider>" buttons are gone. On the first start ever only the provider select, a name field and **Add +** are shown. The list no longer disappears during **Update** (`agents::refresh` used to empty it before each check).
- **Continue:** with nothing to send, no running agent and no helpers to wait for, **Send** becomes **Continue** (desktop and mobile).
- **Agent rules:** `CLAUDE.md`, `AGENTS.md` and `GEMINI.md` can be read, created, edited and deleted on desktop and phone, for the computer and the VM. Global files sync both ways; on a conflict the computer's text is used and the VM's is saved under *Kept copies*. See `docs/RULES.md`.
- **Senders:** messages caused by an agent, a helper or SimpleCoding itself show who sent them, stored as data in `sc_core::sender`. Helper chats saved before this version can still show "You".
- **GitHub Actions (desktop):** a tab next to Git diff with runs, jobs, steps and the log of a failed step, read with `gh`.
- **Git diff (desktop):** uncommitted and untracked files, line numbers, **Whole file** and **Open file**. Files that could run are shown in the file manager instead.
- **Faster builds for agents:** shared build rules for all agents, less debug info and one shared Rust target folder per repository for helper worktrees. The cache is never cleared automatically; **Settings → Clear Rust build cache** does it by hand.
- **Repository:** MIT license and English documentation.

Not verified by hand: a real phone, a real VM and clicking through the new views in a real window.

---

# SimpleCoding v0.34.0: removable providers, AI screenshots, streaming voice, Auto default and project overview

Last updated 2026-12-30. (Delegation MCP tools were missing in this session.)
- **Removable providers (`FIXES.md`):** new `disabled_providers` in `sc_core::config::Config`; users can remove providers they do not use (e.g. Codex/Antigravity) in *Settings → Agents* (so that at least one always remains) and re-enable them via `+ Add <Provider>` in the same provider picker in the chat toolbar or in *Settings*. Disabled providers are skipped by `usage`, automatic CLI updating, `relay::capabilities` and the MCP server's `list_agents`/`delegate_to_*` (`SIMPLECODING_DISABLED_PROVIDERS`).
- **AI screenshots in the chat (`ROADMAP.md`):** `AgentEvent::Image`, `HistoryItem.images`, `BridgeOp::SendImage`, the MCP tool `send_image` and automatic extraction of local Markdown image references (`![caption](path)`) on both desktop and daemon (incl. a 16 MB WebSocket limit in the daemon). Larger clickable screenshots and a full-screen lightbox on desktop and mobile, with cached thumbnails (`thumb_cache`).
- **Streaming voice input (`ROADMAP.md`):** removed `Win+H` completely on desktop and built in `sherpa-onnx` (`v2.0.4`, static linking without CMake/Clang) with NVIDIA Parakeet TDT 0.6B v3 INT8 (Swedish & English, automatic download via `curl` + `bzip2-rs`/`tar` the first time). Constant-time pipeline (`StreamingSession`) with 100 ms PCM capture, adaptive RMS VAD, 200 ms pre-roll, 800 ms pause commit that keeps listening, 250 ms partial decoding and LocalAgreement window limiting at 10 s. On Android: continuous `SpeechRecognizer` with `takeVoiceCommitted()` + `takeVoicePartial()` and automatic restart after pauses until the user stops.
- **Auto as default mode (`ROADMAP.md`):** `Session::new` and the mobile `Choice::default()` now start new chats in `RunMode::Auto`. `RunMode::default()`, unknown values, the SQLite default and the phone/approval blocks remain `Manual`, and helper agents only inherit `Auto` if the parent runs in `Auto`.
- **Start page with project overview (`ROADMAP.md`):** new *Projects* view (opens at startup and via a button at the top of the sidebar) that lists all local and VM projects with open/done items and progress bars for `ROADMAP.md` and `FIXES.md`. Clicking a project opens its checklists directly with interactive checkboxes that save and update the overview counters immediately.
Tested locally on Windows (after updating `sc-store::sync::tests::two_computers_end_up_with_the_same_history` for the safeguard that synced chats are forced to `Manual` and `simplecoding-mobile::compose::tests::a_new_chat_is_local_until_the_first_message_and_remembers_the_choices` for `"Default · Auto"`): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` (and a rerun `clippy` for `sc-store` and `simplecoding-mobile`) and workspace tests: **523 passed, 8 ignored, 5 known pre-existing Windows host tests** (`sc-adapters`: `project::tests::finds_every_file_that_claude_would_load`, `sc-core`: `pairing::tests::qr_size`, `simplecoding-daemon`: `tests::vm_model_catalog`, `simplecoding-mobile`: `folders::tests::hidden_filter_and_git_badge` and `folders::tests::single_child_only`).
Not verified from the CLI: physical microphone, real Android phone, real VM/SSH daemon, manual side-by-side comparison with the Claude app for voice input, and a real download of the 665 MB model over the network in the app.

---

# SimpleCoding v0.33.0: fixes, checkboxes, thumbnails, live voice, git view, links and multiple AI accounts

Last updated 2026-12-29.
- **Roadmap & Fixes (desktop & mobile):** fixed `ComputerNotesRead`/`ComputerNotesWrite` in the daemon's relay so that computer chats no longer get stuck on *Loading…*, added offline/timeout handling (10 s) and reconnection on mobile, and interactive checkboxes (`- [ ]` / `- [x]`) that save and sync directly.
- **Copying & helper agents:** merged continuous bullet lists with single line breaks in the desktop chat (`document()`), added a *Copy list* button in Roadmap/Fixes and a copy button on mobile bubbles; added detection of terminal-started `claude`/`codex`/`agy` processes under the leader (locally and in the daemon) and a clearer `LEADER` workflow.
- **Icons, drag-and-drop & thumbnails:** moved the microphone button into the text field with a microphone icon and changed the image button to an icon (desktop & mobile), added drag-and-drop of image files (desktop) and thumbnails both in the input and in sent messages (desktop & Android).
- **Live voice input:** built-in `SpeechRecognizer` with `EXTRA_PARTIAL_RESULTS` on Android (`RECORD_AUDIO` + `<queries>`), real-time PCM recording (`waveIn*`/pipe) with continuous partial transcription for local Whisper/STT on desktop and a delayed `Win+H` focus fix on Windows.
- **Git branch & diff panel:** shared `sc_adapters::git` module, branch picker in the chat (desktop & mobile) with support for local, VM and computer-relayed chats, and a collapsible right panel for changed files and diff against `main`/`master`/`HEAD` on desktop.
- **Clickable links & file badges:** automatic linking of web addresses and clickable `http`/`https`/`mailto` and local `file://` links on all `StyledText` surfaces (desktop & mobile); file references that cannot be opened are shown as a bold monospace badge instead of dead blue links.
- **Multiple AI subscriptions & logout:** support for extra accounts per provider and target in `Settings → Agents` (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, isolated `HOME`/XDG for `agy` with a warning about the shared OS keyring), *Log out* (`claude auth logout`/`codex logout`/`agy logout`), *Remove* and a dynamic account picker in the chat toolbar.
Tested with `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and workspace tests (the same 5 known Windows host tests as in earlier versions). Not verified on a physical Android phone, a real VM or a shared Windows keyring with two Google accounts. On the VM, daemon v0.33.0 is recommended for notes writing, git branch/diff and account switching.

---

# SimpleCoding v0.32.1: Android UUID feature and Linux test fixes

Last updated 2026-12-28. Code and review: Antigravity (Orchestrator Neon).
- **Android build:** added the `v5` feature for `uuid` in `Cargo.toml` so that `sc-core::standalone_project_id` (`Uuid::new_v5`) compiles on `aarch64-linux-android` without help from other crates' feature unification.
- **Linux/Unix tests:** added `images`/`attachments` in `#[cfg(unix)]` test literals in `sc-adapters`, `simplecoding-daemon` and `simplecoding`.
Tested against GitHub Actions `CI` and `Release` for all platforms incl. the Android APK.

---

# SimpleCoding v0.32.0: images, voice input, standalone chats and synced Roadmap/Fixes

Last updated 2026-12-28. Code and review: Antigravity (Orchestrator Neon).
- **Image upload (computer & mobile):** choose images (`Image`/`Img`) or paste from the clipboard (`Paste` on the computer) and send up to 4 images per message (also image-only and queued) to Claude, Codex (`--image=`) and Antigravity (`--add-dir=`).
- **Speech-to-text:** `Mic`/`Stop mic` button on the computer (local `whisper-cli`/`whisper` or `SIMPLECODING_STT_CMD`, with Windows `Win+H` fallback) and a `Mic` button in the Android app via `MediaActivity.java` (`RecognizerIntent.ACTION_RECOGNIZE_SPEECH`).
- **Standalone chats outside projects:** *New chat* next to *Add project* on the computer and *General chat (no project)* on mobile open chats under *General* (`standalone`) without a project folder.
- **Auto-created & auto-synced `ROADMAP.md`/`FIXES.md`:** created automatically in ordinary projects (without overwriting existing files) and three-way synced between computer and VM for matching project names without GitHub.
- **Direct buttons for open items (computer & mobile):** separate `Roadmap (N)` and `Fixes (M)` buttons that by default show only unfinished (`- [ ]`) items, with a *Show completed* toggle and *Refresh*.
Tested with unit tests, `fmt` and `clippy` (508 tests passed; 5 known Windows host tests). On the VM, daemon v0.32.0 is recommended for image attachments, the `standalone` folder and notes sync.

---

# SimpleCoding v0.31.2: Roadmap & Fixes view and normalized Antigravity effort

Last updated 2026-12-28. Code and review: Antigravity (Orchestrator Neon).
- **Roadmap & Fixes in the desktop app:** new *Roadmap & Fixes* button next to *Summarize* that shows the project's `ROADMAP.md` and `FIXES.md` in tabs (locally and over SSH on a VM).
- **Shared model and effort picker also against an older daemon/SQLite:** `Catalog::normalize_antigravity` and `split_agy_choice` split raw `gemini-4-neon-high` entries (also from an older VM daemon `<= v0.30.1` or saved in SQLite) into base model + separate effort, so `(High)`/`(Medium)` no longer show up twice or in the model name.
- **Polish and safeguards:** the effort picker on desktop is disabled when the selected model has no effort support, `apply_phone_settings` clears incompatible effort, `dismiss_plan` clears pending computer push and Antigravity gets clearer instructions to write a short message before the first tool call and between major steps.
Tested with unit tests, `fmt` and `clippy`. On the VM, daemon v0.31.2 is recommended.

---

# SimpleCoding v0.31.1: fixed context gauge for Antigravity

Last updated 2026-12-28. Code and review: Antigravity (Orchestrator Neon).
- **Antigravity context:** the context gauge now reads the `usage` of the latest single `agent_response` step instead of the accumulated sum over the whole turn in `result.usage` (which could show e.g. `23.1M` after long runs).
- **CI test for Codex Plan mode:** updated the daemon test `create_agent_chat_validates_inputs_and_announces_capability` to accept `Codex` + `RunMode::Plan`.
Tested with unit tests. On the VM, daemon v0.31.1 is required for the context fix in VM chats.

---

# SimpleCoding v0.31.0: push notifications from the computer, Antigravity effort and Plan mode everywhere

Last updated 2026-12-28. Code and review: Antigravity (Orchestrator Neon).
- **Push notifications for computer chats:** the desktop app notifies the daemon when a local chat asks for approval, has a plan ready, finishes or fails. The five-minute rule applies as for VM chats, answered questions send no notification and a tap opens the computer's chat on the phone.
- **Antigravity model and effort split:** `agy models` is split into base model and effort per model (e.g. no `--effort` for Orchestrator models and `xhigh`/`max` are clamped per model). Incompatible effort is cleared automatically on model change on computer and mobile.
- **Plan, Manual and Auto on all agents:** Codex now also supports Plan mode (read-only sandbox without MCP delegation), just like Claude and Antigravity.
- **Antigravity Orchestrator in the chat:** `exit_plan_mode` is shown as an ordinary chat message instead of a tool block, `update_steps` is shown as short step updates (`→`, `✓`, `✗`) and main chats ask Antigravity for short progress updates during multi-step work.
Tested with unit tests and fake agents. Not verified: real VM and real Firebase delivery. On the VM, daemon v0.31.0 is required for computer push and the new model catalog.

---

# SimpleCoding v0.30.1: fixes for helpers that outlive the leader's turn

Last updated 2026-12-27. Code: Antigravity. Review: Codex, Antigravity and Opus.
- A helper's result is no longer lost when the user writes in the helper's chat before the report.
- Changing leader, `/clear` and `/compact` on a VM no longer stop the helpers (`cancel` with `wakeup_only`).
- A paused queue in the desktop app stays paused when a helper report arrives.
- If a VM chat is deleted from another computer, its helpers are stopped too.
- No helper report starts when automatic continuation has given up because of the quota.
- The leader is only shown as waiting for helpers that are actually going to report.
- The VM also holds back the report for questions and plans from Antigravity.
Known but not fixed: a VM chat that is archived while helpers are running can stay archived in the desktop app.
Not verified: a real VM. On the VM, daemon v0.30.1 is required for the fixes there.

---

# SimpleCoding v0.30.0: helpers that outlive the leader's turn and agents that create chats

Last updated 2026-12-27. Code: Codex and Antigravity. Planning, review and merging: Opus.
- **Helpers continue when the leader's turn is over.** The chat is shown as waiting (violet) and you can write to the leader
  in the meantime. The results arrive in a new automatic turn when all are finished, or when a helper fails. Stop on a
  waiting chat stops the helpers. If the app is closed, local helpers are cancelled, and the leader is told afterwards.
- **Agents can create chats in other projects** (`list_projects`, `create_chat`), also on a connected VM. A created chat
  never gets Full access or a freer run mode than the one that created it, at most three per turn, and cannot create more.
  The chat shows *Created by ...* under the title.
- On a VM the chat's helpers are also stopped when you cancel only a wake-up.
Tested with fake agents. Not verified: real agents and a real VM. No independent review of the whole change
has been done. On the VM, daemon v0.30.0 is required.

---

# SimpleCoding v0.29.0: sharper text, own window frame and collapsible projects

Last updated 2026-12-27. Code: Codex and Claude Sonnet. Planning, review and merging: Opus.
- **Sharper text on Windows:** the same kind of antialiasing as ClearType, following Windows' own settings. It is in a modified
  copy of Slint's renderer, see [vendor/README.md](vendor/README.md). Slint must stay at 1.19.1 until the copy is updated.
  The Windows app therefore draws with the processor instead of the graphics card (`SLINT_BACKEND=winit-femtovg` gives the old way).
- The desktop app remembers collapsed projects and removes its own unused new chats when they are left.
- **Own window frame on Windows** (Linux and macOS keep the system's). Maximize, restore and minimize have been tried in a real
  window. Dragging and resizing with the mouse have not been tried yet.

---

# SimpleCoding v0.28.0: continue when the quota is back and automatic updates

Last updated 2026-12-26. Code: Codex and Claude Sonnet. Planning, review and merging: Opus.
- **Continue when usage resets:** a per-chat option (below the input field, `/continue` and on the phone). If the chat is stopped by
  the quota, "continue" is sent one minute after the reset. Off to begin with; new chats take over the latest choice.
  Claude's text "You've hit your 5-hour limit" is now recognized again. That was why the chats never continued.
- **Update the VM from the phone** or from *Edit VM*. The VM waits until the chats are finished, checks SHA-256
  and goes back to the old version if the new one does not stay running.
- **Automatic updates** of the VM and the desktop app, each separately. Both are off to begin with.
Tested with fake services. Not verified: a real update of a VM or of the desktop app, and a continuation after
a real quota stop. The VM has to be updated once from the computer to daemon v0.28.0. Android still requires
you to approve the installation of the app.

---

# SimpleCoding v0.27.0: chats talk to each other, faster Usage and proper copying

Last updated 2026-12-26. Code: Antigravity, Codex and Claude Sonnet. Planning, review and merging: Opus.
- **Chat to chat:** `list_chats`, `read_chat` and `send_to_chat` between local chats and VM chats. A chat without
  Full access never reaches a chat with Full access, not through the queue either.
- **Usage:** Claude and Codex are read from the providers' APIs (0.3–0.5 s on the computer, about 1 s on the VM). The CLIs are
  the fallback. Antigravity goes through `agy usage`, since Google rejects other clients.
- **The project list** has the heading *Local* and one per VM instead of the VM name on every project.
- **Copying** across line breaks, lists and code, and copy icons. The selection stops at tables.
- **The context gauge** is reset when the chat changes CLI. The window is not redrawn all the time while a chat is running.
Usage has been tried against real accounts on Windows and a real VM. Not verified: chat to chat with real agents and
a real VM. On the VM, daemon v0.27.0 is required.

---

# SimpleCoding v0.26.0: the close button does not stop local agents

Last updated 2026-12-25. Code: Antigravity. Review: Claude Sonnet and Opus.
- **The close button** hides the window while local agents are working. The app quits by itself about 5 seconds after everything is
  done. Queued messages and pending `resume_later` count as work, but not VM runs or Remote Control.
- **One instance per data folder:** a new start shows the hidden window instead of opening a second app.
Tried with a real window on Windows and Linux (fake agent). Not verified: the notification, the tray menu and macOS, where
a click in the Dock does not show a hidden window.

---

# SimpleCoding v0.25.0: the leader sees the quota and continues after the reset

Last updated 2026-12-25. Code: Antigravity. Review: Claude Sonnet and Opus.
- **Quota:** `list_agents` shows used quota, reset time and login, and which row is the leader.
- **`resume_later`:** the leader saves a time and a handover, and the daemon or the app starts a new turn in the chat then.
  A message, Stop, `/clear` and a leader change cancel it. A turn from the phone does not get more rights when it is woken.
- **Safety net:** if the quota runs out, the chat continues one minute after the reset, at most three times in a row.
- **The Leader text** uses the tools. A `leader.md` you have changed yourself is never overwritten.
`list_agents` has been tried against real accounts. Not verified: a real wait over several hours. On the VM,
daemon v0.25.0 is required. A local chat is only woken when the app is running.

---

# SimpleCoding v0.24.0: answers during the work and a side agent that answers itself

Last updated 2026-12-25. Code, review and merging: Opus.
- **Questions during the work:** Claude answers briefly right away and gives the details in the final report. Longer text between two
  tool calls is now shown in the chat; before, it disappeared.
- **The side agent** sees the latest part of the conversation, reads code and git history and answers itself. Only what
  the user wants done is sent to the main agent.
Tried against real Claude outside the app. Not verified: in the app and on a phone. On the VM, daemon v0.24.0 is required.

---

# SimpleCoding v0.23.0: the CLIs update themselves and a clearer sidebar

Last updated 2026-12-25. Code, review and merging: Opus.
- **CLIs:** the app and the daemon update Claude, Codex and Antigravity shortly after startup and every six hours, when
  no agent is running. **Settings → Agents → Update** does it right away.
- **The sidebar:** chats are indented under their project, and the project name takes priority over the VM name when space is tight.
- **The question box** can be collapsed and expanded.
Not verified: updating with real CLIs and on Windows. On the VM, daemon v0.23.0 is required.

---

# SimpleCoding v0.22.0: push notifications on mobile and the computer's chats per project

Last updated 2026-12-25. Code: Claude Sonnet. Planning, review and merging: Opus.
- **Push notifications** on Android via Firebase, even when the app is closed. Requires your own Firebase project, see `docs/PUSH.md`.
- **If the computer is in use**, the mobile notifications are held back. After 5 minutes without activity they are sent, including what happened in the meantime.
- **Mobile:** a computer's chats are grouped per project under the computer's name.
- **Android** is built with Gradle instead of cargo-apk.
Not verified: real delivery via Firebase, a real phone and inactivity on macOS. Push notifications require daemon v0.22.0.

---

# SimpleCoding v0.21.0: Usage shown immediately and workflows synced with the VM

Last updated 2026-12-24. Code: Claude Sonnet. Planning, review and merging: Opus.
- **Usage** shows saved values immediately on computer and mobile, and each agent is updated when it is done. Agents that
  were read in the last minute are skipped; *Refresh* always checks all of them.
- **Workflows:** the computer's global workflows are synced both ways with every VM, deletions too. On conflict both are kept.
Not verified: real phone and real VM. Faster Usage on mobile requires daemon v0.21.0, workflow sync v0.18.0.

---

# SimpleCoding v0.20.0: run modes, notifications, queue between steps and helper agents as chats

Last updated 2026-12-24. Code: Claude Sonnet and Antigravity. Planning, review and merging: Opus.
- **The input field** on the computer gets a scrollbar when the text gets long. The chat text can be zoomed (Ctrl/Cmd and +, -, 0 or scroll wheel).
- **Modes:** Manual, Plan and Auto per chat. A finished plan is shown as a card and approved there. Codex has no Plan.
- **Notifications** when the agent asks for permission, when a plan is ready and when a run is finished. Each kind can be turned off.
- **Model and effort** are shown exactly instead of "Default".
- **The queue** is saved on the VM and Claude gets the messages between two steps. Changes of model or Full access also apply to the queue.
- **Helper agents** open as ordinary chats on computer and mobile. A helper never gets more rights than its main chat
  when the phone controls a computer.
- **Delete** on computer and mobile, with a question first but not again within five seconds. Deleted chats do not come back.
- **Mobile:** *New chat* opens an empty chat right away, and the settings are changed in the chat. Less info text everywhere.
- **CI:** `ci/**` branches are tested on GitHub Actions (about 5 minutes).
Not verified: real phone and real notifications on Windows/macOS. Requires daemon v0.20.0.

---

# SimpleCoding v0.19.1: helper agents only in the project list, and none gets stuck as "running"

Last updated 2026-12-23. Code: Antigravity and Claude Sonnet. Planning and review: Opus.
- **Stuck helper agents:** the daemon marks left-behind helpers as cancelled when the main agent ends and when the service
  starts. The computer does the same for local chats at startup. A late log line cannot wake a finished helper.
- **The project list:** *In progress* and *Done* have been removed from the chat on computer and mobile. On mobile the helpers expand
  under their chat in the list ("1 running · 2 done"), and the *Helpers* button is gone.
- **Mobile:** the quota row is not clipped, the helpers' headings are shown without markdown characters, and the history is not lost if new
  events arrive before the replay. Logs for finished helpers are not saved in the sync cache.
Not verified: real phone. Requires daemon v0.19.1 for the number of helpers in the mobile list.

---

# SimpleCoding v0.19.0: quota straight from the agents, real tables and a calmer chat view

Last updated 2026-12-22. Code: Antigravity. Planning, review and merging: Opus.
- **Usage directly:** Refresh asks all three CLIs without using up quota, on the computer, against the VM and on mobile: Claude with
  `/usage`, Codex with `app-server` (the session files as fallback, with the correct age) and agy with `usage --json`. *Check Claude* has
  been removed. Errors are shown per agent and the last known values remain.
- **Tables:** Markdown tables and drawn tables are shown as real tables, and code uses the system's fixed-width
  font.
- **Approvals** are shown on the tool row instead of as a card that stays around.
- **Helper agents** in the chat are collapsed from the start, and the chat keeps its position when they update.
- **Token change:** the text says clearly that it stops all agents on the VM.
Not verified: real phone and SSH from a real computer. Requires daemon v0.19.0 for direct usage on mobile.

---

# SimpleCoding v0.18.0: archive from mobile, clear buttons and workflows in the app

Last updated 2026-12-22. Code: Antigravity (archiving, buttons, workflows on mobile and computer), Claude Sonnet
(build fixes). Codex was out of quota. Planning, review and merging: Opus.
- **Archive on mobile:** the daemon saves `archived` for VM chats (new request `archive`), the computer sends its
  archivings to the VM and the relay shows the computer's archived chats with a flag. The phone hides archived chats under
  *Archived (N)*, archives with a button in the chat or a long press in the list, and has Undo. Sending in an archived
  VM chat brings it back. Archiving and unarchiving are synced both ways; the latest change wins (`archived_at`).
- **Buttons:** clear pressed state on the mobile buttons; Refresh, Send, Summarize, Start chat and others show a spinner until the answer
  arrives, and a toast reports the result (*Updated*, *Refresh failed: no reply*).
- **Workflows in the app:** the computer has a Workflows dialog (Settings or *Edit workflows…*): read, create, edit, delete,
  *Reset to default*, *Write/Improve with AI* (hidden one-off run with the default leader, the result becomes an unsaved draft).
  The phone has the same for the VM's workflows and the computer's global ones (changing requires *Allow editing workflows from the phone*
  on the computer, off by default). VM chats on the phone choose a workflow instead of the Leader toggle. Shared logic in
  `sc_core::workflows`.
Verified locally on Windows: fmt, clippy, workspace tests (except 5 tests that only fail on Windows), screenshots.
Not verified: real phone, real VM, Linux tests (CI). Requires daemon v0.18.0 for archiving and workflows on the VM.

---

# SimpleCoding v0.17.0: grouped helper agents and a growing side agent field

- The helper agents under a chat are divided into *In progress* (expanded) and *Done* (collapsed, also failed and cancelled),
  in the computer's sidebar and chat and in the mobile chat and *Helpers* list.
- The side agent's field wraps and grows to about five lines on computer and mobile. Enter sends, Shift+Enter gives a new line.
- Checked with tests and screenshots. Not verified: real screen and real phone.

# SimpleCoding v0.16.0: security, compact tool rows and automatic scrolling

Last updated 2026-12-22. Code: Opus 5.6 (security), Antigravity (chat view, buttons), Sonnet 5.6 (approval card, new folder).
**Security:** whoever takes over the VM, the sync or the phone should not be able to run anything on the computer that the owner has not allowed. Synced
rows are not the computer's own (`owned`) until the user uses them here; sync cannot control own chats; the phone may not
approve tools in the computer's chats by default; folders' own settings are skipped until the folder is trusted; phones can
be listed and removed and the token changed; the approval card shows the whole command and hidden characters; the phone's key is not backed up
by Android; files are 0600/0700. See *Security* in README. Opus did the walkthrough, Antigravity reviewed Opus's code.
**Chat view:** consecutive tool calls are collapsed, the chat opens at and follows the bottom, only the latest lines are drawn in long chats.
**Other:** new folder in the computer's VM folder picker, helper agents get two hours.
Verified: workspace tests, clippy, emulator e2e, screenshots. Not verified: real Pixel, removing a phone or changing
the token against a real VM (only with stubs). Requires daemon v0.16.0 on the VM and a new app on computer and phone.

---

# SimpleCoding v0.15.0: choose the version of the AI models

Last updated 2026-12-21. Code: Codex. A shared model list (`sc_core::models`) for desktop, daemon and Android. Claude:
*Opus/Sonnet/Haiku (latest)* plus every version (Fable 5–5.2, Opus 4.6–5.6, Sonnet 4.6–5.6, Haiku 4.5–5.5). The Codex list is read
from the CLI's `models_cache.json` and Antigravity's from `agy models`, with a built-in fallback list. The phone's New chat has the same picker
for VM chats (new request `model_catalog`, an older daemon gives the fallback list) and shows names instead of ids for the computer's chats.
Reviewed by Antigravity. Verified: emulator e2e, all Claude ids against real claude (Fable requires usage credits on the account), workspace tests, screenshots.
Not verified: real Pixel. The VM's own list on the phone requires daemon v0.15.0.

---

# SimpleCoding v0.14.0: approve or deny tool calls from the phone and the computer

Last updated 2026-12-21. Code: Codex. When Full access is off, Claude runs with `--permission-prompt-tool stdio`; every
tool request is shown as an Approve/Deny card (with Details) on the computer and in the Android app, also for VM chats and the computer's
chats via the relay. The first answer counts, without an answer the call is denied after 15 minutes. *Always allow <tool> in this chat*
is saved per chat. The answer can only approve or deny Claude's own request, never change it. Verified: the protocol against
real claude (Haiku, allow and deny), workspace tests, emulator e2e (allow then deny). Not verified: real Pixel,
the desktop notification. Applies only to Claude. Requires daemon v0.14.0.

---

# SimpleCoding v0.13.0: message queue and the side agent's notes during the work

Last updated 2026-12-21. Code: Codex. A queue per chat (sc-core), owned by the machine running the agent: the daemon for VM chats
(saved in events.db, delivers without the app open), desktop for local chats and the computer's chats on the phone. Send now: Claude gets
the message in the middle of the work (`--input-format stream-json`, verified against real claude with Haiku); Codex/Antigravity are stopped and
continue with the message. The side agent's messages to the main agent go into the queue and are delivered automatically.
Verified: 173 tests, emulator e2e (automatic delivery, Remove, submission in the middle of a run with fake claude). Not verified:
real Codex/Antigravity runs, real Pixel. Requires daemon v0.13.0.

---

# SimpleCoding v0.12.0: start chats on the computer from the phone

Last updated 2026-12-21. Code: Codex. The phone: New chat → choose a VM or a computer that is online. The computer announces its
projects, agents, models and workflows; the phone chooses among them (never a path of its own). Full access from the phone requires
*Allow Full access from the phone* on the computer (off by default). Verified: 163 tests, emulator e2e (new chat created on
the computer, reply saved), rejected Full access. Not verified: real Pixel against a real computer.

---

# SimpleCoding v0.11.0: helper agents on the phone

Last updated 2026-12-21. Code: Codex (interrupted by the quota and continued after the reset). The phone shows the helper agents
like desktop: cards in the chat (agent, model, status, time), Helpers (n) with a list, a detail view with task, activity, errors and result,
live. The computer's chats forward the tasks through the daemon. Verified: tests, emulator e2e (running → done, detail view),
screenshots. Not verified: real delegation on a real Pixel.

---

# SimpleCoding v0.10.0: chat in the computer's chats from the phone

Last updated 2026-12-21. Code: Codex. Plan: docs/COMPUTER-RELAY-PLAN.md. The computer registers with the daemon on the VM
(the one with sync on, otherwise the first VM). The daemon relays between phone and computer. The phone only sends chat id + text;
the computer runs the turn with the chat's own settings and only for its own local chats. Off/on: Settings on the computer.
Verified: 159 tests, integration test (real daemon + desktop relay + fake agent + fake phone), emulator e2e
(list, history, send, reply live, saved in the computer's database). Not verified: real Pixel, real computer against a real VM.
Requires daemon v0.10.0 and desktop app v0.10.0.

---

# SimpleCoding v0.9.0: Summarize and send times on the phone

Last updated 2026-12-21. Code: Codex. Summarize on the phone (same prompt and logic as desktop, now in sc-core).
Summary runs are hidden (`RunSpec.hidden`) and no longer show up as chats in the daemon.
Send time per message on phone and desktop (desktop lacked it); the daemon saves and sends the event's time.
Verified: 152 tests, emulator e2e (Summarize, hidden session, timestamps), screenshots. Not verified: real Pixel.
Daemon v0.9.0 is required for times on VM messages (older daemon: no time is shown).

---

# SimpleCoding v0.8.0: Usage on the phone

Last updated 2026-12-21. Code: Codex. The daemon answers `Usage` (quota windows per agent, last known
limits are saved in events.db, tokens for the last 7 days). The phone has a Usage screen and quota/context in the chat header.
Verified: tests, emulator e2e (fake Claude with quota and token events), screenshots. Not verified: real
CLI readings through the daemon on the VM, real Pixel. Requires daemon v0.8.0.

---

# SimpleCoding v0.7.0: QR in the app, Markdown, side agent and folder picker on the phone

Last updated 2026-12-20. Plan: docs/MOBILE-V07-PLAN.md. Codex ran out of quota halfway through;
Antigravity (Gemini) took over Markdown/side agent/folder picker and the QR scanner. Codex did the compact
pairing when the quota was back. Opus planned, resolved merge conflicts and fixed that the scanner
only accepted `scpair1:`.

| Requirement | Status |
|---|---|
| Scan QR in the app with the camera | ✅ emulator: real QR in a virtual camera scene → decoded → connected via SSH |
| Shorter QR (`SCPAIR2:`, Base45) | ✅ 956 → 206 characters, QR 105×105 → 49×49, error correction M |
| Markdown on the phone | ✅ headings, bold, bullets, numbered lists, quotes, code; logcat check in emulator |
| Side agent on the phone | ✅ emulator: note → edits-only run → reply card |
| Start VM chats with a folder picker | ✅ emulator: browse to a folder with a git mark, start a chat, checked in the daemon's database |

Not verified: real Pixel (camera in real light, denied camera permission), New folder/hidden folders in
the emulator (unit tests only), daemon v0.7.0 on the real VM.

---

# SimpleCoding v0.6.0: sync through the VM and automatic updating on the phone

Last updated 2026-12-20. Leader Opus; the code was written by Codex (desktop sync, mobile). Plan: docs/SYNC-UPDATE-PLAN.md.

| Requirement | Status |
|---|---|
| Sync server on the VM | ✅ `simplecoding-server.service` (systemd --user), 127.0.0.1:7878, same token as the daemon. Health 200, 401 without token |
| Desktop: *Sync chats through this VM*, own tunnel, Install on VM installs the server | ✅ tests + integration test (real daemon and sync server) |
| Desktop imports VM chats from the daemon (also from the phone) | ✅ integration test |
| The phone: automatic updating | ✅ in emulator: banner, download, Android's dialog, the package updated and the app started again |
| The phone: sync (the computer's chats, read-only) | ✅ in emulator, over SSH to the sync server |

Not verified: real Pixel, real download from GitHub (the test used a local fake release),
desktop sync between two real computers, Install or update on VM against the real VM.

---

# SimpleCoding v0.5.0: Android app

Last updated 2026-12-20. Leader Opus; the code was written by Codex (daemon, phone app, Pair phone,
emulator test) and Antigravity (release signing, smoke test, README). Plan: docs/ANDROID-PLAN.md.

| Requirement | Status |
|---|---|
| APK for Pixel 7 Pro (arm64) in GitHub Releases | ✅ `simplecoding-android-arm64.apk`, built by release.yml |
| Self-signed | ✅ own RSA 4096 key (PKCS12) in GitHub secrets, apksigner v2/v3. Copy in `~/SimpleCoding/.android-signing/` (ignored by git) |
| The phone controls agents on the VM | ✅ built-in SSH (russh) with pinned host key → the daemon's WebSocket |
| Pairing | ✅ desktop *Pair phone…* (QR + text), the key restricted to the daemon port |
| Chat list, history, send, streaming, stop, new chat | ✅ |
| The Leader workflow clear that other agents code first | ✅ new default text, an unchanged old leader.md is upgraded |

Verified:
- fmt, clippy -D warnings, all tests locally; CI green.
- Smoke test: the app starts in an Android 14 emulator (x86_64) without crashing.
- End-to-end in an emulator with a Pixel 7 Pro profile (`android-e2e.yml`): pairing, SSH with public key,
  chat list, history, message sent from the phone and a reply from a (fake) agent back.

Not verified:
- On a real Pixel 7 Pro (the arm64 build has only been installed in CI, not run). The emulator test runs the x86_64 build.
- QR scanning with the camera, *Pair phone…* against a real VM (only with fake ssh), Windows.
- A real agent via the phone (the test uses a fake `claude`).

Important: the VM daemon on the server is from before v0.4.0 and silently ignores workflows (which is why the Leader
workflow never arrived in the chat that built this). Update: Settings → Edit VM → Install or update on VM.

---

# SimpleCoding v0.4.1: Summarize, helper agents in the sidebar, automatic updating

Last updated 2026-12-20.

| Requirement | Status |
|---|---|
| Summarize per chat (what the AI is doing and has done, also while it is running) | ✅ logic + screenshot; the run path is the same as the side agent's (verified against real CLIs) |
| Expand the chat and see the helper agents (Codex/Claude/Antigravity) live | ✅ real Claude → Codex delegation produces the log that is shown; the view seen in a screenshot |
| Installation at the top of README, README updated | ✅ |
| Automatic updating of the app | ✅ version check against GitHub and file swap tested here (Linux); download + restart on Windows/macOS not verified |
| Update the VM daemon from the app | ✅ the script syntax-checked; not run against a real VM |

---

# SimpleCoding v0.4.0: workflow, questions, side agent, usage

Last updated 2026-12-20. Built in one session (Opus) at the user's request, without delegation.

| # | Requirement | Status |
|---|---|---|
| 1 | Delete a project (confirmation, the folder is not touched) | ✅ |
| 2 | The projects do not jump around (fixed order by name) | ✅ |
| 3 | Archive a chat, show/hide archived | ✅ |
| 4 | Workflows (Markdown files, chosen per chat) | ✅ verified against real CLIs (the instructions are followed) |
| 5 | Effort per chat | ✅ verified against claude, codex and agy |
| 6 | Login status via the CLIs, on the VM too | ✅ locally here; the VM variant is the same script via SSH, not tested against a logged-out VM |
| 7 | Side agent → FIXES.md/ROADMAP.md, notifies the main agent | ✅ edits-only verified (claude, codex wrote FIXES.md); the whole flow in the app not clicked through |
| 8 | Usage panel (all agents, local/VM) + quota in the footer | ✅ parsing verified against real output |
| 9 | Commands (/clear, /compact, /model …) with suggestions | ✅ unit tests |
| 10 | Context usage in the footer | ✅ claude and codex give the window, agy only tokens |
| 11 | Warning about another agent in the same folder | ✅ unit tests; Linux/macOS/VM, not Windows |
| 12 | Question flow with buttons, "Use recommended" | ✅ Claude follows the format (tested with Haiku) |
| 13 | Queue: type while the agent is working | ✅ |

Not verified: the appearance on a real screen (headless screenshots only), click flows in the app,
side agent and usage against a VM. The VM daemon has to be updated for effort, workflows and side agent
(an old daemon silently ignores them).

---

# SimpleCoding v0.3.0: UX overhaul

## Final report v0.3.0
v0.3.0 is tagged and released (https://github.com/isak3233/SimpleCoding/releases/tag/v0.3.0).
CI and the release build (Windows, macOS arm64/x64, Linux, VM x64/arm64) are green.
All 9 requirements are done (checklist below). The code was written by Codex in four phases, the UX review
and README were done by Antigravity, and planning, review and release by Opus.

Verified:
- fmt, clippy -D warnings and tests (76 of them) green locally and in CI.
- 22 headless screenshots (light/dark, empty state, Settings, Add VM with OK/error, VM folder picker,
  tooltip, YOLO) show English text, no tofu boxes and the new dialogs. A selection is in docs/screenshots/.
- All sizes in app.ico are embedded in the released Windows exe file.
- The install script's release URL exists and the archive contains simplecoding-daemon (downloaded, not installed).

Not verified:
- Window/tray/taskbar icon and native folder/file dialogs (rfd) on a real screen (Windows/macOS/Linux).
- "Install SimpleCoding on VM" against a real VM (tested with fake ssh, so as not to touch the daemon running here).
- Agents → Install/Log in for real (nothing was installed or logged in here). Login status
  is based on credential files existing, so an expired account can be shown as logged in.
- The Codex model list is built in (slugs from the codex models cache 2026-12-19) and can become outdated.
- No .icns for macOS (optional).

Plan: `docs/UX-PLAN.md` (the task verbatim). Last updated 2026-12-19.

## Checklist v0.3.0
| # | Requirement | Phase | Performer | Status |
|---|---|---|---|---|
| 1 | All UI text in English (.slint + .rs, notifications, tray) | A | Codex | ✅ 00bd46d |
| 2 | Tooltip component on all controls + help text in settings | A | Codex | ✅ 00bd46d |
| 4 | Lucide SVG icons (`@image-url`), license in the repo, no tofu | A | Codex | ✅ 00bd46d |
| 5 | App icon: Window.icon, tray, Windows exe (.ico via build.rs) | A | Codex | ✅ 00bd46d (no .icns) |
| 3 | Browse… button (rfd), project name = folder name, remote folder picker for VM | B | Codex | ✅ |
| 6 | Add VM dialog, ssh-config Hosts, key file, Test connection, edit/delete, Install on VM, migration | B | Codex | ✅ |
| 7 | Agents section: status + Install + login terminal for claude/codex/agy, local and VM | C | Codex | ✅ d5774f1 |
| 8 | Model combobox per provider (Default, known, Custom…) | C | Codex | ✅ d5774f1 |
| 9 | Visual walkthrough, empty states, themes, screenshots of new dialogs, UX review | D | Codex + Antigravity reviews | ✅ 779403f, docs/UX-REVIEW.md |
| – | README, fmt/clippy/test, push, tag v0.3.0, release green | E | Opus + Antigravity (README) | ✅ |

## Choices
- Phase B uses the native folder picker locally and SSH with NUL-delimited directory names on VMs. Users can paste a path when SSH is unavailable. Fresh Linux installs use the latest VM release and a user service with a nohup fallback. Installation tests use a fake SSH runner.
- The phases are run in sequence (same files: main.slint, app.rs), one Codex task per phase.
- Review: Antigravity (Claude/GPT quota; the Gemini quota is 0 % until 2026-12-20).

## Log
- Phase D 779403f: all P0/P1 in docs/UX-REVIEW.md fixed (the retry button on errors was skipped). The YOLO label restored to "Full access (YOLO)" by Opus.
- README updated by Antigravity; screenshots in docs/screenshots/. fmt/clippy/test green locally.
- Phase A 00bd46d, B 148d184, C d5774f1 (Codex). Reviewed via screenshots. The Codex model list is built in (real slugs from ~/.codex/models_cache.json), the agy list is read from `agy models`.
- Phase D: UX review of screenshots is run by Antigravity (claude-sonnet-5-5-high), Codex fixes.

---

# v0.2.0

## Final report v0.2.0

SimpleCoding v0.2.0 is released (https://github.com/isak3233/SimpleCoding/releases/tag/v0.2.0).
M1–M6 are built; CI and the release build (Windows, macOS arm64/x64, Linux, VM x64/arm64) are green.
The released ARM VM binary was started here: daemon and server respond, a token is required.

What remains cannot be verified on a headless server without the user's involvement; see
"Not verified" below. Most important for the user: run `claude remote-control` once in a
terminal and answer y for Remote Control to work, and `agy mcp add simplecoding
<path to simplecoding> mcp` if Antigravity is to be able to delegate as leader.

Status: v0.2.0 tagged (M1–M6 built). Last updated 2026-12-18 ~18:00.

## Done and verified
- fmt, clippy -D warnings and all tests green locally and in CI.
- Real runs: Claude→Codex and Codex→Claude delegation via `simplecoding mcp` (ignored test
  `real_leader_delegates_to_helper`). The agy parser against actual agy output.
- UI checked via headless screenshots (`SIMPLECODING_SCREENSHOT=<dir>`), not on a real screen.
- Daemon (start/attach/cancel/token) tested with a fake agent; server sync over HTTP with two databases.

## Not verified
- Windows/macOS-specific code (tray, CREATE_NO_WINDOW, taskkill) apart from the release build compiling.
- The app's SSH tunnel against a real VM; sync between two real computers.
- agy as leader with delegation (requires `agy mcp add`, changes the global agy config; not done here).
- Remote Control on the phone: requires a one-time approval in a terminal (did not answer yes on the user's behalf).
- Global shortcut, notifications and tray on a real screen.

## Plan and performers

Rule from 2026-12-18 (KBK-PASS): all code is written by Codex first, Antigravity as backup.
I (Opus) plan, instruct and review. Code from before the rule was written by me.

| # | Subtask | Performer | Status |
|---|---|---|---|
| 0 | Test SPEC §8: `--remote-control` + `-p` | Opus | ✅ silently ignored in `-p` |
| 1a–c | Core, adapters, store + sync logic | Opus (before the rule) | ✅ tested |
| 1d | App: chat model, markdown, Slint UI, running | Opus wrote, **Codex** makes it compile | in progress |
| 3 | MCP delegation (`sc_mcp`) + task cards | Opus wrote, Codex builds/tests | written |
| 4 | Daemon (WebSocket) + VM client in the app | Opus wrote, Codex builds/tests | written |
| 5 | Server endpoints + sync client | Opus wrote, Codex builds/tests | written |
| 2 | Codex/agy as leader: verify against real CLIs | Opus runs minimal tests | |
| 6 | Remote Control, tray, shortcut, notifications | Codex | |
| – | Review before release | Antigravity (Codex wrote) | |

## Choices
- Phase B uses the native folder picker locally and SSH with NUL-delimited directory names on VMs. Users can paste a path when SSH is unavailable. Fresh Linux installs use the latest VM release and a user service with a nohup fallback. Installation tests use a fake SSH runner.
- Claude `--remote-control` does not work with `-p` (tested, 2.1.329): remote control runs as a
  separate `claude remote-control` process (M6). The app's own run is always `-p` + stream-json.
- One process per turn, continuation with the provider's conversation id (`--resume` and others).
- Changing leader in the middle of a chat: a new conversation with the new leader, the history is sent as text.
- The project carries the target (local/VM); chats in the project run there.
- The MCP server is the app's own binary (`simplecoding mcp`), so no extra program needs to be shipped.

## Not verified
- The appearance (headless server).
