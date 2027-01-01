---
kind: receipt
---

# Why the spec of mado says what it says

What was read, and on which day. The reasons are records in [`philosophy/`](../philosophy/README.md), each with its number, its source and what would end it.

🟢 read in the code that day · 📖 from a page, with its date · ⚠️ guess

```mermaid
flowchart LR
  docs["📖 docs<br/>plans and audits since May 2026"] -->|each row read again| code["🟢 src and tests"]
  code -->|has a test| promises
  code -->|absent| owed
  code -->|differs from a page| claims
```

| Read | What | Record | |
|---|---|---|---|
| 2027-01-01, `ce9588d` | sixteen layers and their order | [`knowing`](../philosophy/knowing.md): layers-in-one-order | ⚠️ |
| | 35 uses against the order, in one circle | `knowing`: layers-have-a-circle | 🟢 |
| | four modules that use no other | `knowing`: four-free-modules | 🟢 |
| | 88 of 2,390 tests became promises | `knowing`: promises-a-person-would-miss | ⚠️ |
| | seven promises are held by less than a run everywhere | `knowing`: promises-held-by-less | 🟢 |
| | all 38 debts are absent | `knowing`: debts-are-absent | 🟢 |
| | the fuzzer needs a door into the crate | `knowing`: fuzzer-needs-a-door | 🟢 |
| | two pages differ on the glow | [`meeting`](../philosophy/meeting.md): glow-waits | 🟢 |
| 2026-10-24, [`ROADMAP.md`](../docs/ROADMAP.md) | sensors first | [`speed`](../philosophy/speed.md): sensors-first | 📖 |
| | the targets, and one budget file | `speed`: targets-of-october, one-budget-file | ⚠️ |
| 2026-10-07, [tear's `PERFORMANCE.md`](https://github.com/pleme-io/tear/blob/main/docs/PERFORMANCE.md) | a key needs a handle that queues | `speed`: key-waits-for-a-queue | 📖 |

Left out on purpose: what tear's plan decides (`speed`: tear-decides-the-order), and what nobody asked for (`knowing`: a-wish-makes-a-road).
