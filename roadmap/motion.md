# motion: What moves is calm, can be turned round, and drops no frame

Rendered by `shinchoku road render motion.b`, never edited. Why: docs/MOTION.md and docs/ROADMAP.md, phase P4

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  sensors_dropped["sensors:dropped"]:::waits
  motion_spring["spring"]:::ready
  motion_spring --> motion_picker["picker"]:::waits
  motion_picker --> motion_quick_terminal["quick-terminal"]:::waits
  motion_still["still"]:::ready
  motion_crisp["crisp"]:::ready
  sensors_dropped --> motion_fixtures["fixtures"]:::waits
  motion_fixtures & motion_quick_terminal & motion_crisp --> motion_seen["seen"]:::waits
```

| | |
|---|---|
| goal | What moves is calm, can be turned round, and drops no frame |
| next | spring |
| waits for the operator | nothing |
| spent; left | nothing; 3 x M + 4 x S |
| the end | still, seen |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | spring | the house has one spring: it settles, and passes its target only as f... |  | M |
| ➖ | picker | the picker moves on the spring of ishou as it moved on its own |  | S |
| ➖ | quick-terminal | the quick terminal slides on the spring and can be turned round |  | M |
| 🟢 | still | every surface that moves has a still form for less motion |  | S |
| 🟢 | crisp | a surface at rest stands on whole device pixels |  | S |
| ➖ | fixtures | a scroll, a resize and the picker drop no frame on a false clock |  | M |
| ➖ | seen | ten minutes of scroll, resize and picker on a real panel drop no frame |  | S |
