# The spec of mado on one page

Rendered by `blue run spec/render.b`, never edited. The source is [`shiyou/shiyou.b`](shiyou/shiyou.b), the plan is [`roadmap/`](../roadmap/README.md).

## What mado is made of

Lowest first. A layer may use only layers before it, and of those the ones its `hears` names.

```mermaid
flowchart LR
  wire --> grid --> settings --> notices --> boards --> browser --> pickers --> panels --> paint --> platform --> ux --> tear --> alone --> blue --> agents --> program
```

| layer | what it gives | modules |
|---|---|---|
| wire | What a shell and its program are told: the escapes mado writes, the name and capabilities it advertises, the frames of its wire, the PTY and the process it starts. | `caps` `host` `ibuki` `pty` `ring` `shell_resolve` `spawn` `term_spec` `terminfo` `vt` |
| grid | The screen as data: the VT parser, cells, scrollback, marks, links, search and selection. | `clipboard_store` `glyph_class` `grid_col` `grid_damage` `kuse` `links` `osc_1337` `pointer_shape` `prompt_mark` `search` `selection` `terminal` `url` `vt_answer` |
| settings | The typed configuration, its defaults, the keys, the themes and the looks that can be declared. | `ambience` `auto_detect` `config` `font_size` `frost` `glass` `keybind` `motion` `theme` `window_chrome` |
| notices | When a person is told something, and how a click finds its pane. | `focus_server` `notify_card` `notify_center` `pane_alert` |
| boards | What could be worked on next: suggestions, tracked signals, janitors and the store they share. | `board_row` `fibers` `janitors` `praca_store` `prewarm` `safra` `single_writer` `suggest` |
| browser | Floating pages: fetch, lay out, snap, and the commands that drive them. | `browser_bridge` `browser_engine` `browser_fetch` `browser_snapshot` `float` |
| pickers | The cards over the grid: sessions, directories, recovery and the attach pill. | `attach_pill` `dir_picker` `picker` `recovery` `session_picker` |
| panels | Small declared documents in the corners of the window. | `panels` |
| paint | From data to pixels, and the numbers of each frame. | `panel_fit` `perf` `relayout` `render` `render_graph` `row_budget` |
| platform | What only the system can do: menus, window style, quick terminal, drag and drop. | `file_drop` `platform` |
| ux | The one engine for input: every key, click, paste and drag becomes an effect here. | `ux` |
| tear | The window on a session of tear: find, attach, switch, mirror. | `auto_attach` `engate_consumer` `gui_tear_attach` `pane_stream` `session_switch` `tear_discovery` |
| alone | The window on a PTY of its own, when there is no tear. | `scenario` `session` `single_pane` |
| blue | What a person programs: mado.b, the vigies, and a build tried inside a pane. | `inside` `vigy_host` `world` |
| agents | What a program drives: MCP, the live state of the window, the ibuki endpoint and the smoke test. | `action_injection` `e2e` `ibuki_serve` `kanshou_state` `mcp` |
| program | The command line and what only it or a test uses. | `banner` `bench` `hanko` `l1_engate_loop` `lib` `livestream` `main` `shell_seam` |

## What breaks the order today

35 uses. Each is to be removed; the check refuses a new one.

| module | uses, against the order |
|---|---|
| `config` | `float` `janitors` `pane_alert` `panels` `safra` `suggest` `ux` |
| `focus_server` | `platform` `session_switch` |
| `gui_tear_attach` | `action_injection` `inside` `kanshou_state` |
| `keybind` | `ux` |
| `links` | `config` |
| `notify_card` | `ux` |
| `notify_center` | `platform` `ux` |
| `panels` | `render` |
| `picker` | `ux` |
| `platform` | `inside` |
| `render` | `ux` |
| `session_picker` | `auto_attach` `perf` `session_switch` |
| `session_switch` | `inside` |
| `terminal` | `config` `notify_card` `pane_alert` `perf` `ux` |
| `theme` | `picker` `render` |
| `ux` | `auto_attach` `inside` `world` |

## What mado keeps

