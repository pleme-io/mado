---
kind: howto
watches: Cargo.toml#tear-client
checked: 2026-12-31
seal: b9b07accbd0e
---

# Moving a sibling pin (tear, izumi, madori)

Up: [`CLAUDE.md`](../CLAUDE.md)

| Rule | Why |
|---|---|
| push the sibling first, then pin its rev | a lock must never name a rev nobody can fetch |
| no plain `cargo` between two `--config patch` runs | it writes `Cargo.lock` back to the pinned rev, without a warning |
| move pins that share a signature together | one alone is red in exactly one direction |

## The session it comes from (moved from `CLAUDE.md`)

**Both sibling pins are current as of 2026-07-31** — `tear@1c1007d` and
`izumi@c2b48c0`. For one session each pin lagged its own absorbed source
on purpose, because committing a lock that names an unfetchable rev is
worse than one naming a stale rev; verification ran under a `--config
patch` override until the siblings were pushed.

Two things learned there, kept because they will recur:

**A `--config patch` override is not sticky.** Any plain `cargo`
invocation interleaved with the patched ones re-resolves against the
pinned rev and silently rewrites `Cargo.lock` back. It surfaces as a
genuine `no method named …` against the old crate, NOT as
`Patch … was not used` — so the obvious check does not catch it.

**Absorbing a signature ahead of its pin makes the tree red in exactly one
direction.** Bumping izumi alone still failed with `this method takes 4
arguments but 5 arguments were supplied`, because the tear pin had not
moved yet. Both halves have to land together; the compiler is what
enforces it, not the note.
