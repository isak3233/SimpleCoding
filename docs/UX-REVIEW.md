# SimpleCoding – UX / Visual Review

Scope: the 11 screenshots in `/tmp/sc/shotsC` (1100×720) plus `crates/app/ui/main.slint`. No code was changed.
Pixel positions are read off the screenshots. Contrast ratios are estimates from those screenshots, so check them with a tool before shipping.
Priority: **P0** = this is why it "looks like crap" or is confusing; **P1** = clear polish/UX gain; **P2** = refinement.

## Root causes in one paragraph
Everything is stock Slint widgets with no design system behind them. `main.slint` uses at least 8 font sizes (11/12/13/15/16/18/20 plus the default), 3 font weights for headings (600/700/800), roughly 10 paddings (2–20px), 5 corner radii (4/6/8/10/12) and 6 different text opacities (.55–.8). Colors are hard-coded (`#3b82f6`, `#ef4444`, `#8b5cf6`) and ignore the theme. The header strip carries 6 unrelated controls. Several key actions (new chat, delete chat) have no visible label. Fix the tokens first (items 9–11) and most of the visual roughness goes away.

---

## P0

### 1. Chat header / toolbar is crowded and has no hierarchy — *main, dark, yolo, tooltip*
- **Problem:** One row holds the "Leader" label, 2 ComboBoxes, the target label (`Local · /demo/SimpleCoding`), a checkbox, a switch and a switch label. At 1100px it already runs edge to edge (the YOLO label ends at x=1090). At the declared `min-width: 760px` there is about 490px for ~700px of controls, so it will overlap or clip. Two `horizontal-stretch: 1` spacers fight each other. `chat-title` is declared but never shown, so the chat has no title.
- **Fix:**
  - Use a two-tier header.
  - Row 1 (height 44px, padding 0 16px) holds the chat title (15px/600, elided) on the left and a "⋯" / status area on the right.
  - Row 2 (height 36px) is a quiet toolbar with `Agent [Codex ▾]  Model [GPT-6.3 Astra ▾]`, then a flexible gap, then `Full access` on the right. Drop the word "Leader" and use "Agent".
  - Move the target (`Local · /demo/SimpleCoding`) into row 1 as a 12px secondary-colour subtitle under the title, or into the sidebar project row.
  - Put Remote Control in Settings or an overflow menu, because it is rarely used.
  - Add a 1px bottom divider (`Palette.foreground` at 10% alpha).

### 2. Two toggles that look and behave differently, with jargon labels — *main, yolo*
- **Problem:**
  - "Remote Control" is a square CheckBox. Its label sits about 8px higher than the neighbouring text (checkbox centre y≈19, other text y≈27).
  - "Full access (YOLO)" is a Switch. Mixing the two controls in one row is inconsistent.
  - "YOLO" is slang, and "Remote Control" does not say what it controls. Both are explained only by a hover tooltip.
- **Fix:**
  - Use Switches for both.
  - Align them on one vertical centre line (all toolbar items 32px high, `alignment: center`).
  - Rename "Full access (YOLO)" to **"Auto-approve all actions"**. The danger wording stays in the banner and tooltip.
  - Rename "Remote Control" to **"Allow remote access"** with a sub-line: "Lets other devices drive this chat."
  - Give the label ~8px of gap from the switch and make it 13px/400.

### 3. The most important action – "New chat" – is invisible — *main, dark*
- **Problem:** Starting a chat is only possible through a 14px "+" glyph at the right of the project row (x≈227). It has no border, label or hover background, and it is not aligned with the gear button above it (gear centre x≈220, plus centre x≈227). Delete is a hover-only "x". A first-time user cannot find either.
- **Fix:**
  - Add a full-width **"+ New chat"** button (32px high, primary) at the top of the sidebar under the app title. Show "Ctrl+N" as a right-aligned 11px hint inside it.
  - Keep the project "+" as a 24×24 icon button with a hover background, right-aligned to the same 8px gutter as the gear.
  - Show the delete "x" or a "⋯" menu at 40% opacity even when not hovered, and at 100% on row hover.