92 promises, each held by the test of that name.

| ✅ promise | test |
|---|---|
| what a program prints looks the same however the bytes are cut | parsing is chunk boundary independent |
| no stream of bytes stops the terminal or moves the cursor off the screen | random byte stream never panics and keeps cursor in bounds |
| a program that asks where the cursor is gets an answer, whatever was printed before | cpr liveness survives adversarial apc prefixes |
| a narrower window and back gives the same lines | reflow roundtrip preserves wrapped logical line |
| the cursor stays on its character when the lines wrap anew | cursor reanchors to cell position across rewrap |
| scrollback without a line limit still has a limit in bytes | an unlimited line cap is still bounded in bytes |
| new output does not move what you read further up | output while scrolled keeps view pinned to content |
| a program that dies leaves no strange keyboard behind | kitty keyboard stack cleared on command end |
| a reset gives your theme back | test ris restores the theme not an app override |
| an image that is too large is refused alone, and the program is told | a kitty image over the limit is refused with an error reply and no placement |
| a sixel image is drawn once, at its size | sixel payload decodes to expected dims and one placement |
| each command keeps its exit status and how long it ran | osc 133 d exit status round trip with deterministic clock |
| a program cannot bury you in notifications | notification flood is bounded at the queue |
| a broken clipboard write changes nothing | corrupt osc 52 leaves the clipboard untouched |
| the terminal name mado gives promises only what it draws | advertised term is honest about styled underlines |
| each capability mado advertises is answered by the engine | cap probe rows hold against the engine |
| the prompt lands where the shell thinks it lands, for each shell that is installed | shell seam matrix |
| a search hit stays on its text when the window changes size | search matches reanchor after grid resize |
| a broken search pattern is refused and never read as plain text | invalid regex refuses instead of falling back to literal |
| a still screen asks for no frame | a settled quiet renderer needs no frame |
| a feature that is not declared costs nothing | with no panel declared nothing is composed and the loop sleeps |
| each painted frame says why it was painted | every painted frame has exactly one reason |
| painting only what changed gives the same picture as painting all | incremental frames match a full repaint oracle across a rotating swapchain |
| the default look is flat | the default configuration renders no shadow |
| a coloured background has no lines between its rows | full bg rows tile without horizontal seams |
| a colour on the screen is the colour the program sent | truecolor roundtrip is gamma correct both paths |
| an emoji in the prompt does not push text past the cursor | wide char prompt keeps text left of the cursor |
| a font with a real italic is never slanted by hand | synthetic italic only when no real italic face |
| time does not wear out the animations | the cursor blinks in even halves after two weeks of uptime |
| text on a translucent window is not translucent | glass text keeps full strength |
| an image never draws outside its pane | the kitty image pass is clipped to a pane |
| each way of running mado has the same copy, paste, search and mouse | neither event loop contains direct ux logic |
| pasted text cannot run itself | paste is bracketed and pasteguard sanitized |
| nothing gets between the parts of a paste | paste and drop reach the pty as one atomic framed write |
| a pasted screenshot is a file the shell can open | cmd v of a screenshot thumbnail pastes a copy a shell can read |
| a link opens, and the program below does not see the click | cmd click on a url opens it and reports nothing in mouse mode |
| shift takes the mouse back from a program | shift click and wheel bypass mouse tracking |
| one action copies what the last command printed | copy last command output selects and copies the zone |
| a dragged window does not flood the shell with sizes | a live drag pushes one resize per cell change never per pixel |
| a pane that fails says so and offers what you can do | a recorded fault opens the recovery overlay with its actions |
| Escape closes a picker, and the shell never sees it | plain one escape closes every picker and nothing reaches the shell |
| a session name is edited with the vim keys you know | vim every operator works on the name |
| a trackpad scroll up and down ends where it began | precise round trip returns to start no drift |
| the picker bar that is sent elsewhere does not jump | a retarget mid flight keeps position and velocity continuous |
| you choose whether a session outlives its window, and only one choice says yes | only resident sessions outlive windows |
| a new window takes back the newest session that a closed one left | resident windows adopt the newest detached mado session only |
| an idle window asks tear nothing | an idle window reads no pane fate and reads it once when the stream ends |
| a failed switch leaves you where you were | a switch whose attach is refused returns to the previous pane and retry recovers |
| drawing the history again types nothing into the shell | replay never writes to the pty |
| a second replay changes no mode, so the keys and the mouse still work | a replay applied twice leaves the mirror where once does |
| entering a project opens its session once | cd into a new project spawns and switches then no thrash |
| without tear you still get a shell | auto mode falls back when no daemon and no spawn |
| mado never starts a shell you did not ask for | a named shell that is missing is refused not substituted |
| every shell starts with the same declared environment | every spawn entry point routes through the env projection |
| without a declaration there is no panel and no work | the default config shows nothing and starts no thread |
| an old panel says that it is old | a document turns stale exactly when its promise runs out |
| a panel cannot be made to lie with hidden characters | hostile text loses what could steer the reader |
| a panel link opens a page or a file and nothing else | only web and file links survive |
| a panel is dragged away without a click below it | a dragged panel follows the pointer and neither the terminal nor its link hears of it |
| a panel is where the person left it | a panel stays where it is dropped in this window and in the next |
| with text around, no row of text lies behind a panel | text around a panel keeps every row clear of it at either edge |
| new words in a panel never resize the shell | text around reserves room that words and a drag in hand never change |
| each setting is either used or listed as unused | config has no unaccounted fields |
| a setting that does nothing says why | every dead knob carries a real reason |
| the published schema is the real one | committed config schema matches the live type |
| mado follows the system when it asks for less motion | follow os reduce motion defaults on everywhere a default is built |
| a new window setting changes nothing until you set it | every new window default changes nothing |
| an agent can read what each tool does and takes | mcp registry every tool is named described and schemad |
| a number that could not be read is never shown as zero | frame perf with no gui is blind never zeros |
| an agent can open a shell, type into it and read the screen | mcp spawn send snapshot end to end |
| a tool talks to your window unless you name another | tools talk to the window unless another is named |
| an agent cannot close a session that a person opened | close session leaf refuses non agent session |
| the built program passes its own smoke test | mado e2e smoke matrix passes with bin sh |
| a docked blue program can draw in mado | the endpoint answers the binary protocol over udp |
| one mistake in mado.b does not cost the rest of it | a bad field is refused alone and its siblings apply |
| code in mado.b can never freeze the window | a loop and a native runaway cannot hold the window |
| a mado.b that cannot be read leaves your settings and gives the reason | a refused world keeps the yaml and says why |
| a window that closes leaves its vigies for another window | every window opens through inside run and gives its vigies back |
| giving the vigies back does not hold up the close | a window that closes gives its vigies back and never waits long |
| a build tried inside a pane touches nothing of the outer window | the inner mado leaves the machine to the outer window |
| you are never told about what you are looking at | nothing alerts while the pane is focused |
| a pane has one card, and the new one replaces the old | a newer card for the pane carries the same id |
| a click on a card brings you to its pane | a real card click over the real socket lands on the window that shows the pane |
| the board shows first what matters most | suggestion rows rank high priority first on empty query |
| a suggestion taken twice opens one session | spawn suggestion is idempotent no duplicate session |
| an old suggestion shows its age | stale suggestion shows a freshness age fresh stays calm |
| one mado at a time writes the shared board | second acquire on the same dir loses |
| the quick terminal does nothing until you turn it on | quick terminal is dormant unless enabled |
| an image dragged from any program arrives as a file | the taken over delegate accepts and lands a png only drag |
| mado removes only its own old temporary files | only files owned by this user are reapable |
| a slow page never replaces the one you opened after it | a stale epoch fetch is dropped |
| each test that the ledger of closed mistakes names is there | every ledger pinning test exists in the tree |

