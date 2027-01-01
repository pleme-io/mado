# growing: what mado is made of, what it leaves to others, and how something new comes in

Rendered by `shinchoku why render growing.b`, never edited. Long form: [`CLAUDE.md`](../CLAUDE.md), [`docs/BLUE-WORLD.md`](../docs/BLUE-WORLD.md), [`docs/MACRO-VOCABULARY.md`](../docs/MACRO-VOCABULARY.md)

```mermaid
flowchart LR
  classDef chosen fill:#1565c0,color:#fff
  classDef measured fill:#2e7d32,color:#fff
  classDef read fill:#a5d6a7,color:#000
  classDef assumed fill:#ef6c00,color:#fff
  classDef word fill:#eceff1,color:#000
  growing_tear_owns_panes["tear-owns-panes"]:::chosen
  growing_blue_for_what_is_new["blue-for-what-is-new"]:::chosen
  growing_blue_away_from_the_window["blue-away-from-the-window"]:::chosen
  growing_session["session"]:::word
  growing_pane["pane"]:::word
  growing_attach["attach"]:::word
  growing_world["world"]:::word
  growing_pane["pane"] --> growing_tear_owns_panes
  growing_session["session"] --> growing_tear_owns_panes
  growing_world["world"] --> growing_blue_for_what_is_new
  growing_world["world"] --> growing_blue_away_from_the_window
  growing_pane["pane"] --> growing_session
  growing_pane["pane"] --> growing_attach
  growing_session["session"] --> growing_attach
```

## What we believe

🧭 chosen by us · 🟢 measured by us · 📖 read in a source · ⚠️ assumed, not shown yet · 🔎 asked at its source

| | belief | says | because | falls when | |
|---|---|---|---|---|---|
| 🧭 | **tear-owns-panes** | mado shows one pane; tear owns the panes, the tabs and the sessions | tear held them correctly already; about 1,621 lines left mado (commits bdb8721 and f26bb00, 2026-05-17) |  | v1 · 2026-05-17 · seen 2027-01-01 |
| 🧭 | **shared-window-loop** | madori owns the window and its loop, and mado answers its events | every GPU program of the house needs the same 200 lines or so: event loop, GPU start, render loop, input (CLAUDE.md, 2026-03-08) |  | v1 · 2026-03-08 · seen 2027-01-01 |
| 🧭 | **known-parser** | the crate `vte` reads the escapes | Alacritty uses it, it reads DCS, OSC and APC correctly, and it is easy to extend (CLAUDE.md, 2026-03-08) |  | v1 · 2026-03-08 · seen 2027-01-01 |
| 🧭 | **shared-gpu-parts** | the device, the text and the shader set-up come from garasu | all GPU programs of the house share these parts (CLAUDE.md, 2026-03-08) |  | v1 · 2026-03-08 · seen 2027-01-01 |
| 🧭 | **tables-not-derives** | a table of cases is written once and makes the code that reads and reports them; other methods stay hand-written | the table of DEC modes stood in three copies, and mode 12 was in one of them alone, so a report was wrong (commit 901dc17, 2026-07-09) | 🔎 a mode is set in one place and reported in another way | v1 · 2026-07-09 · seen 2027-01-01 |
| 🧭 | **system-through-objc2** | mado calls macOS through objc2, and unsafe code belongs in a few named places | CLAUDE.md, 2026-03-09; docs/ROADMAP.md wants one permission for each such place, and a compiler that refuses the rest (2026-10-24) |  | v1 · 2026-03-09 · seen 2027-01-01 |
| 🧭 | **blue-for-what-is-new** | a new setting or script of a person is written in blue, and YAML keeps working | commit 0cead22 and docs/BLUE-WORLD.md, 2026-11-03 |  | v1 · 2026-11-03 · seen 2027-01-01 |
| 🧭 | **only-live-state** | a script inside mado does only what needs the live state of mado | the grid, the selection, the blocks and the input of a pane are out of reach for a shell (CLAUDE.md, 2026-05-31) |  | v1 · 2026-05-31 · seen 2027-01-01 |
| 🧭 | **blue-away-from-the-window** | blue never runs on the render loop, and `mado.b` runs in a child that can be killed | a budget of steps stops a loop, and does not stop one long native call (docs/BLUE-WORLD.md, 2026-11-03) | 🔎 code in `mado.b` holds the window | v1 · 2026-11-03 · seen 2027-01-01 |
| 🧭 | **refused-alone** | a bad entry is refused alone and by name, and the entries beside it stand | `mado.b` (2026-11-03), the keys of the picker (2026-12-24) and the panels (2026-12-31) all do so (docs/BLUE-WORLD.md, docs/PICKER.md, docs/PANELS.md) | 🔎 one bad field in `mado.b` costs the fields beside it | v1 · 2026-11-03 · seen 2027-01-01 |