### 4. Running state looks broken, not "busy" — *running*
- **Problem:**
  - ComboBoxes lose their border and chevron and read as plain text.
  - The "Remote Control" label disappears and only a grey square remains at x≈816.
  - The "Add project" button text is nearly invisible (disabled colour on a disabled grey fill).
  - The composer shrinks (1030→1008px) when Send is swapped for the wider Stop button, so the layout jumps.
  - Nothing says why the controls are locked, or that the agent is working.
- **Fix:**
  - Keep disabled controls at 50% opacity but keep their border and chevron.
  - Fix the disabled label colour (≥3:1 against the sidebar).
  - Give Send and Stop the same fixed width, **88px**, and the same height.
  - Make Stop a red-outlined button (text and icon `#b91c1c` light / `#f87171` dark).
  - Add a 2px animated or solid blue progress line at the bottom of the header, plus a "Codex is working…" line above the composer.
  - Add a tooltip or inline note on locked controls: "Locked while the agent runs".

### 5. Settings: no sections, footer scrolls away, button row is off — *settings*
- **Problem:**
  - Settings is a 640×660 card holding 7 topics (Agents, Default leader, Server, VMs, Shortcut). Section titles are 13px/600, the same weight as field labels, so there is no hierarchy.
  - Nothing separates the sections. Vertical gaps are a uniform 8px, so "Applies only to new chats." sits as close to the next heading as to its own field.
  - Save / Sync now / Close are three equal-stretch buttons (187/212/192px wide). Save is narrower than the others.
  - The footer is inside the ScrollView, so at the 480px min-height the Save button is off-screen.
  - "Close" means "discard pending edits", but the VM section saves immediately, so the save model is mixed.
- **Fix:**
  - Group the content into 4 titled sections: Agents, Chat defaults, Sync, Remote machines (VMs) and Shortcuts. Section title: 15px/600, 24px above, 8px below, with a 1px divider line (10% alpha).
  - Field label: 12px/600. Help text: 12px at 65% opacity, 4px under its field.
  - Pin a footer outside the ScrollView: 56px high, top border, right-aligned buttons with auto width and min-width 88px.
  - Order: `Sync now` (ghost, left), then `Cancel`, then `Save` (primary). Rename Close to **Cancel**.
  - Show a "Saved ✓" message next to Save.
  - Settings title: 18px/600 plus an "×" close button at the top-right of the dialog.

### 6. Dialogs are the wrong size for their content — *add-vm, remote-folder, switcher, settings*
- **Problem:**
  - Add VM is a fixed 550×530 card, but its content ends at y≈510, leaving ~115px of dead white/black below the buttons. The Cancel / Save VM buttons float mid-card.
  - Choose a VM folder is also 550×530. The list is a fixed 320px for 3 rows, so about 200px is empty, and the action buttons are another ~60px above the bottom edge.
  - The Ctrl+K switcher is 520×420 for 2 rows (~70% empty).
  - Settings uses `height: parent.height - 60px` regardless of content.
- **Fix:**
  - Size to content: dialog `height` = content `preferred-height + padding`. Use `min-width: 480px`, `max-width: 560px` and `max-height: parent - 48px`.
  - Make the footer a dedicated row (56px, top divider) that is always bottom-anchored.
  - Folder-picker list: `min-height: 160px`, `max-height: 320px`, scrolls when needed, so a 3-row list gives about a 250px dialog body.
  - Switcher: height = input (44px) + min(rows×44px, 320px) + 16px.
  - Use one radius (12px), one backdrop alpha (`#00000066`) and one drop shadow for all dialogs. Today Settings has no shadow, the switcher has one, the radius is 10 vs 12, and the backdrop is #…60 vs #…80.

### 7. Remote folder picker doesn't read as a file browser — *remote-folder-light/dark*
- **Problem:**
  - Each folder is a full-width Button with centred text. The ">" chevron is attached to the left of the centred label, so every row has a different x offset (Documents x≈517, projects x≈527, src x≈540).
  - Rows touch with 0px gap, so borders double up.
  - The title "Choose a VM folder" does not say which VM, "Up" is a bordered button next to a plain path, and the primary button "Choose folder" does not say what will be chosen.
