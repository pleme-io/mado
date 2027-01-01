# sensors: Every speed, size and smoothness of mado is a number, and a check refuses a worse one

Rendered by `shinchoku road render sensors.b`, never edited. Why: docs/ROADMAP.md, phase P0

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  sensors_budget["budget"]:::ready
  sensors_budget --> sensors_frame_time["frame-time"]:::waits
  sensors_frame_time --> sensors_gpu_time["gpu-time"]:::waits
  sensors_frame_time --> sensors_dropped["dropped"]:::waits
  sensors_budget --> sensors_launch["launch"]:::waits
  sensors_budget --> sensors_footprint["footprint"]:::waits
  sensors_budget --> sensors_flood["flood"]:::waits
  sensors_gpu_time & sensors_dropped & sensors_launch & sensors_footprint & sensors_flood --> sensors_ceilings["ceilings"]:::waits
```

| | |
|---|---|
| goal | Every speed, size and smoothness of mado is a number, and a check refuses a worse one |
| next | budget |
| waits for the operator | nothing |
| spent; left | nothing; 6 x S + 2 x M |
| the end | ceilings |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | budget | a number past its ceiling in the budget file is refused |  | S |
| ➖ | frame-time | each painted frame adds one sample to a histogram of frame times |  | S |
| ➖ | gpu-time | the GPU time is told where the GPU can tell it, and is blind elsewhere |  | M |
| ➖ | dropped | a present later than one refresh after its demand is counted |  | S |
| ➖ | launch | the phases of the start are on frame_perf, in order |  | S |
| ➖ | footprint | status tells the memory the system charges mado for |  | S |
| ➖ | flood | mado bench sends 100 MB of output through the parser and tells a rate |  | M |
| ➖ | ceilings | every row of the budget file has a ceiling |  | S |
