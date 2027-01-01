# knowing: how we find out whether mado does what we say, and where we were wrong

Rendered by `shinchoku why render knowing.b`, never edited. Long form: [`docs/INTEGRATION-TESTING.md`](../docs/INTEGRATION-TESTING.md), [`spec/EVIDENCE.md`](../spec/EVIDENCE.md)

```mermaid
flowchart LR
  classDef chosen fill:#1565c0,color:#fff
  classDef measured fill:#2e7d32,color:#fff
  classDef read fill:#a5d6a7,color:#000
  classDef assumed fill:#ef6c00,color:#fff
  classDef word fill:#eceff1,color:#000
  knowing_layers_in_one_order["layers-in-one-order"]:::assumed
  knowing_layers_have_a_circle["layers-have-a-circle"]:::measured
  knowing_four_free_modules["four-free-modules"]:::measured
  knowing_promises_a_person_would_miss["promises-a-person-would-miss"]:::assumed
  knowing_promises_held_by_less["promises-held-by-less"]:::measured
  knowing_unsafe_grows_unwatched["unsafe-grows-unwatched"]:::measured
  knowing_a_prompt_is_agreed["a-prompt-is-agreed"]:::measured
  knowing_a_list_of_gaps_grows_old["a-list-of-gaps-grows-old"]:::measured
  knowing_blind_is_not_zero["blind-is-not-zero"]:::chosen
  knowing_tried_inside_first["tried-inside-first"]:::chosen
  knowing_a_wish_makes_a_road["a-wish-makes-a-road"]:::chosen
  knowing_mirror["mirror"]:::word
  knowing_layers_in_one_order["layers-in-one-order"] --> knowing_layers_have_a_circle
  knowing_layers_in_one_order["layers-in-one-order"] --> knowing_four_free_modules
  knowing_promises_a_person_would_miss["promises-a-person-would-miss"] --> knowing_promises_held_by_less
  growing_system_through_objc2["growing:system-through-objc2"] --> knowing_unsafe_grows_unwatched
  knowing_mirror["mirror"] --> knowing_a_prompt_is_agreed
  speed_sensors_first["speed:sensors-first"] --> knowing_blind_is_not_zero
  growing_pane["growing:pane"] --> knowing_tried_inside_first
  knowing_a_list_of_gaps_grows_old["a-list-of-gaps-grows-old"] --> knowing_a_wish_makes_a_road
  growing_pane["growing:pane"] --> knowing_mirror
```

## What we believe

🧭 chosen by us · 🟢 measured by us · 📖 read in a source · ⚠️ assumed, not shown yet · 🔎 asked at its source