## What we turned down

| not this | because | we chose |
|---|---|---|
| panes, tabs and windows kept in mado | it was a second copy of what tear does, and it drifted (docs/ROADMAP.md) | tear-owns-panes |
| winit alone | each program would hold those lines again | shared-window-loop |
| a parser of our own | many months of work, and little gain at the end | known-parser |
| wgpu alone | the same parts would be built again in each program | shared-gpu-parts |
| a derive for every getter, setter, builder and predicate | four were weighed and none fits: they change signatures and add methods that nobody uses (docs/MACRO-VOCABULARY.md) | tables-not-derives |
| Rhai as the script language | its functions had no hold on the real terminal, and one engine for scripts is enough (removed on 2026-05-31, commit 25fa7d4) | blue-for-what-is-new |
| a general language for automation in the terminal | files, git and processes are the work of a shell, and mado must not do them a second time | only-live-state |
| a budget of steps and nothing more | one native call, such as a huge `range`, is not stopped by it | blue-away-from-the-window |

## The words

| word | means | not to be taken for | held by | also called | |
|---|---|---|---|---|---|
| **session** | the panes that tear keeps together under one name | a window of mado, which shows one pane of it and may close before it | tear: tear-types, praca |  | v1 · 2026-05-17 · seen 2027-01-01 |
| **pane** | one shell with its screen; tear owns it, and a window of mado shows one | a panel, which is text in a corner and runs nothing | tear: tear-core |  | v1 · 2026-05-17 · seen 2027-01-01 |
| **attach** | to show a pane of tear in this window and to send it the keys | to start a session; attach starts nothing | src/gui_tear_attach.rs |  | v1 · 2026-05-17 · seen 2027-01-01 |
| **world** | what `mado.b` declares: values, keys and commands, laid over the YAML | the configuration, which is what is in force after all layers | src/world.rs |  | v1 · 2026-11-03 · seen 2027-01-01 |

## How it changed

| | day | what | now says |
|---|---|---|---|
| ➕ | 2026-11-03 | world | what `mado.b` declares: values, keys and commands, laid over the YAML |
| ➕ | 2026-11-03 | refused-alone | a bad entry is refused alone and by name, and the entries beside it stand |
| ➕ | 2026-11-03 | blue-away-from-the-window | blue never runs on the render loop, and `mado.b` runs in a child that can be killed |
| ➕ | 2026-11-03 | blue-for-what-is-new | a new setting or script of a person is written in blue, and YAML keeps working |
| ➕ | 2026-07-09 | tables-not-derives | a table of cases is written once and makes the code that reads and reports them; other methods stay hand-written |
| ➕ | 2026-05-31 | only-live-state | a script inside mado does only what needs the live state of mado |
| ➕ | 2026-05-17 | attach | to show a pane of tear in this window and to send it the keys |
| ➕ | 2026-05-17 | pane | one shell with its screen; tear owns it, and a window of mado shows one |
| ➕ | 2026-05-17 | session | the panes that tear keeps together under one name |
| ➕ | 2026-05-17 | tear-owns-panes | mado shows one pane; tear owns the panes, the tabs and the sessions |
| ➕ | 2026-03-09 | system-through-objc2 | mado calls macOS through objc2, and unsafe code belongs in a few named places |
| ➕ | 2026-03-08 | shared-gpu-parts | the device, the text and the shader set-up come from garasu |

2 older: `shinchoku why changed growing.b`.
