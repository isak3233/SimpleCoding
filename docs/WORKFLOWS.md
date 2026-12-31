# Workflows and the leader flow

## Workflows

A workflow is a short Markdown file that says how the agent should work. You choose it per chat in
the *Workflow: …* list (or `/workflow <name>`), and it applies from the next message.

The files are here:

- `~/.config/simplecoding/workflows/*.md` (Windows: `%USERPROFILE%\.config\simplecoding\workflows`),
  shared by all projects.
- `<project>/.simplecoding/workflows/*.md`, only for local projects. A project file with the same name
  replaces the global one.

The global files are synced between the computer and each VM: when the app connects, after every change and
when the workflow dialog is opened. This also applies to deletions; a changed file wins over a
deleted one. If the same workflow has been changed on both sides, the computer's text is kept under the name, and the VM's
is saved as *Name (VM name)*. The projects' files are not synced.

You create, read, edit, delete and reset workflows directly in the desktop app via
*Edit workflows…* in the chat's workflow list or via *Settings → Workflows → Manage workflows…*
(the *Open folder* button in the dialog opens the folder on the computer). In edit mode you can also have
the default leader write or improve the text for you (*Write with AI* / *Improve with AI*); the reply
is inserted as an unsaved draft so that you can review it before you save. Built-in default files
(`leader.md`, `solo.md`, `second-opinion.md`) can be edited and reset with *Reset to default*.
Saved changes apply from the next message.

In the mobile app you reach workflows via *Settings → Workflows* (or via the workflow picker in an open
VM chat). There you can switch between the VM and connected computers to read, create, edit, delete
and AI-write global workflows (AI generation always runs on the VM). For computers, editing is
off by default and is turned on under *Settings → Allow editing workflows from the phone* on
the respective computer. In a new and an open VM chat you choose which workflow to use, and the change
applies from the next message.

The first line `# Name` becomes the name in the list, otherwise the file name. The rest is free text (max 64 KB).
Examples created the first time the app starts: `leader.md`, `solo.md` and `second-opinion.md`.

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

So the leader should primarily have other agents code (Codex, then Antigravity, then
Claude Sonnet) and only code itself when none of them can be used. A `leader.md` that has not
been changed since v0.4.x is automatically replaced with the new text when the app starts. If you have changed
the file, it is left untouched.

This is how the text is sent:

| Agent | How |
|---|---|
| Claude Code | `--append-system-prompt` (every turn, does not end up in the history) |
| Codex | `-c developer_instructions=…` (every turn) |
| Antigravity | before the prompt in an `<instructions>` block (agy has no flag for a system prompt) |

The app also always sends a short instruction about the question format (see `QUESTION_PROTOCOL` in
`crates/app/src/workflow.rs`), so that questions are shown as a question flow.

## Faster builds in all projects

Without anything being set up per project, all agents get, helper agents too:

- Rules for cheap verification (`crates/core/src/build_rules.rs`): `cargo check` while working,
  tests once for changed crates, `--release` only when needed and `cargo clean` only when you
  ask for it. Instructions from you or the project take precedence.
- `CARGO_PROFILE_DEV_DEBUG=0`, that is, less debuginfo. If you set the variable yourself, your
  value applies. It takes precedence over `[profile.dev] debug` in the project's `Cargo.toml`.
- A shared target folder for the helper agents' worktrees, one per repo:
  `~/.cargo/worktree-target/<repo>-<key>`. SimpleCoding writes
  `worktrees/<key>/.cargo/config.toml` in its data folder and does not touch an existing file.
  Parallel builds in the same repo wait for each other.
- The build cache is never cleared automatically, neither by SimpleCoding nor by the agents. You do that
  yourself when you want.

The helper agents' model and effort are chosen by the leader: `delegate_to_*` takes `model` and `effort`.
A workflow can therefore say e.g. "have Codex with effort high write the code".

## How the leader flow works today (v0.4.1)

The app was built so that a leader (e.g. Claude Opus) plans and has other agents do parts
of the work. This is how it goes today:

1. **One turn = one process.** When you send a message, the app starts the leader's CLI
   (`claude -p`, `codex exec` or `agy -p`) in the project folder, locally or on the VM through the daemon.
   Continuation uses the provider's own conversation id (`--resume` and equivalents).
2. **The leader gets delegation tools.** The app connects its own binary as an MCP server
   (`simplecoding mcp`) to the leader. It provides the tools `delegate_to_claude`,
   `delegate_to_codex`, `delegate_to_antigravity`, `list_agents` and `get_task_result`.
3. **The leader decides for itself when to delegate.** Without a workflow it only does so if you ask
   for it or if it thinks it is appropriate. With the *Leader* workflow it is told to plan,
   delegate code to Codex and review the result.
4. **The helper agent runs as its own process** with the task the leader wrote, in the project folder.
   If it changes files in a git repo it gets its own worktree on the branch `simplecoding/<id>`,
   so that several helper agents do not collide. The leader then merges the changes.
5. **Reply or task id.** The tool waits up to 50 seconds. If the helper agent is not finished,
   the leader gets a task id and can end its turn. The helper agent continues, the chat shows
   *Waiting for helpers* and you can write right away. When all are finished, or as soon as one
   fails, a new turn starts with the results. `get_task_result` fetches a result earlier.
6. **Limits:** at most 3 helper agents at the same time, 30 minutes per task, helper agents cannot
   delegate further, and they never get more permission than the chat (YOLO is inherited, never more).
   Stop kills the leader and all helper agents.
7. **You see everything:** each delegated task becomes a card in the chat, and the chat can be expanded in
   the sidebar. Click a helper agent to see its text, tools, errors and result live.
   **Summarize** summarizes what the leader and the helper agents are doing.

Current limitations:

- Antigravity as *leader* can only delegate after `agy mcp add simplecoding <path> mcp`.
- The leader chooses the helper agent's model; the app has no rule of its own for this beyond the workflow.
- The helper agent's worktree is not merged automatically.
- The leader and the helper agents do not share context. The helper agent only knows what the leader writes in
  the task.