## What mado owes

38 debts, in building order.

| ➖ debt | the test it will have |
|---|---|
| one file holds a ceiling for each measured number, and growth past it turns the check red | a number past its budget is refused |
| the time of each painted frame is counted, so its p50, p90 and p99 can be read | every painted frame adds one frame time sample |
| the time the GPU takes is told where the GPU can tell it | a gpu that cannot tell time is blind never zero |
| a frame that comes later than one refresh after it was asked for is counted | a late present counts as one dropped frame |
| how long each part of the start took can be read | the launch phases are told in order |
| the memory the system counts for mado is on status | status tells the footprint the system charges |
| a hundred megabytes of output give a speed that can be compared | a flood of output leaves a rate |
| every number of the budget has a ceiling | no row of the budget is unmeasured |
| a window that nobody touches paints no frame | sixty idle seconds paint nothing |
| mado foresees a frame that would change nothing, and does not paint it | at most one paint in a hundred changes nothing |
| a session has one budget for its history, whichever parser holds it | a session past its byte budget evicts and does not grow |
| images have one budget for the whole program | all terminals together stay under one image cap |
| a key is never held up by another process | a key makes no tear call on the ui thread |
| nothing glows until you ask for it | the exit code glow starts off |
| each input that once broke the parser is tried again | the fuzz corpus replays without a panic |
| unsafe code does not compile outside the few files that need it | unsafe code stands only in the named seams |
| the number of places that can stop mado only gets smaller | panic sites outside tests only fall |
| a crash can be seen without looking for a report | status tells the uptime and the last crash |
| there is one spring for every program of the house | the picker moves on the shared spring |
| the quick terminal can be turned round while it moves | the quick terminal slides on the shared spring |
| less motion is honoured by every surface that moves | every moving surface has a still form |
| what has come to rest is sharp | a settled surface stands on whole pixels |
| a scroll, a resize and the picker drop no frame | the motion fixtures drop no frame |
| a configuration written in blue loses nothing on its way | blue to yaml to blue is the same configuration |
| a person who writes blue needs no YAML file | a window starts from blue alone |
| how a surface moves is declared in blue and not hidden in the code | every moving surface names its recipe |
| a changed recipe is seen without a new window | an edited recipe moves the open window |
| a shader of your own is the last thing drawn | a user shader runs after the last pass |
| text that is too close to its background is made readable | text below the minimum contrast is lifted |
| a person who writes with an input method sees what they compose | text being composed is drawn and not sent |
| a program asks mado what it can do and does not guess | xtgettcap answers from the advertised capabilities |
| a program that does not speak the kitty protocol still sees every modifier | modified keys reach a program that asks for them |
| a program that draws pictures knows the exact point of a click | sgr pixel mouse reports pixels |
| an emoji of several parts has one width for the program and for mado | mode 2027 measures a whole grapheme |
| a program behind ssh hears of a new size in the stream | a resize is reported in band |
| a column of a table can be copied | a block selection copies a rectangle |
| each link on the screen opens with two keys | a hint opens any link without the mouse |
| no setting is parsed and then ignored | every knob is read by something |

