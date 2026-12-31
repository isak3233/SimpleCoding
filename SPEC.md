# SimpleCoding – specification

## 1. Purpose and non-goals

Develop faster during long sessions by running AI coding agents from an app of your own,
with any model you like as project leader that can delegate to the others.

**Requirements**
1. Choose where the agents run: locally or on a VM, with quick access to the chat.
2. Easy to turn on "do what you want" so that long sessions are not stopped by questions.
3. Choose a leader model (e.g. Claude Opus) that uses Codex, Antigravity and others
   with the logins that already exist.
4. All data local, plus a dedicated server of your own to fetch it from.
5. See the chats in the provider's app too (Remote Control).

**Non-goals:** publishing, multiple users, a pure chat client against model APIs,
your own API keys.

## 2. Terms

| Term | Meaning |
|---|---|
| Project | A working folder (usually a git repo) with its chats |
| Session | A chat with one leader in a project on a target |
| Leader | The agent you talk to. Claude, Codex or Antigravity |
| Helper agent | Agent that the leader delegates a subtask to |
| Target | `Local` or `Remote` (VM with daemon) |

## 3. Architecture

```
 Your computer                              VM (optional)
┌──────────────┐   SSH tunnel / WebSocket  ┌──────────────────────┐
│ Slint app    │──────────────────────────▶│ simplecoding-daemon  │
│  SQLite      │                           │  └ claude/codex/agy  │
│  └ CLIs      │   SSH tunnel / HTTP       ├──────────────────────┤
│     └ MCP ───┼─▶ helper agents           │ simplecoding-server  │
└──────────────┘──────────────────────────▶│  SQLite (sync)       │
                                           └──────────────────────┘
```

Crates: `core` (types, config, `AgentAdapter`), `adapters`, `mcp`, `store`,
`daemon`, `server`, `app`.

## 4. User interface

- **Sidebar:** projects and chats, newest at the top, search. Icon for leader,
  target and status (running / waiting / done / error).
- **Chat view:** streaming replies with markdown, tool calls collapsed, diffs,
  delegated tasks as their own cards with status and log.
- **Top bar:** leader, model, target, Remote Control, "Do what you want".
- **Input:** Enter sends, Shift+Enter new line. Stop button that cancels
  the leader and all helper agents.
- **Quick access:** tray icon, global shortcut (default `Ctrl/Cmd+Shift+Space`),
  `Cmd/Ctrl+K` switches chat, `Cmd/Ctrl+N` new chat. Notification when a long run is finished.
- **Settings:** targets, server URL and token, default leader, status per CLI
  (installed, logged in, quota).

## 5. Agent adapters

```rust
trait AgentAdapter {
    fn provider(&self) -> Provider;
    fn run_command(&self, request: &RunRequest) -> CommandSpec;
    fn remote_control_command(&self, name: &str, yolo: bool) -> Option<CommandSpec>;
}
```

Flags checked against Claude Code 2.1.329, codex-cli 0.179.0 and agy 1.6.0.

| | Claude | Codex | Antigravity |
|---|---|---|---|
| Run | `claude -p --output-format stream-json --verbose … -- PROMPT` | `codex exec --json --skip-git-repo-check … -- PROMPT` | `agy --output-format stream-json … -p PROMPT` |
| Continue | `--resume ID` | `codex exec resume … -- ID PROMPT` | `--conversation ID` |
| Model | `--model` | `--model` | `--model` |
| Free rein | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | `--dangerously-skip-permissions` |
| Remote Control | `claude remote-control --name NAME` (separate process) | `codex remote-control start` | `agy remote-control start` |

To build:
- Parse the JSON lines into common events: text, tool calls,
  conversation id, usage, errors.
- Find the CLIs even when the app is started from Finder/Explorer (PATH is often missing).
  On Windows the CLIs can be `.cmd` files and must be resolved.
- Show quota errors clearly (e.g. `RESOURCE_EXHAUSTED` from agy) and let the leader
  choose another agent.
- New provider = new `Provider` variant and an adapter.

## 6. Delegation through MCP

The app starts `simplecoding-mcp` (stdio) and connects it to the leader.

| Tool | Input | Output |
|---|---|---|
| `delegate_to_claude` / `_codex` / `_antigravity` | `task`, `model?`, `workdir?` | `task_id`, result |
| `list_agents` | – | agents, status |
| `get_task_result` | `task_id` | status, result |

Connection per leader: Claude `--mcp-config`, Codex `-c mcp_servers.…` or
`codex mcp add`, Antigravity `agy mcp add`.

Rules:
- Long tasks return `task_id` immediately; the result is fetched later.
- Parallel writing helper agents each get their own git worktree.
- Helper agents may not delegate further (depth 1). Max number at the same time and a time limit.
- The helper agent inherits the session's YOLO mode, never more.
- Everything is logged in the session so that you see who did what.

## 7. "Do what you want" (YOLO)

Off by default, chosen per session, red banner when it is on. Gives the agent full
access to the machine without questions: it can delete files, push and read secrets.
Recommendation for long sessions: run on the VM, in a separate git worktree, without
production keys. The Stop button must kill the whole process tree.

