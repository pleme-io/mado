# blue: A person who writes blue needs no YAML, and sees in blue how each surface moves

Rendered by `shinchoku road render blue.b`, never edited. Why: docs/BLUE-WORLD.md and docs/ROADMAP.md, phase P6

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  motion_picker["motion:picker"]:::waits
  motion_still["motion:still"]:::ready
  blue_round_trip["round-trip"]:::ready
  blue_round_trip --> blue_alone["alone"]:::waits
  motion_picker & motion_still --> blue_recipes["recipes"]:::waits
  blue_recipes --> blue_live["live"]:::waits
```

| | |
|---|---|
| goal | A person who writes blue needs no YAML, and sees in blue how each surface moves |
| next | round-trip |
| waits for the operator | nothing |
| spent; left | nothing; 3 x M + S |
| the end | alone, live |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | round-trip | a configuration goes from blue to YAML and back and is the same |  | M |
| ➖ | alone | a window starts from mado.b alone, and the YAML is written from it |  | M |
| ➖ | recipes | every surface that moves names its recipe: a spring or a fade, from t... |  | M |
| ➖ | live | an edited recipe moves the open window |  | S |