| | belief | says | because | falls when | |
|---|---|---|---|---|---|
| ⚠️ | **layers-in-one-order** | mado is sixteen layers in one order, with the screen below the settings and the input above the paint | mado is one crate, so only the spec holds an order; CLAUDE.md gives the terminal to tear and the input to one engine, and nobody wrote down the other layers before 2027-01-01 | a change that helps a person cannot be made without a use against the order | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **layers-have-a-circle** | the terminal cannot leave for tear while `terminal`, `ux` and `render` use each other in a circle | 35 uses go against the order; `terminal` uses `ux`, `ux` uses `render`, `render` uses `terminal` (the modules of `src` without tests and comments, 2027-01-01) | the terminal moves to tear and the circle is still there | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **four-free-modules** | `float`, `hanko`, `ibuki` and `motion` use no other module, so they are the library part of the crate | read from the uses between the modules of `src`, without tests and comments, 2027-01-01 | one of the four uses another module | v1 · 2027-01-01 · seen 2027-01-01 |
| ⚠️ | **promises-a-person-would-miss** | the promises of the spec are what a person, an agent or an operator would miss first | 88 of 2,390 tests were picked by their names on 2027-01-01, and the unclear ones were read; 92 later that day | somebody misses a behaviour that no promise names | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **promises-held-by-less** | seven promises are held by less than a run on every machine | five need a GPU, and no CI job turns `gpu_tests` on; the seam matrix skips a shell that is not installed; the one on resident sessions reads a declared answer (2027-01-01) | a CI job runs the GPU tests, or one of the other two runs everywhere | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **debts-are-absent** | nothing that the spec owes is in the code | each of the 38 debts was searched in `src` and in the names of the tests, 2027-01-01 | the code does already what a debt asks for | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **fuzzer-needs-a-door** | no fuzzer can feed the terminal until the library shows it | `src/lib.rs` shows four modules, and `terminal` is none of them (2027-01-01) | a fuzzer outside the program feeds the terminal, and the library still hides it | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **unsafe-grows-unwatched** | the count of unsafe places grows while nothing refuses a new one | 43 places in 10 files on 2026-10-24 and on 2026-11-04, 46 in 11 on 2027-01-01, with the search of docs/ROADMAP.md each time | a later count is lower, and no check was added | v1 · 2027-01-01 · seen 2027-01-01 |
| 🟢 | **a-prompt-is-agreed** | where a prompt lands is agreed between the shell, tear and mado, so a test of one part cannot prove it | seven checks of single parts were green while the prompt stood in the wrong row (docs/INTEGRATION-TESTING.md, 2026-08-02) | 🔎 the test of one part finds a wrong prompt that the seam matrix passes | v1 · 2026-08-02 · seen 2027-01-01 |
| 🟢 | **a-list-of-gaps-grows-old** | a page that lists what is missing is soon wrong, so look in `src` before you call a thing missing | 49 of 134 open items had shipped (commit db3eaae, 2026-08-06), and 12 more rows were closed on 2026-11-07 (commit f7879c5) | the next such list is read again, and nothing on it has shipped | v1 · 2026-08-06 · seen 2027-01-01 |
| 🟢 | **source-uses-lockfile-builds** | `src` says what mado uses, and `Cargo.lock` says what it builds | `todoku` was noted as `not a dependency`, and its TLS setting broke our build through another crate (commit af8783d, 2026-08-01) | a crate that is not in `Cargo.lock` breaks the build | v1 · 2026-08-01 · seen 2027-01-01 |
| 🧭 | **blind-is-not-zero** | a number that could not be read is told as blind, never as zero | `frame_perf` answers blind when there is no window to ask (commit 9561b3e, 2026-10-07) | 🔎 `frame_perf` gives zeros without a window | v1 · 2026-10-07 · seen 2027-01-01 |
| 🧭 | **tried-inside-first** | a new build is tried in a pane of the window that stays open | the open window holds the sessions, so no moment is good to restart it (docs/INSIDE.md, 2026-12-31) | 🔎 a build that is tried inside changes something of the outer window | v1 · 2026-12-31 · seen 2027-01-01 |
| 🧭 | **a-wish-makes-a-road** | a road begins with the wish of somebody, not with an old list | roadmap/README.md, 2027-01-01: one road for each wish; six were written that day |  | v1 · 2027-01-01 · seen 2027-01-01 |

## What we turned down

| not this | because | we chose |
|---|---|---|
| quit the window and start the new build | the layout is lost, and when the new build crashes the window is gone | tried-inside-first |
| roads for a screen reader, text from right to left and a command palette | open in the audit of May 2026, and nobody asked since | a-wish-makes-a-road |
| roads for the widget library, the agent in the terminal and the other tracked signals | designs in `docs/`, with no step that somebody waits for | a-wish-makes-a-road |

## The words

| word | means | not to be taken for | held by | also called | |
|---|---|---|---|---|---|
| **mirror** | the terminal that mado keeps of a pane: it parses the same bytes as tear, draws the screen and answers the questions of the program | the grid of tear, which tear parses by itself | src/terminal.rs Terminal, src/gui_tear_attach.rs |  | v1 · 2026-08-02 · seen 2027-01-01 |

## How it changed

| | day | what | now says |
|---|---|---|---|
| ➕ | 2027-01-01 | a-wish-makes-a-road | a road begins with the wish of somebody, not with an old list |
| ➕ | 2027-01-01 | unsafe-grows-unwatched | the count of unsafe places grows while nothing refuses a new one |
| ➕ | 2027-01-01 | fuzzer-needs-a-door | no fuzzer can feed the terminal until the library shows it |
| ➕ | 2027-01-01 | debts-are-absent | nothing that the spec owes is in the code |
| ➕ | 2027-01-01 | promises-held-by-less | seven promises are held by less than a run on every machine |
| ➕ | 2027-01-01 | promises-a-person-would-miss | the promises of the spec are what a person, an agent or an operator would miss first |
| ➕ | 2027-01-01 | four-free-modules | `float`, `hanko`, `ibuki` and `motion` use no other module, so they are the library part of the crate |
| ➕ | 2027-01-01 | layers-have-a-circle | the terminal cannot leave for tear while `terminal`, `ux` and `render` use each other in a circle |
| ➕ | 2027-01-01 | layers-in-one-order | mado is sixteen layers in one order, with the screen below the settings and the input above the paint |
| ➕ | 2026-12-31 | tried-inside-first | a new build is tried in a pane of the window that stays open |
| ➕ | 2026-10-07 | blind-is-not-zero | a number that could not be read is told as blind, never as zero |
| ➕ | 2026-08-06 | a-list-of-gaps-grows-old | a page that lists what is missing is soon wrong, so look in `src` before you call a thing missing |

3 older: `shinchoku why changed knowing.b`.
