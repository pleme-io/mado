# reach: What people expect of a terminal in 2026 and mado does not do yet

Rendered by `shinchoku road render reach.b`, never edited. Why: docs/GAP-ANALYSIS.md and docs/COMPETITIVE.md, each row read again in the code on 2027-01-01

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  reach_shader["shader"]:::ready
  reach_contrast["contrast"]:::ready
  reach_shader & reach_contrast --> reach_knobs["knobs"]:::waits
  reach_composing["composing"]:::ready
  reach_xtgettcap["xtgettcap"]:::ready
  reach_modified_keys["modified-keys"]:::ready
  reach_pixel_mouse["pixel-mouse"]:::ready
  reach_graphemes["graphemes"]:::ready
  reach_in_band["in-band"]:::ready
  reach_block["block"]:::ready
  reach_hints["hints"]:::ready
```

| | |
|---|---|
| goal | What people expect of a terminal in 2026 and mado does not do yet |
| next | shader |
| waits for the operator | nothing |
| spent; left | nothing; 6 x M + 5 x S |
| the end | knobs, composing, xtgettcap, modified-keys, pixel-mouse, graphemes, in-band, block, hints |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | shader | a shader of your own runs after the last pass, as README.md says |  | M |
| 🟢 | contrast | text that is too close to its background is lifted to the declared co... |  | S |
| ➖ | knobs | no setting is parsed and then ignored: each is read, or is gone from ... |  | M |
| 🟢 | composing | text in composition is drawn at the cursor and not sent |  | M |
| 🟢 | xtgettcap | XTGETTCAP is answered from the capabilities mado advertises |  | S |
| 🟢 | modified-keys | modifyOtherKeys gives a program every modifier |  | S |
| 🟢 | pixel-mouse | mouse mode 1016 reports pixels |  | S |
| 🟢 | graphemes | mode 2027 gives a whole grapheme one width |  | M |
| 🟢 | in-band | mode 2048 tells a new size in the stream |  | S |
| 🟢 | block | a block selection copies a rectangle |  | M |
| 🟢 | hints | each link on the screen opens with two keys |  | M |
