---
kind: explanation
watches: src/shell_seam.rs#Interaction, src/e2e.rs
checked: 2027-01-01
seal: ac02f452fe9e
---

# Terminal Integration-Test Harness — mado + frostmourne + frost + tear + wadachi

> Destination-led plan (Operating Principle #0). Authored 2026-06-10 from the
> freeze-on-Enter incident investigation (multi-agent diagnosis + design,
> workflow `wf_af434357-3be`). No shell anywhere: every layer is a typed Rust
> test or a clap subcommand; CI shims are 3-line YAML over substrate
> reusables; binaries resolve through Nix derivation attrs, never `$PATH`.

## Why this exists — the 2026-06-10 incident chain

One user action ("open mado, press Enter") exposed four independent defects,
none covered by any test:

| # | Defect | Where |
|---|--------|-------|
| E2 | A terminal that never answers `ESC[6n` (CPR) **fatally kills** frost — reedline's 2s timeout error was treated as fatal by the REPL | frost `crates/frost/src/main.rs` Err arm |
| E5 | **CPR answer-loss race**: post-accept-line, under frostmourne's prompt repaint traffic, the CPR answer reaches the PTY but reedline/crossterm loses it (answered-within-50ms still timed out, 5/5). Startup queries don't hit the race; post-Enter ones do | frost/reedline 0.42 (`engine.rs:699` → `painter.rs:174`) + crossterm filtered-event window |
| E3 | **follows downgrade**: `nix/flake.nix` `frostmourne.inputs.frost.follows = "frost"` makes the root frost pin the only one that deploys; bumping frostmourne's lock alone silently re-shipped fatal frost | nix repo deployment wiring |
| latent | mado's APC interceptor treated `ESC`+non-`\` as literal payload — an unterminated APC swallowed **all** later bytes incl. `ESC[6n` (not the incident's cause, found during diagnosis) | mado `src/terminal.rs` feed pre-parser |

Also found: mado MCP↔GUI kanshou forwarding broken in practice
(`list_sessions` returns 0 with a live GUI) — the introspection plane L2
depends on.

**Verification discipline:** "process alive" ≠ "shell interactive". The
gen-195 false-verification watched logs for 12s without pressing Enter.
Every layer below asserts a **command round-trip**, not liveness.

## Destination — four layers

### L0 — frost under a typed fake terminal (frost repo) — ✅ SHIPPED (M0)

`crates/frost/tests/persona_pty.rs`: a typed `TerminalPersona` owns the PTY
master with a `DsrPolicy` (`Answer{latency}` / `Mute` / `SplitReply{gap}`) and
a timed keystroke script, driving the **real frost binary**
(`CARGO_BIN_EXE_frost`). Invariants (liveness, not mechanism):

- `mute_dsr_never_fatal` — E2 codified; **fails on pre-retry frost** (proven teeth)
- `post_accept_line_survives_and_executes` — the Enter-kills-shell invariant
  (tier-honest: E5-faithful repro needs the frostmourne rc → M1 row)
- `split_escapes_roundtrip` — fragmented CPR replies must be consumed
- `answers_dsr_idle_stays_alive` — healthy-terminal baseline

L0 is the test bed for the frost-side destination: a pleme-io **reedline
fork** where `painter.rs` treats `cursor::position()` Err as
best-guess-position — CPR becomes an optimization, never a liveness
dependency. The `Mute` invariants then flip from "frozen-but-alive" to
"proceed immediately"; the personas don't change.

### L1 — mado headless engate loop (mado repo, no GPU) — M1

Seam verified to exist: `tests/embedded_engate_smoke.rs` (real tear
`InProcess` + producer, no GPU). Expansion: swap the recording consumer for
the **real `TerminalSink` + `ResponseWriter`** wired exactly as production
(`gui_tear_attach.rs`), child = **real frostmourne** passed as a Nix
derivation attr → env var. Assertions via typed probe counters on
`TerminalSink` (`queries_seen`, `responses_written`, per-query latency):

- CPR answered < 100ms at T+0 **and after Enter** (the E5 death point)
- grid shows a fresh prompt after Enter (pane snapshot)
- wall-clock soak (T+30s) as a nightly `#[ignore]` row

Plus the **class-killer parser invariant** — ✅ SHIPPED early (M0, mado
`src/terminal.rs` tests): ∀ byte-prefix of a real captured frostmourne
stream (`tests/fixtures/frostmourne-enter-cycle.bin`, marked binary — git
CRLF-normalized it on first add) **and** adversarial unterminated-APC
prefixes: `feed(prefix); feed(b"\x1b[6n")` ⇒ `take_response().is_some()`.
Shipped together with the anywhere-ESC APC fix + 8 MiB payload bound it
forces, and the `ResponseWriter` failure logging (the `let _ =` fault-hider).

