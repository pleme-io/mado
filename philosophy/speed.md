# speed: when mado works, when it rests, and which numbers say so

Rendered by `shinchoku why render speed.b`, never edited. Long form: [`docs/ROADMAP.md`](../docs/ROADMAP.md), [tear's `PERFORMANCE.md`](https://github.com/pleme-io/tear/blob/main/docs/PERFORMANCE.md)

```mermaid
flowchart LR
  classDef chosen fill:#1565c0,color:#fff
  classDef measured fill:#2e7d32,color:#fff
  classDef read fill:#a5d6a7,color:#000
  classDef assumed fill:#ef6c00,color:#fff
  classDef word fill:#eceff1,color:#000
  speed_draw_on_demand["draw-on-demand"]:::chosen
  speed_idle_costs_nothing["idle-costs-nothing"]:::measured
  speed_not_painting_is_the_gain["not-painting-is-the-gain"]:::measured
  speed_one_law_for_a_deadline["one-law-for-a-deadline"]:::measured
  speed_embedded_first["embedded-first"]:::chosen
  speed_sensors_first["sensors-first"]:::chosen
  speed_targets_of_october["targets-of-october"]:::assumed
  speed_one_budget_file["one-budget-file"]:::assumed
  speed_key_waits_for_a_queue["key-waits-for-a-queue"]:::read
  speed_tear_decides_the_order["tear-decides-the-order"]:::read
  speed_pacing["pacing"]:::word
  speed_ring["ring"]:::word
  speed_runtime["runtime"]:::word
  speed_pacing["pacing"] --> speed_draw_on_demand
  speed_ring["ring"] --> speed_draw_on_demand
  speed_draw_on_demand["draw-on-demand"] --> speed_idle_costs_nothing
  speed_draw_on_demand["draw-on-demand"] --> speed_not_painting_is_the_gain
  speed_draw_on_demand["draw-on-demand"] --> speed_one_law_for_a_deadline
  speed_runtime["runtime"] --> speed_embedded_first
  speed_sensors_first["sensors-first"] --> speed_targets_of_october
  speed_sensors_first["sensors-first"] --> speed_one_budget_file
  growing_tear_owns_panes["growing:tear-owns-panes"] --> speed_key_waits_for_a_queue
  growing_tear_owns_panes["growing:tear-owns-panes"] --> speed_tear_decides_the_order
  knowing_mirror["knowing:mirror"] --> speed_tear_decides_the_order
  growing_session["growing:session"] --> speed_runtime
```

## What we believe

🧭 chosen by us · 🟢 measured by us · 📖 read in a source · ⚠️ assumed, not shown yet · 🔎 asked at its source

| | belief | says | because | falls when | |
|---|---|---|---|---|---|
| 🧭 | **draw-on-demand** | a frame is drawn because something changed or a deadline came, never because a clock ticked | a window that nobody touched turned its loop 3,613 times in 60 seconds and used 764 ms of CPU (commit 856e0cb, 2026-10-08) | 🔎 the renderer asks for a frame while nothing changed | v1 · 2026-10-08 · seen 2027-01-01 |
| 🟢 | **idle-costs-nothing** | an idle window costs what a parked window costs, apart from the watchers of the board | 60 quiet seconds: 0 turns, 0 frames, 0.93 ms of CPU; 0.67 wakeups a second, as a parked window; with the watchers 3.0 against 1.0 (commit 856e0cb, 2026-10-08) | a quiet minute without the watchers turns the loop or paints a frame | v1 · 2026-10-08 · seen 2026-10-08 |
| 🟢 | **not-painting-is-the-gain** | one changed row costs nearly as much as all rows, so the gain is in frames that are not painted | `mado bench present`, 163 by 48 cells: 595 µs of CPU for a full rebuild, 505 µs for one row, 498 µs for a repeat (commit 856e0cb, 2026-10-08) | `mado bench present` shows one changed row under half the price of a full rebuild | v1 · 2026-10-08 · seen 2026-10-08 |
| 🟢 | **no-repaint-for-safety** | a repaint made only to be safe is waste, since every painted frame draws its whole slot | three of them after each change were 66% of 349,777 frames (2026-10-22); off by default, they were 0 of 80,818 two days later (docs/ROADMAP.md) | 🔎 an old picture is seen with `effects.forced_scrub` off | v1 · 2026-10-22 · seen 2026-10-24 |
| 🟢 | **one-law-for-a-deadline** | what an animation shows, and when it changes next, come from one law of the clock | with two laws a cursor drew 87 of 113 flips after 8 hours and 6 of 113 after 7 days, in a simulation at 120 Hz (commit 856e0cb, 2026-10-08) | 🔎 a cursor loses flips in a window that was open for weeks | v1 · 2026-10-08 · seen 2027-01-01 |
| 🧭 | **embedded-first** | a window keeps its sessions in its own process until a person chooses another runtime | one window is the common case, and it saves the hop between processes: about 16 ms against 25 to 45, worked out and not measured (commit bc47541, 2026-05-20) | 🔎 a window without settings starts with another runtime | v1 · 2026-05-20 · seen 2027-01-01 |
| 🧭 | **rows-not-pages** | the grid is a queue of rows, not a paged memory | a scroll costs the same at any length, and a queue is simple to get right (CLAUDE.md, 2026-03-08) |  | v1 · 2026-03-08 · seen 2027-01-01 |
| 🧭 | **sensors-first** | a speed, a size or a smoothness is a number before anybody improves it | docs/ROADMAP.md ranks the sensors first: what has no number has no ceiling, and five of its rows had none (2026-10-24) |  | v1 · 2026-10-24 · seen 2027-01-01 |
| ⚠️ | **targets-of-october** | a key within 16.7 ms, a session under 150 MB and one empty paint in a hundred are the right targets | set on 2026-10-24 against 66 to 70 ms at p99, 385 MB and 8.4%; nobody measured since (docs/ROADMAP.md) | a new reading shows that one is met already, or that mado alone cannot meet it | v1 · 2026-10-24 · seen 2027-01-01 |
| ⚠️ | **one-budget-file** | one file, `perf-budget.toml`, can hold a ceiling for each number, and the ratchet of the house can read it | docs/ROADMAP.md names both (2026-10-24); nobody tried the two together | the first step of the road `sensors` shows that the ratchet cannot read the file | v1 · 2026-10-24 · seen 2027-01-01 |
| 📖 | **key-waits-for-a-queue** | a key can leave the UI thread only when tear gives a handle that queues and never waits | tear's PERFORMANCE.md, R13 (2026-10-07); 6,751 of 7,574 calls to tear on the UI thread were keys (docs/ROADMAP.md, 2026-10-24) | keys reach tear in order from another thread without that handle | v1 · 2026-10-07 · seen 2027-01-01 |
| 📖 | **tear-decides-the-order** | a render thread, one parser for each byte and several panes in one window wait for the plan of tear | they change both programs, and tear's PERFORMANCE.md orders them: R13, R30, R31, R38 (docs/GRID-THREADING-CONTRACT.md); so no road of mado names them | mado ships one of them alone, or the plan of tear drops it | v1 · 2026-10-07 · seen 2027-01-01 |

## What we turned down

| not this | because | we chose |
|---|---|---|
| a loop that ticks 60 times a second | it works while nothing happens; `performance.pacing: capped` still gives it | draw-on-demand |
| three forced repaints after each change and each new grid | the one path that left an old picture is gone (commit 2efef0a); one setting brings them back | no-repaint-for-safety |
| the tear daemon as the default | it serves several windows, and one window alone would pay for the socket | embedded-first |
| paged memory with shared pages, as in ghostty | it saves memory with millions of lines and is much more complex; it was to wait until the emulation is proved | rows-not-pages |

## The words

| word | means | not to be taken for | held by | also called | |
|---|---|---|---|---|---|
| **pacing** | how a window decides when to draw: `demand`, `capped` or `continuous` | the refresh rate of the screen, which is only the upper limit | src/config.rs PacingMode |  | v1 · 2026-10-08 · seen 2027-01-01 |
| **ring** | to wake the window after a change that it has to show | the bell, which a program sounds for a person | src/ring.rs WINDOW |  | v1 · 2026-10-08 · seen 2027-01-01 |
| **runtime** | where the sessions of a window live: `embedded` in its process, `daemon` in tear until the window closes, `resident` in tear for as long as they run | `tear.mode`, which says whether tear is used at all | src/config.rs TearRuntime |  | v2 · 2026-05-20 · seen 2027-01-01 |

## How it changed

| | day | what | now says |
|---|---|---|---|
| ➕ | 2026-10-24 | one-budget-file | one file, `perf-budget.toml`, can hold a ceiling for each number, and the ratchet of the house can read it |
| ➕ | 2026-10-24 | targets-of-october | a key within 16.7 ms, a session under 150 MB and one empty paint in a hundred are the right targets |
| ➕ | 2026-10-24 | sensors-first | a speed, a size or a smoothness is a number before anybody improves it |
| ➕ | 2026-10-22 | no-repaint-for-safety | a repaint made only to be safe is waste, since every painted frame draws its whole slot |
| ➕ | 2026-10-08 | ring | to wake the window after a change that it has to show |
| ➕ | 2026-10-08 | pacing | how a window decides when to draw: `demand`, `capped` or `continuous` |
| ➕ | 2026-10-08 | one-law-for-a-deadline | what an animation shows, and when it changes next, come from one law of the clock |
| ➕ | 2026-10-08 | not-painting-is-the-gain | one changed row costs nearly as much as all rows, so the gain is in frames that are not painted |
| ➕ | 2026-10-08 | idle-costs-nothing | an idle window costs what a parked window costs, apart from the watchers of the board |
| ➕ | 2026-10-08 | draw-on-demand | a frame is drawn because something changed or a deadline came, never because a clock ticked |
| ➕ | 2026-10-07 | tear-decides-the-order | a render thread, one parser for each byte and several panes in one window wait for the plan of tear |
| ➕ | 2026-10-07 | key-waits-for-a-queue | a key can leave the UI thread only when tear gives a handle that queues and never waits |

4 older: `shinchoku why changed speed.b`.