- **Fix:**
  - Render rows as list items: 36px high, 12px left padding, a folder icon (16px) at x=12, the name left-aligned at x=36, and a "›" at the right edge (12px inset). Hover background at 8% alpha, no border, 1px separator at 6% alpha.
  - Breadcrumb bar (36px): `[↑] /home/alex` in a mono 12px font. Make "Up" an icon button with a tooltip.
  - Title: **"Choose a folder on *Build machine*"** (VM name). Subtitle: the current path.
  - Primary button: **"Choose /home/alex"** (elide the middle if it is long). Double-clicking a row opens it. Add a "Loading…" row while `busy`.

### 8. Empty states are missing or too weak — *main, dark, settings, switcher*
- **Problem:**
  - A user with no projects sees a blank sidebar and a grey "Add project" button.
  - The main pane shows "Select a chat or add a project." while the full toolbar (Leader, model, YOLO) is still active, with nothing to act on.
  - A chat with no messages is a blank area.
  - The "Virtual machines" list is blank in Settings.
  - Search results and the switcher have no "no matches" state.
- **Fix:**
  - **Sidebar, no projects:** centred 13px text "No projects yet", 12px secondary "Add a folder to start chatting with an agent", plus a primary "Add project" button. Hide the search box until at least one chat exists.
  - **Main, no selection:** hide the toolbar. Show a 48px icon, 18px/600 "Welcome to SimpleCoding", 13px text "Add a project, then start a chat." and two buttons: `Add project` (primary) and `New chat`. Put the shortcuts in a 3-row table (key chips on the left, 12px description on the right) instead of one dot-separated line.
  - **Empty chat:** "Describe a task for Codex. It can read and edit files in `/demo/SimpleCoding`." with 2–3 clickable example prompts.
  - **VMs:** "No remote machines yet. Add one to run agents on a server over SSH."
  - **Search or switcher with 0 hits:** "No chats match '<query>'".

---

## P1

### 9. Typography scale is arbitrary — *all*
- **Problem:** Sizes in use: 11, 12, 13 (tooltip), default (~13/14), 15 (app title), 16 (empty state, h), 18 (Settings), 20 (dialogs). Weights: 600, 700, 800. The app title, "Settings" and "Add VM" are three different heading styles.
- **Fix:** Define four sizes: **11** caption, **12** secondary/help, **13** body, **15** section/title, **18** dialog title. Use two weights only: 400 and 600 (drop 700/800). Chat markdown `h` is 16px/700, which becomes 15px/600. Code is 12px mono. Line height is 1.4 for body. Dialog titles are all 18/600, and the app title is 15/600. Make these a `global Type {}` so there is one place to edit.

### 10. Spacing, radius and opacity have no scale — *all*
- **Problem:** Paddings seen: 2, 3, 4, 6, 8, 10, 12, 14, 16, 20. Radii: 4, 6, 8, 10, 12. Text alpha: .55, .6, .65, .7, .75, .8.
- **Fix:**
  - Spacing: **4 / 8 / 12 / 16 / 24** (nothing else).
  - Radius: **6** for controls, **8** for cards and bubbles, **12** for dialogs.
  - Text alpha: **secondary 70%**, **tertiary 55%**, and never below 65% for text under 13px.
  - Control height: **32px** everywhere (inputs, buttons, combos). Today the combo is 32px, the Settings buttons are ~32px and the Add-project button is ~32px, but the composer is 44px and the folder rows are 38px.
  - Sidebar padding 12px, content padding 16px.

### 11. Contrast problems in light theme — *main, running, yolo*
- **Problem (estimated):**
  - "running…" in `#3b82f6` on a light card is about 3.5:1 (below the 4.5:1 for 12px text).
  - The "Error" title in `#ef4444` on pink `#ef44441f` is about 3.3:1.
  - 11px secondary lines at 55% alpha (sidebar subtitles, "Changes saved locally.") are about 4:1 on the `#f0f0f0` sidebar.
  - The disabled Send button is grey text on a grey fill, almost unreadable.
  - The purple task card uses `#8b5cf6`, which is unrelated to the rest of the palette.