### L1b — the shell × interaction seam matrix (`src/shell_seam.rs`) — ✅ SHIPPED (2026-08-02)

L1 proves the loop runs for one shell down one path. L1b widens it to the
surface the 2026-08-02 cursor-landing hunt actually lived on, after that
hunt showed L1's shape was too narrow to catch what the operator saw.

**What the hunt exposed.** An interactive shell's on-screen geometry is not
owned by any one component. frost and frostmourne keep no cursor model —
they ask `ESC[6n` and repaint at whatever row comes back — so the picture is
a *negotiation* between the shell, tear's PTY + `PaneGrid`, and mado's
mirror `Terminal`. Seven separate unit-level checks passed while the
reported symptom stood: the VT engine, DECSC/DECRC, the right-prompt margin
probe, the CPR answer, the engate writeback, the L1 loop, the headless MCP
path. Correct components, and no test anywhere asserting the *negotiation*.

**The load-bearing row is `assert_grids_agree`.** Two independent VT parsers
consume the same byte stream: tear-core feeds `PaneGrid`, mado feeds
`Terminal` through engate. Nothing in the type system makes them agree, and
only mado's answers the shell's queries — so a wrap or width divergence does
not show up as a rendering artifact, it shows up as the SHELL being told the
wrong thing and painting its next prompt in the wrong place.

Shape: `SHELLS × Interaction::ALL`, every cell asserting the same typed
invariant set (query loop closed, grids + caret agree) plus its own
geometry. `Interaction::ALL` is derived, so a variant nobody wired into
`drive` is a non-exhaustive-match compile error, never a quietly missing
row (★★ CLOSED-LOOP MASS-SYNTHESIS). The row prints its own cell count so a
shrinking matrix can't read as a green one.

Two gates keep it honest:
- `seam_agreement_is_not_vacuous` — writes a glyph into mado's mirror that
  tear never saw and requires the comparison to notice. Without it,
  `assert_grids_agree` would rot into a check of nothing the day the two
  accessors collapse onto one source.
- Red run recorded: answering CPR one row low turns the matrix red, and the
  dump reproduces the operator's screenshot exactly (blank leading row,
  prompt pushed down one per cycle).

Local-only, same gate as L1 — a machine without frost/frostmourne SKIPs
loudly rather than passing quietly.

### L2 — GUI E2E via MCP against the BUILT closure — M2

A `mado e2e` clap subcommand (typed rmcp client; smoke matrix in shikumi
YAML), run by a nix app in the **nix repo** that resolves `mado` and
`frostmourne` **from the built system closure** — never cargo artifacts.
This is the only layer that catches deployment wiring (the E3 follows class):
matrix row 1 asserts the **running** shell's frost rev against the flake's
declared minimum.

Smoke matrix rows: launch → prompt visible (`snapshot_grid`); Enter → fresh
prompt (the E5 row); `echo MARKER` round-trip; `cd` → **wadachi records
exactly once** (hermetic DB via env override); Cmd+G → dir-picker overlay
opens (through the `simulate_chord` MCP tool; `send_keys` only reaches the
PTY).

Companion: the **closure-pin eval check** — ✅ SHIPPED (M0, nix
`parts/checks.nix`): known-fatal frost revs fail `nixos-eval`.

### L3 — fleet invariants — M3

- wadachi **single-recorder**: after `cd` via frost, drive mado
  `jump_to_recent_dir` + skim-cd; visit count stays 1
- smart-cd resolve rows; frecency parity skim-tab == wadachi-spec (proptest)
- tear `PaneGrid` passes the same VT conformance spec as mado's `Terminal`

## The typed contract — `(defterm-conformance …)` triplet

One shape consumed from both sides: a *persona* is a mock terminal (L0
drives frost with it); mado's `Terminal` / tear's `PaneGrid` are real
implementations proven against it (L1/L3). TYPED-SPEC triplet: typed Rust
border (`VtQuery`, `VtAnswer`, `AnswerPolicy`, `TerminalPersona`) + authored
Lisp spec (`specs/term-conformance.lisp`: query catalog DSR-6/DA1/DA2/
XTVERSION/OSC 10/11/DECRQSS, canonical personas, invariants) + interpreter
over a mockable `TermEnv` trait (`write`/`read(timeout)`/`now`).

