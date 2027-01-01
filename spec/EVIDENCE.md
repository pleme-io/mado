# Why the spec of mado says what it says

What was read, and what is a guess. Read on 2027-01-01, at `ce9588d`.

🟢 read in the code that day · 📖 from a page of this repo, with its date · ⚠️ guess

```mermaid
flowchart LR
  docs["📖 docs<br/>plans and audits since May 2026"] -->|each row read again| code["🟢 src and tests"]
  code -->|has a test| promises
  code -->|absent| owed
  code -->|differs from a page| claims
```

## The layers

| Choice | Rests on | |
|---|---|---|
| Sixteen layers, in one order | The uses between modules of `src`, without tests and comments. mado is one crate, so nothing but this spec holds an order | 🟢 |
| The order itself: screen below settings, input above paint | `CLAUDE.md` says the terminal goes to tear and that one engine holds the input. ⚠️ Nobody wrote the other layers down before | ⚠️ |
| 35 uses against the order are listed, not hidden | They make one ring: `terminal` uses `ux`, `ux` uses `render`, `render` uses `terminal`. The terminal cannot leave for tear while it stands | 🟢 |
| `float`, `hanko`, `ibuki` and `motion` are free of the ring | They are the library part of the crate, and use no other module | 🟢 |

## The promises

| Choice | Rests on | |
|---|---|---|
| 88 of 2,390 tests | What a person at the window, an agent or an operator would miss first. Each test name was found, and the unclear ones were read | 🟢 |
| ⚠️ Five are held only on a machine with a GPU | `glass text…`, `truecolor…`, `full bg rows…`, `incremental frames…`, `every painted frame…` stand behind the feature `gpu_tests`, and no CI job turns it on | 🟢 |
| ⚠️ One depends on the shells that are installed | `shell seam matrix` passes over a shell it does not find | 🟢 |
| ⚠️ One holds a rule, not a run | `only resident sessions outlive windows` reads the declared answer of each runtime | 🟢 |

## The debts

| Choice | Rests on | |
|---|---|---|
| Sensors first | [`ROADMAP.md`](../docs/ROADMAP.md) ranks them first: a number nobody reads cannot get better | 📖 2026-10-24 |
| All 38 are absent | Each was searched in `src` and in the names of the tests | 🟢 |
| ⚠️ The numbers in the roads: 16.7 ms, 150 MB, one paint in a hundred | The targets of `ROADMAP.md`. Nobody measured since 2026-10-24 | 📖 |
| ⚠️ One budget file, `perf-budget.toml` | The same page. Whether the house's ratchet can read it is not tried: it is the first step of `sensors` | ⚠️ |
| The fuzzer needs a door into the crate | `src/lib.rs` shows four modules, and `terminal` is none of them. The road `contained` starts there | 🟢 |
| A key leaves the UI thread only after tear gives a handle that queues | [tear's `PERFORMANCE.md`](https://github.com/pleme-io/tear/blob/main/docs/PERFORMANCE.md), R13 | 📖 |
| The glow waits for the operator | `ROADMAP.md` wants no glow; `NOTIFICATIONS.md` says it is on by design | 🟢 both read |

## Left out, on purpose

| What | Why |
|---|---|
| A render thread, one parser for each byte, several panes in one window | They belong to tear's plan, which decides the order |
| A screen reader, text from right to left, a command palette | Open in the audit of May 2026, and nobody asked since. ⚠️ A wish makes a road |
| The widget library, the agent in the terminal, the rest of the tracked signals | Designs in `docs/`, with no step that somebody waits for |