- **Fix:**
  - Pick light/dark pairs: info `#1d4ed8` / `#60a5fa`; danger text `#b91c1c` / `#f87171`; success `#15803d` / `#4ade80`; warning `#b45309` / `#fbbf24`. The code already does this for the VM `feedback` text, so reuse it everywhere.
  - Raise secondary text to ≥70% alpha.
  - Disabled Send: fill 12% foreground, text 45% foreground, and keep its 88px width.
  - Replace the purple task card with the neutral card style (item 14).

### 12. Dark theme: borders and surfaces blend into each other — *dark, add-vm-dark, remote-folder-dark*
- **Problem:**
  - The sidebar (~`#2a2a2a`), the main area (~`#1e1e1e`), inputs and cards differ by only a few lightness points. Input borders are ~`#3a3a3a` on `#1e1e1e` (about 1.5:1, below the 3:1 non-text guideline), so fields and rows nearly vanish.
  - In Add VM, the empty placeholder "Default SSH keys" is nearly as bright as the real value "Build machine", so users can't tell which fields are filled.
  - The user bubble is a muddy navy and the error card a muddy brown (the tint alphas are too low in dark).
  - The primary button changes colour (`#0b5cb8` light → cyan `#5bc8ff` dark), which makes the two themes feel like different apps.
- **Fix:**
  - Surfaces: app `#1b1b1b`, sidebar `#232323`, cards `#262626`, inputs `#2c2c2c`, borders `#444` (≥3:1 for input borders), hover `#ffffff0f`.
  - Placeholder text at 45% alpha, values at 100%.
  - Use one accent family in both themes (`#2563eb` light / `#3b82f6` dark with white text, ≥4.5:1).
  - Dark user bubble `#3b82f633` with a 1px `#3b82f666` border. Dark error card `#ef444426` with a `#ef444466` border.

### 13. Message list: inconsistent alignment, no roles — *main, running*
- **Problem:**
  - Inner text starts at x=270 for bubbles, x=268 for the task card and x=262 for "Changes saved locally." (padding 10 / 8 / 2). The card edges are at x=260, so there are three different left edges.
  - The user message is a full-width blue box with no "You" label, and the assistant reply is bare text. A long conversation will look like one grey stream.
  - Lines run the full pane width (~800px), which is too long to read.
  - Vertical rhythm is 6px between items regardless of role.
- **Fix:**
  - One internal padding of **12px** for every bubble and card (info lines use 0 left padding and align to the card edge x=260 or the text x=272, not 262).
  - Add a 12px/600 role label above each message: "You" and "Codex".
  - Cap the transcript column at **760px**, centred.
  - Use 16px gaps between turns and 8px inside a turn.
  - Right-align user messages in a 560px-max bubble, or keep the full-width tint but add the label.

### 14. Tool / diff / task cards are grey-on-grey and under-styled — *main, running*
- **Problem:**
  - The "Edit" card (`#80808012`) holds a code box (`#80808018`) in almost the same grey, so the nesting is invisible.
  - The diff lines `- let title…` and `+ let title…` are plain text. The `add`/`del` kinds exist in the code (green/red tints) but are not used here.
  - The file path `src/chat.rs` is plain 13px text, the "running…" label is blue text with no spinner, and the "Task for Claude Code · done" card uses an unrelated purple.
  - The chevron is at the left for tools and at the far right for tasks.
- **Fix:**
  - Card: 1px border at 14% alpha, no fill (or fill 4%). Code well: fill 8%, radius 6px, mono 12px.
  - Colour diff lines: add `#22c55e26` with a green "+" gutter, delete `#ef444426` with a red "−" gutter.
  - File path as a mono 12px chip.
  - Show a 12px spinner or pulsing dot next to "running…".
  - Header row (32px): chevron at the left (both card types), title 13/600, status pill at the right: 11px, radius 10px, status-colour text on 12%-alpha background, e.g. a green "Done" pill.
  - Task card: same neutral card plus the status pill. Drop the purple.