## Where a page and the code differ

What the code shows, read each time the check runs.

| the code | seen in |
|---|---|
| a shader of the user is read by nothing yet, so the shader chain in README.md is a wish | `src/config.rs` |
| the contrast floor is derived and then never applied | `src/config.rs` |
| the default theme is nord; vellum is one theme among the others | `src/config.rs` |
| entering a project switches to its session unless it is turned off | `src/config.rs` |
| the terminal has no visual mode; the vim modes are those of the picker | `src/keybind.rs` |
| the features of a font reach the shaper | `src/render.rs` |
| one overlay at a time has the keys and is drawn, and one value says which | `src/render.rs` |
| there is a spring, and only the picker moves on it | `src/picker/spring.rs` |
| the quick terminal is moved by the system, so it cannot be turned round | `src/platform.rs` |
| the terminal is not in the library, so no fuzzer outside the program can feed it | `src/lib.rs` |
| mado tells its name and version when a program asks | `src/terminal.rs` |

## The pages

✅ agrees with the code where it was checked · 📜 true on its date, kept for the why · ⚠️ parts are wrong: believe the code

|  | page | what it holds |
|---|---|---|
| ✅ | [CLAUDE.md](../CLAUDE.md) | How to work here. The long lists of targets are wishes; what is owed is in this spec |
| ⚠️ | [README.md](../README.md) | What mado is and how to run it. Wrong in the code's eyes: shaders, the default theme, auto attach, the version |
| ✅ | [docs/BLUE-WORLD.md](../docs/BLUE-WORLD.md) | mado.b and the vigies: words, order, budget, faults |
| 📜 | [docs/COMPETITIVE.md](../docs/COMPETITIVE.md) | Research on other terminals, June 2026, with rows closed later |
| ⚠️ | [docs/DESIGN.md](../docs/DESIGN.md) | The theory of mado. The overlay debt it names is paid, and its ledger still shows it open |
| 📜 | [docs/GAP-ANALYSIS.md](../docs/GAP-ANALYSIS.md) | The audit of 2026-05-31. Many of its gaps are closed |
| ✅ | [docs/GLASS.md](../docs/GLASS.md) | The translucent window: shape, rim, band, frost |
| ✅ | [docs/GRID-THREADING-CONTRACT.md](../docs/GRID-THREADING-CONTRACT.md) | The damage types that wait for a render thread. Nothing uses them, as it says |
| ✅ | [docs/INSIDE.md](../docs/INSIDE.md) | How a new build is tried in a pane |
| ✅ | [docs/INTEGRATION-TESTING.md](../docs/INTEGRATION-TESTING.md) | The layers of the integration tests, with what is not built yet |
| ✅ | [docs/JANITORS.md](../docs/JANITORS.md) | What watches the board and the sessions, in shadow first |
| 📜 | [docs/MACRO-TEST-PLAN.md](../docs/MACRO-TEST-PLAN.md) | A plan for macros and tests, 2026-05-31 |
| 📜 | [docs/MACRO-VOCABULARY.md](../docs/MACRO-VOCABULARY.md) | Which shapes are worth a macro and which are not, July 2026 |
| 📜 | [docs/MADO-FOR-CLAUDE-CODE.md](../docs/MADO-FOR-CLAUDE-CODE.md) | A design for an agent in the terminal. No part of it is in the code |
| ⚠️ | [docs/MOTION.md](../docs/MOTION.md) | Motion as data. It says there is no spring; the picker has one |
| ✅ | [docs/NOTIFICATIONS.md](../docs/NOTIFICATIONS.md) | Who is told what, and when. Some of its switches are unused settings |
| ✅ | [docs/PANELS.md](../docs/PANELS.md) | The panels: document, staleness, where they stand and the room they take |
| ✅ | [docs/PICKER.md](../docs/PICKER.md) | The Ctrl-S picker: modes, keys, flows |
| ✅ | [docs/PREWARM.md](../docs/PREWARM.md) | A session that is ready when it opens. The first part is built, the rest is a wish |
| 📜 | [docs/REMEDIATION-PLAN.md](../docs/REMEDIATION-PLAN.md) | The plan of 2026-05-31 |
| ⚠️ | [docs/RESPONSIVE-GUI.md](../docs/RESPONSIVE-GUI.md) | Cards that fit the window. Two small parts are built, the widget library is not |
| 📜 | [docs/ROADMAP.md](../docs/ROADMAP.md) | The plan and the numbers of 2026-10-24. The living plan is roadmap/ |
| ⚠️ | [docs/SAFRA.md](../docs/SAFRA.md) | Tracked signals on the board. The first part is built; it says vigies run it, and the suggestion engine does |
| ✅ | [docs/SIBLING-PINS.md](../docs/SIBLING-PINS.md) | How to move the pin of a sibling. The revisions it names are old |
| ✅ | [docs/SUGGESTION-STREAM.md](../docs/SUGGESTION-STREAM.md) | Where the rows of the board come from |
| ✅ | [docs/UNREPRESENTABILITY-VERIFICATION.md](../docs/UNREPRESENTABILITY-VERIFICATION.md) | The ledger of mistakes that can no longer be made. Each test it names exists |
