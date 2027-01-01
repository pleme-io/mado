# contained: Nothing a program prints can stop mado, and what could is in few, named places

Rendered by `shinchoku road render contained.b`, never edited. Why: docs/ROADMAP.md, phase P5

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  sensors_budget["sensors:budget"]:::ready
  contained_corpus["corpus"]:::ready
  contained_corpus --> contained_fuzz_day["fuzz-day"]:::waits
  contained_seams["seams"]:::ready
  sensors_budget --> contained_panics["panics"]:::waits
  contained_crash["crash"]:::ready
```

| | |
|---|---|
| goal | Nothing a program prints can stop mado, and what could is in few, named places |
| next | corpus |
| waits for the operator | nothing |
| spent; left | nothing; 2 x M + 3 x S |
| the end | fuzz-day, seams, panics, crash |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | corpus | the terminal replays a kept fuzz corpus without a panic, and a fuzzer... |  | M |
| ➖ | fuzz-day | the fuzzer runs for 24 hours and finds no crash |  | S |
| 🟢 | seams | unsafe code compiles only in the named seams |  | M |
| ➖ | panics | the count of unwrap, expect and panic outside tests only falls |  | S |
| 🟢 | crash | status tells the uptime and the last crash |  | S |