### 15. Composer and primary button clarity — *main, running*
- **Problem:**
  - The input is a flat white box with a hairline border, and the 32px Send button is bottom-aligned next to a 44px-high input, so the heights do not match.
  - The disabled Send is a pale grey rectangle (see item 11).
  - The placeholder "Enter a task… (Enter to send, Shift+Enter for a new line)" is 55px of instruction crammed into the field and disappears while typing.
  - There is no hint of which agent/folder will receive it.
- **Fix:**
  - Composer = one 12px-radius container (min-height 56px, 12px padding, 1px border; focus border = accent) with the TextEdit inside.
  - The **Send** button (accent fill, 32px, 88px wide) sits inside the container at the bottom-right. The icon is an arrow-up with the label "Send".
  - Placeholder: "Describe a task for Codex…". Under the field, a 11px tertiary line: "Enter to send · Shift+Enter for new line" at the right and "Codex · GPT-6.3 Astra · Local" at the left.
  - Disabled state per item 11.

### 16. Full-access (YOLO) safety UX — *yolo, tooltip*
- **Problem:**
  - Enabling it only shows a red bar, which also pushes the entire chat down by 36px (layout jump). White on `#b3261e` is fine (~6:1), but the bar uses the same 28px height as nothing else in the app.
  - The toggle has no confirmation. The explanation ("Only use in folders you trust") appears only in a tooltip.
  - The tooltip (310px wide, right-aligned) overlaps the banner location and the first message.
- **Fix:**
  - First enable → confirmation dialog: "Allow the agent to run commands, edit and delete files and push without asking?" with Cancel and a red "Enable full access" button; add a "Don't ask again" checkbox.
  - Make the banner a fixed 32px, dismiss-free strip that is always reserved (or overlay it) so nothing jumps. Text: "Full access is on – the agent will not ask before acting." with a "Turn off" link at the right.
  - Colour the toggle track red/amber while on.

### 17. Sidebar rows: three left edges and inconsistent heights — *main, dark*
- **Problem:**
  - The search box starts at x=8, the project title at x=14, the status dots at x=22–26 and chat titles at x=36. The selected-row highlight begins at x=8, which is yet another edge.
  - The project row is 46px and chat rows 44px.
  - The subtitle "Codex · waiting" uses "waiting" for idle chats, and the grey dot equals "idle" and "cancelled" in some palettes.
  - The title "SimpleCoding" in the sidebar header looks like a project name, because the demo project has the same name.
- **Fix:**
  - A single 12px sidebar gutter. Project row: 32px high, a ▸/▾ disclosure at x=12, name at x=32 (13/600), count badge or "+" at the right (24px target, inset 8px).
  - Chat row: 40px high, status dot at x=28 (8px), title at x=44 (13/400, elide), subtitle 11px secondary below.
  - Selected row: fill accent at 14% alpha plus a 2px accent bar on the left edge.
  - Rename "waiting" to **"Idle"** (and show a spinner for running).
  - Header: app name 15/600 with a 24px icon button for settings (no border until hover). Put the project's folder path in the tooltip, as now, not in a second visible line (it duplicates the target).

### 18. Settings content: jargon and weak affordances — *settings*
- **Problem:**
  - "Leader", "Server (sync)", "Token", "Daemon port" and "Agents: [Local ▾]" are unexplained. The dropdown next to "Agents" is a target selector, but it looks like a filter.
  - The shortcut field shows a grey placeholder `CmdOrCtrl+Shift+Space` and no value, so the user can't tell what the current shortcut is.
  - The "Check again" / "Log in" / "Copy command" / "Install" buttons have different widths and positions per row, so the right edge is ragged.
  - Missing-agent rows show a red "x" which reads as an error, not a normal "not installed yet".
