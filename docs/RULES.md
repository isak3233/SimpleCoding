# Agent rules

The **Agent rules** view reads, creates, edits and deletes the instruction files the agents
read. On the desktop it is in the chat's **⋯** menu and in Settings; on the phone it is in Settings.

## Which files each agent reads

Checked on 2026-12-31 by putting a marker line in each file in temporary folders and looking
at what the agent put in its prompt. No real user files were used.

| Agent | Global | Project |
|---|---|---|
| Claude Code 2.1.358 | `~/.claude/CLAUDE.md` (`CLAUDE_CONFIG_DIR/CLAUDE.md` if set) | `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`. `AGENTS.md` **only** if none of those exist |
| codex-cli 0.180.0 | `$CODEX_HOME/AGENTS.override.md`, else `AGENTS.md` | `AGENTS.override.md`, else `AGENTS.md` |
| agy 1.6.6 (Antigravity) | `GEMINI.md` and `AGENTS.md`, both in `~/.gemini` and in `~/.gemini/config` (all are read) | `GEMINI.md`, `AGENTS.md`, `.agents/GEMINI.md`, `.agents/AGENTS.md` (all are read) |

How it was checked:

- Claude: `claude -p` against a local server that records the request (`ANTHROPIC_BASE_URL`).
  Same as <https://code.claude.com/docs/en/memory>.
- Codex: `codex debug prompt-input`, which renders the prompt without calling a model. Same
  as <https://developers.openai.com/codex/guides/agents-md>.
- Antigravity: `agy -p` with a temporary home folder, an API key login and a local server in
  place of the model. See <https://antigravity.google/docs/rules/>.

Size limits shown as warnings: Codex stops after 32 KB in total, Antigravity cuts a file
after 24,000 bytes. The editor itself takes up to 64 KB, like workflows.

Not covered: `.claude/rules/*.md`, `.agents/rules/*.md`, Codex's
`project_doc_fallback_filenames`, and rule files in parent or sub folders.

## Extra subscriptions

An extra account has its own config folder (`sc_core::config::account_env`), so its chats
read a different global file. Claude reads the account's `CLAUDE.md` *instead of*
`~/.claude/CLAUDE.md`; Codex and Antigravity likewise use the account's folder. These files
are listed as **Global · name** once the account folder exists. They are **not synced**
between computer and VM.

## Sync

The global files of the normal login are kept the same on the computer and every VM. Project
files are not synced. Sync runs when a VM connects, when the view is opened and after a save.

- A file that only one side has is copied to the other. It is never deleted for that reason.
- Different text on both sides without a shared history: the computer's text is used on both,
  and the VM's text is saved under **Kept copies**.
- A deletion follows only if both sides had the same text before. The text is kept as a copy.
- If one side has lost all the files (a reinstall), nothing is deleted.
- A file that is a link, too large or not UTF-8 is left alone on both sides.

Kept copies are in `rule-copies/` next to SimpleCoding's config file. No agent reads that
folder.

## Safety

- The protocol names a file by a fixed kind (`RuleFile`), never by a path. A phone names a
  computer's project by its id; the computer finds the folder.
- Links, and folders that lead outside the expected one, are refused.
- Every write needs the version that was read. If the file changed, nothing is written; the
  view keeps your text and offers to save it (keeping theirs as a copy) or load theirs
  (keeping yours as a copy).
- Writes are atomic and keep CRLF/LF and a BOM. Read-only files are refused.
- Changing a computer's files from the phone needs **Allow editing agent rules from the
  phone** in the computer's **Settings → Phone** (`allow_phone_rules`, off by default, separate from the
  workflow setting). Reading is always allowed for paired phones.
- On the VM the phone writes as it does with workflows: the paired phone already runs agents
  there.

## Older versions

A computer says `rules` in its capabilities. Without it the phone does not ask, and says to
update. A VM service that does not know the request answers `unknown variant`, which is shown
as "Update the agent service on the VM". A request without an answer times out.

## Code

`crates/core/src/rules.rs` (files, writes, protocol) and `rules/view.rs` (list and texts for
both apps), `crates/core/ui/rules.slint` (data for both views), `crates/app/src/app/rules.rs`,
`crates/app/src/remote/rules_sync.rs`, `crates/daemon/src/rules.rs`,
`crates/mobile/src/rules.rs`.