## 8. Remote Control

- Goal: the session is visible and can be controlled in the provider's app (the Claude app, ChatGPT/Codex,
  Antigravity). The app's own history always shows everything regardless of leader.
- **Result:** tested 2026-12-18 with Claude Code 2.1.329: `--remote-control` is silently
  ignored together with `-p` (no remote session is created). Chosen solution: a separate
  `claude remote-control` process per chat in the project folder. It requires
  a one-time approval in a terminal and a trusted folder. Showing the app's own
  `-p` conversation on the phone (`claude remote-control --session-id`) has not been
  verified (stopped by the approval question).
- Codex remote control is a daemon for the whole machine (`remote-control pair` for
  pairing). YOLO is then controlled by Codex's own config.
- `agy` also has `agy remote-control start|status|stop`.
- Import of chats started from the phone has not been built.

## 9. Daemon protocol

WebSocket on `127.0.0.1:7879`, JSON, `Authorization: Bearer`.

```
→ {"type":"start","run":{…}}
→ {"type":"sessions"}
← {"type":"sessions","sessions":[{…}]}
→ {"type":"cancel","session_id":"…","wakeup_only":false}
→ {"type":"attach","session_id":"…","after_seq":41}
← {"type":"event","session_id":"…","seq":42,"event":{…}}
← {"type":"done","session_id":"…","status":"ok|error|cancelled"}
```

The daemon owns the processes and saves events, so that the app can be closed and
reconnected with `attach`. With `after_seq: 0` the whole history is fetched. Every
turn begins with `{"type":"user","text":"…"}` in the `event` field.

`sessions` lists chats with the most recently updated first. Each entry contains
`session_id`, `workdir`, `provider`, `model`, `title` (the first prompt, at most 80 characters),
`updated_at` (Unix seconds), `running`, `last_seq`, `conversation_id` and `yolo`.
Side agents are not listed and get no `user` events.

### Queue

```
→ {"type":"queue_add","session_id":"…","text":"…","id":"…"}
← {"type":"queue","session_id":"…","items":[{…,"sent":true}],"received":["…"]}
```

While Claude is working, each queued message is handed directly to the turn, which reads it
between two steps (`--replay-user-messages` then echoes it). It stays in the queue with
`sent` until the echo arrives; only then does it become a `user` event with `during_work`.
If the turn ends before the echo, it goes with a later one. Codex and Antigravity get theirs after the turn.

The client chooses `id`, keeps the message in an outbox until `received` or the queue shows
that the daemon has it, and sends it again after reconnecting. The same id is only added once.

### Changing settings

```
→ {"type":"set_settings","session_id":"…","settings":{"model":"…","effort":"…","yolo":false}}
← {"type":"settings_saved","session_id":"…"}
```

The change also applies to queued messages. The client holds new messages until the answer has arrived.
If Full access is turned off during a turn, nothing more from the queue is handed to that turn.

### Deleting chats