- **Fix:**
  - Rename: "Leader" → "Agent"; "Default leader for new chats" → "Default agent for new chats"; "Server (sync)" → "Sync server"; "Daemon port" → "Agent service port (on the VM)".
  - Agents section: label the dropdown "Run agents on:" and put it in the section header row, with "Check again" right-aligned.
  - Table: icon (16) | name (120) | status (flex) | actions (right-aligned, 96px min-width buttons).
  - Use ✓ green / ⚠ amber for "Not logged in" / "Not installed" (red only for real errors).
  - Pre-fill the shortcut field with the actual value, show it as key chips, and add a "Record" button.

### 19. "SSH host" field is a hacked composite — *add-vm-light/dark*
- **Problem:** The code stacks a ComboBox and a LineEdit in one Rectangle. Visually it looks like one wide combobox with a divider at x≈768 and a chevron at the far right, so it is unclear that you can type `user@host` or pick an alias.
- **Fix:**
  - Use a LineEdit (height 32px) with a 32×32 "▾" icon button inside its right edge that opens the alias list.
  - Placeholder: "user@host or an alias from ~/.ssh/config".
  - A 12px help line: "We use your normal SSH keys unless you set a key file."
  - Make "Test connection" a secondary button and "Install SimpleCoding on VM" a secondary button with an info line. Move both into a "Connection" group, so the footer has only Cancel / Save VM.
  - Show test/install results as a status line with an icon (spinner / ✓ / ✕), not just coloured text.

### 20. Stacked modals with mismatched style — *add-vm-light/dark*
- **Problem:** Add VM opens on top of Settings, and both are visible (Settings is dimmed only ~40%). The two cards have different radii, widths (640 vs 550) and offsets, so it looks like layered clutter. Text from the Settings fields (`Applic…`, `Serve…`) peeks out around the top dialog.
- **Fix:**
  - Either replace the Settings card with the VM form (a page-style "← Back to Settings") or darken the stack: second backdrop `#00000099` and a 12px blur-free 24px shadow.
  - Align the edges: same width as Settings (min 520px) and centre both on the window.

### 21. Ctrl+K switcher: highlight and keys are misleading — *switcher*
- **Problem:**
  - The highlighted row is the *currently open* chat, but Enter selects the *first row of the results*, and there are no Up/Down keys.
  - The input has a thick blue underline while no other field in the app does, and the input is inset 2px differently from the list rows (302 vs 300).
  - There is no hint of how to use it.
- **Fix:**
  - Keep a separate "active row" index: Up/Down move it, Enter opens it, Esc closes. Highlight the active row with the selection style and show the current chat with a "Current" tag.
  - Use the standard 32px input style (full border, focus ring), a search icon at the left, and a footer hint (11px): "↑↓ to move · Enter to open · Esc to close".
  - Rows: 44px, same layout as sidebar chat rows. Add the project name in the subtitle only, not three " · " parts.

---

## P2

