# quiet: Nobody waits for mado and nobody pays for it: no work at idle, a key within one refresh, memory inside a budget

Rendered by `shinchoku road render quiet.b`, never edited. Why: docs/ROADMAP.md, phases P1 to P3

```mermaid
flowchart LR
  classDef done fill:#2e7d32,color:#fff
  classDef assumed fill:#ef6c00,color:#fff
  classDef taken fill:#1565c0,color:#fff
  classDef ready fill:#a5d6a7,color:#000
  classDef asks fill:#fdd835,color:#000
  sensors_footprint["sensors:footprint"]:::waits
  quiet_idle["idle"]:::ready
  quiet_idle --> quiet_late_paints["late-paints"]:::waits
  quiet_glow["glow"]:::asks
  quiet_glow --> quiet_glow_off["glow-off"]:::waits
  quiet_link["link"]:::ready
  quiet_link --> quiet_keys["keys"]:::waits
  quiet_history["history"]:::ready
  quiet_images["images"]:::ready
  quiet_keys & quiet_late_paints --> quiet_key_seen["key-seen"]:::waits
  quiet_history & quiet_images & sensors_footprint --> quiet_size_seen["size-seen"]:::waits
```

| | |
|---|---|
| goal | Nobody waits for mado and nobody pays for it: no work at idle, a key within one refresh, memory inside a budget |
| next | idle |
| waits for the operator | glow |
| spent; left | nothing; 6 x S + 4 x M |
| the end | glow-off, key-seen, size-seen |

✅ done · ⚠️ assumed · 🔵 in work · 🟢 ready · 🟡 asks the operator · ➖ waits · ❔ not known

| | step | says | by | price |
|---|---|---|---|---|
| 🟢 | idle | sixty idle seconds on a false clock paint nothing |  | S |
| ➖ | late-paints | at most one paint in a hundred changes no pixel |  | M |
| 🟡 | glow | the operator says whether the exit-code glow starts off |  | S |
| ➖ | glow-off | the exit-code glow starts off, and one setting brings it back |  | S |
| 🟢 | link | a handle on a tear session only queues, and never waits for an answer |  | M |
| ➖ | keys | a key makes no tear call on the UI thread |  | M |
| 🟢 | history | one byte budget holds the history of a session in both parsers |  | M |
| 🟢 | images | one byte budget holds the images of all terminals |  | S |
| ➖ | key-seen | a key is on the glass within 16.7 ms at p99, in an hour of real work |  | S |
| ➖ | size-seen | one session stays under 150 MB in an hour of real work |  | S |