Three-site rule, honestly: site 1 = frost L0 (local module today — one
consumer doesn't earn a crate). Site 2 = mado conformance → extract crate
**`espelho`** (BR-PT "mirror") at M1. Site 3 = tear `PaneGrid` at M3 proves
the shape ripened.

## Repo placement + CI wiring

| Layer | Repo | CI |
|---|---|---|
| L0 | frost `crates/frost/tests/persona_pty.rs` | cargo test / `nix flake check`; release-blocking (`needs:` in the auto-release shim) |
| L1 + proptest | mado (`tests/embedded_engate_smoke.rs` expansion; terminal.rs tests) | same shape; frostmourne as a checks-only flake input |
| L2 | mado (`mado e2e`) + nix (`apps.e2e-mado`) | self-hosted mac runner (GUI + Metal); nightly + rebuild-gating (fleet `rebuild` runs `.#e2e-mado` against the candidate closure before switch) |
| L3 | wadachi / skim-tab / nix matrix rows | per-repo `nix flake check` |
| closure-pin | nix `parts/checks.nix` | every `nixos-eval`, no runner constraints |

L0/L1 are GUI-free (GitHub-hosted runners suffice); **only L2 needs a window
server**.

## Milestones

- **M0 — SHIPPED 2026-06-10**: L0 persona harness (frost 88cd076, teeth
  proven against pre-fix frost); mado CPR-liveness ∀-prefix tests + anywhere-
  ESC APC fix + payload bound + ResponseWriter logging (mado 7748f47);
  nix frost pin bump + closure-pin check. CPR-retry deployed (frost 84b3b71).
- **M1 — LANDED 2026-06-10 (same day)**: ✅ L1 embedded test vs real
  frostmourne + `ProbeCounters` (mado `src/l1_engate_loop.rs`); ✅ the
  defnotify engine root-cause+fix (kqueue-deletion via fd cycling —
  `redirect::touched_std_fds`, frost 1f66d1c); ✅ E5-faithful frostmourne-rc
  persona row (frost L0, local-discovery); ✅ `espelho` triplet built (typed
  border + personas incl. AnswerThenMute + interpreter + Lisp spec with the
  host×guest matrix; **escriba added as a guest** — "together and apart");
  ✅ reedline fork (CPR-as-optimization; frost Mute row upgraded to full
  no-freeze round-trip); ✅ escriba-tui persona row (alt-screen entry,
  mode-restore via termios witness, mute-survival, insert round-trip).
  Pending publishes: espelho + reedline repos (operator/CLI flow), frost
  fork-URL wiring. Honest residuals: fd0-targeting builtin redirects
  (input-liveness, needs event-source reset); escriba emits no VT queries
  yet (rows hold the invariant prospectively); upstream tear
  `kill_session` lock-across-wait deadlock (found by L1 teardown).
- **M2**: `mado e2e` + `simulate_chord` MCP tool + shikumi smoke matrix;
  fix kanshou GUI-forwarding; `.#e2e-mado` from the built closure on a
  self-hosted mac runner; rebuild-gate wiring.
  **mado-side SHIPPED 2026-06-10**: `mado e2e` (typed rmcp client
  spawning `mado mcp`; 4-row matrix spawn_term → prompt_visible →
  enter_fresh_prompt → echo_marker; typed JSON summary, nonzero exit
  on any row; rows are typed Rust constants — shikumi matrix YAML
  still pending); `simulate_chord` (chord → Action resolved in the
  GUI process via a kanshou `simulate_chord` method leaf + typed
  `InjectedActions` queue drained by the tear-mode event loop; typed
  `not-forwardable` / `no-injection-sink` / `no-binding` errors);
  kanshou forwarding fixed upstream (kanshou 2bfa132). First
  frostmourne run caught a real E2-class defect: headless
  `spawn_term` sessions parsed VT queries but never wrote
  `take_response()` back to the PTY — reedline stalled on CPR;
  reader-pump write-back + `reader_pump_answers_dsr…` guard shipped.
  Remaining: shikumi matrix YAML, nix `.#e2e-mado` app, rebuild-gate.
- **M3**: L3 fleet invariants; tear adopts espelho (third site); nightly
  wall-clock soak; all gates release/rebuild-blocking.

## Incidents this harness would have caught

| Incident | Caught by |
|---|---|
| CPR death (E2, mute terminal fatal) | L0 `MuteDsr` — proven (fails on pre-fix frost) |
| Frozen prompt (E4, retry eats input) | L0 no-freeze row (arrives with the M1 fork) |
| Freeze-on-Enter / answer-loss race (E5) | L1 post-Enter CPR row + L0 frostmourne-rc row (M1) |
| follows-stale-binary (E3) | closure-pin (shipped) + L2 running-rev assertion (M2) — only a layer that runs the BUILT closure can catch deployment wiring |
| APC swallow black-hole (latent) | mado ∀-prefix CPR-liveness proptest — shipped, kills the class |
| frost picker stdio 2026-05-21 | L0 (real binary under PTY) + L2 |

A build that is not installed yet can be seen and driven without a window: `mado inside --still`
([`INSIDE.md`](./INSIDE.md)).