### 22. Status text and error card feel disconnected — *main*
- **Problem:** "Changes saved locally." sits between the transcript and the task card in 11px grey at x=262. It looks like an orphaned log line, not a status. The Error card ("Quota exhausted. Try again at 14:00.") has no action.
- **Fix:**
  - Move transient status into a dedicated 24px status strip directly above the composer (left-aligned at the composer's text edge), with an icon.
  - Error card: add a "Retry" button and, for quota errors, "Switch agent" (a dropdown of the other agents); icon 16px, title 13/600 in the accessible danger colour (item 11), body 13px at 100%.

### 23. Inline "Add project" form in the 250px sidebar — *code*
- **Problem:** Clicking "Add project" replaces the button with a stack: path field, Browse…, a ComboBox for the target (below Browse, though it decides what Browse does), the error text, Add/Cancel. The order is backwards and the form is cramped at ~234px.
- **Fix:**
  - Open a standard 440px dialog instead: (1) "Where is the folder?" segmented control `This computer | <VM names>`; (2) path field + "Browse…" on one row; (3) the error line; (4) Cancel / **Add project** footer.
  - Pre-select the last used target. If Add is clicked with an empty path, show an inline "Choose a folder first".
  - After success, select the new project and focus the composer.

### 24. Tooltips as the only documentation — *tooltip, code*
- **Problem:**
  - Nearly every control has a hover tooltip, which means the labels themselves were not good enough (and touch/keyboard users never see them).
  - The tooltip is a 310px light box with 13px text, placed under the target. In the screenshot it covers the first message and the YOLO banner location. The 500ms delay is okay.
  - Some tooltips are long (30+ words).
- **Fix:**
  - Fix the labels first (items 2, 3, 18); then keep tooltips only for icon-only buttons (gear, +, ×, ↑) and for explaining disabled states. Max ~12 words, 12px.
  - Add accessible labels to icon buttons. Size the tooltip to `max-width: 260px`, radius 6px, background foreground at 92%, with an 8px offset from the control and edge-aware flipping (as now).

### 25. Minor polish bundle — *various*
- **Sidebar background vs main (light):** `#f0f0f0` vs `#fafafa` is only just distinguishable. Add a 1px vertical divider (`foreground` at 10% alpha) at x=250 and make the sidebar `#f3f4f6`.
- **Gear button** has a heavy 32px bordered square, while the "+" next to it is bare. Use one icon-button style (28px, radius 6px, hover fill 8%).
- **Hit targets:** icons smaller than 24×24 (project "+", row "×" at 20px) → raise to 28px with the icon at 16px.
- **Scrollbars:** ListView and ScrollView use the default bar with `padding-right: 12px` on the chat list only. Use 8px overlay-style bars everywhere and a constant 8px right gutter.
- **Window title / header:** show the chat title in the window title bar (`SimpleCoding – <chat title>`).
- **Number inputs:** "Daemon port" is a free text field. Constrain it to digits and show "7879 (default)" help.
- **Focus rings:** none are visible in the screenshots except the switcher. Add a 2px accent focus ring (`accent` at 60%) on all inputs, buttons and rows for keyboard users.

---

## Suggested order of work
1. Tokens: type scale, spacing, radius, theme-aware status colours (9, 10, 11, 12). About half a day, and it changes the look everywhere.
2. Header restructure + toggles (1, 2) and sidebar "New chat" (3, 17).
3. Dialog system: sizing, footers, scroll behaviour (5, 6, 7, 19, 20).
4. Empty states and running state (4, 8).
5. Messages, cards, composer (13, 14, 15, 22).
6. Safety/clarity extras: YOLO confirm, switcher keys, Add-project dialog, tooltip trimming (16, 21, 23, 24, 25).

## Phase D follow-up

1. fixed — Chat title and target above the agent and model toolbar.
2. fixed — Matching switches, with remote access in Settings.
3. fixed — Labeled New chat button and visible delete controls.
4. fixed — Locked pickers, progress line, working status and fixed-width Stop.
5. fixed — Sectioned Settings with a pinned footer and save feedback.
6. fixed — Shared dialog surfaces and content-based sizing.
7. fixed — Named VM, path, folder rows, loading feedback and destination action.
8. fixed — Welcome, no chats, empty conversation, no VMs and no matches.
9. fixed — Shared type scale and heading weights.
10. fixed — Shared layout, radius and control tokens.
11. fixed — Theme-aware semantic text and disabled states.
12. fixed — Distinct dark surfaces, field outlines and tinted messages.
13. fixed — Centered transcript with role labels and consistent insets.
14. fixed — Neutral cards, status pills, activity dots and colored patches.
15. fixed — Framed composer with persistent destination and keyboard hints.
16. fixed — Confirmation, session-only opt-out, reserved warning and Turn off.
17. fixed — Sidebar gutter, selection marker, compact rows and Idle label.
18. fixed — Agent actions, clearer labels, shortcut keys and recording.
19. fixed — Separate SSH alias picker and connection feedback.
20. fixed — VM editing replaces the Settings surface.
21. fixed — Keyboard selection, Current tag, search icon and key hints.
22. skipped: retrying a stored error could repeat side effects. The transcript has no reliable link from an error to a retryable request. Live status sits above the composer.
23. fixed — Target-first project dialog with validation and composer focus.
24. fixed — Compact tooltips and accessible icon labels. All controls retain hints as requested.
25. fixed — Sidebar divider, icon targets, window title, numeric port and focus indicators. Scrollbars retain Slint’s platform behavior.