`{"type":"delete_session","session_id":"…"}` stops the chat and its helpers, erases
the history and leaves a tombstone: it is never listed, started or revived again. With
`"keep_history":true` the chat and its helpers are stopped but the history is kept (both the chat's
and the helpers'); this is used for chats that were deleted in older apps. `sessions` has
`"deleted":[…]` (the 500 most recent), so that all clients remove it. The phone deletes
a chat on the computer with `computer_delete`.

### Rule files

```
→ {"type":"rules","id":"…","op":{"op":"read","file":"claude_global"}}
← {"type":"rules","id":"…","reply":{"reply":"text","file":"claude_global","text":{…}}}
```

The agents' `CLAUDE.md`, `AGENTS.md` and `GEMINI.md`. The file is given as a kind from a fixed list,
never as a path. The phone reaches a computer's files with `computer_rules`; changing them
requires the computer's setting `allow_phone_rules`. Global files are synced between the computer and
the VMs. See `docs/RULES.md`.

## 10. Data and sync

SQLite locally is always the truth offline. Tables now: `sessions`, `messages`
(see `crates/store`). To be added: `projects`, `tasks`, `targets`, `events`.

Sync:
- All ids become UUIDs before sync is built (`messages.id` is a local integer today).
- The server sets an increasing `rev` on every received change.
- `POST /v1/push` sends local changes, `GET /v1/changes?since=REV` fetches.
- Messages are only appended. For other rows the latest `updated_at` wins.
  Deletion is marked (`deleted_at`).
- Tokens and CLI logins are never synced.

## 11. Server API, auth and deploy

`GET /health` is open. Everything else requires `Authorization: Bearer <token>`.
Listens on `127.0.0.1` and is reached through an SSH tunnel.

Environment variables: `SIMPLECODING_TOKEN`, `SIMPLECODING_LISTEN`, `SIMPLECODING_DB`.

`~/.config/systemd/user/simplecoding-server.service`:

```ini
[Unit]
Description=SimpleCoding server

[Service]
Environment=SIMPLECODING_DB=%h/simplecoding/data.db
ExecStart=%h/simplecoding/simplecoding-server
Restart=on-failure
UMask=0077

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now simplecoding-server
sudo loginctl enable-linger $USER   # runs even when you are logged out
```

## 12. Distribution

Tag `v*` → GitHub Actions builds the app (Windows x64, macOS arm64/x64, Linux x64)
and the VM package (Linux x64/arm64) → GitHub Release. No signing.

## 13. Milestones

| # | Content | Done when | Status |
|---|---|---|---|
| M0 | Skeleton, CI, release | ✅ | ✅ |
| M1 | Local Claude chat with streaming, project folder, saved history | You can work in a repo for a whole day | ✅ Logic tested, real Claude run tested. Appearance checked through headless screenshots, not on a real screen. |
| M2 | Codex and Antigravity as leader, YOLO, stop button | All three work | ✅ Codex and Claude verified as leader against real CLIs. The agy parser tested against real agy output. Stop tested (process tree is killed). |
| M3 | MCP delegation with task cards | Opus delegates to Codex and gets a reply | ✅ Verified: Claude delegated to Codex and Codex to Claude and got replies. Not verified: agy as leader with delegation. |
| M4 | Daemon and VM over SSH | Close the app, open it, the run is alive | Daemon + attach tested with a fake agent. The app's SSH tunnel not verified. |
| M5 | Server sync | Same history on two computers | Sync tested with two databases against a real server over HTTP. Not verified between two real computers. |
| M6 | Remote Control, tray, global shortcut, notifications | The chat is visible on the phone | Built. Not verified: tray/shortcut/notifications on a real screen, Windows/macOS-specific code, Remote Control on the phone. |

## 14. Decisions made during the build

- One process per turn, with the provider's conversation id.
- The project carries the target.
- The MCP server is the app's own binary.
- Codex gets `mcp_servers.simplecoding.default_tools_approval_mode="approve"`,
  since `codex exec` otherwise cancels MCP calls.
- Helper agents are run by the app or the daemon and continue when the leader's turn is over. Stop in
  the leader's chat stops them. When all are finished, or as soon as one fails, a new turn starts
  in the leader's chat with the results. Until then the chat shows *Waiting for helpers*.
- MCP tools answer within 50 s (Codex's time limit is 60 s) and otherwise give a `task_id`.
- At most 3 helper agents at the same time, 2 hour time limit (`SIMPLECODING_TASK_TIMEOUT` in seconds).
- Sync: the server stores rows generically (table, id, updated_at, data, rev).
  Messages are append-only, for everything else the latest `updated_at` wins.
- v0.4: workflows are Markdown files (global ones + the project's `.simplecoding/workflows/`) that are sent
  as extra instructions: Claude `--append-system-prompt`, Codex `developer_instructions`,
  agy before the prompt. Questions to the user go through a ```questions block in the reply (JSON),
  since `claude -p` lacks AskUserQuestion.
- v0.4: `/clear` inserts a marker (Info message with the title `clear`); older posts are hidden but
  remain (messages are append-only for sync). `/compact` saves the summary as
  Info message `summary` after the marker and sends it with the next prompt.
- v0.4: the side agent runs with the same provider as the chat (Claude: Sonnet), effort low and
  "edits only" (Claude `acceptEdits`, Codex `--sandbox workspace-write`, agy `--mode
  accept-edits`). The last line of the reply, `TO_AGENT: …`, is sent to the main agent (or queued).
- v0.4: projects are sorted by name (not latest chat) so that they do not jump around.
- v0.4: context and quota: during a run Claude is read from `assistant.usage`,
  `modelUsage.contextWindow` and `rate_limit_event`, Codex from the session file's `token_count` and
  agy from `result.usage`. On refresh in Usage the quota is fetched directly without using up quota:
  Claude via `claude -p … /usage` (`usage_report`), Codex via `codex app-server`
  (`account/rateLimits/read`, fallback from `~/.codex/sessions`) and agy via `agy usage --json`.
  Tokens per turn are saved locally in the `usage` table (not synced).
- v0.4: `AgentEvent` has an `Unknown` variant so that app and daemon of different versions tolerate new
  events. New `RunSpec` fields have `#[serde(default)]`; an old daemon ignores effort,
  workflow and side agent mode.
- v0.4.1: the helper agents' progress is saved in `tasks.log` as `Text:`/`Tool:`/`Error:`/`Failed:` entries
  (continuation lines indented two steps, at most 100 kB) and shown in the agent view. The sidebar shows
  the tasks under the chat; chats with running helper agents expand by themselves.
- v0.4.1: Summarize runs the chat's provider with a fast model (Claude: Haiku), effort low, without
  tools, on a compilation of the chat and the helper agents. The result is not saved.
- v0.4.1: automatic updating with `curl`/`tar` (present in Windows 10+, macOS, Linux) against GitHub
  Releases, so that the app does not need a TLS library. Windows renames the running
  file to `.old.exe` (removed at the next start). The VM's installation script updates an
  existing daemon if the file differs and restarts it.
