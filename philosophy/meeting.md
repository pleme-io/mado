# meeting: what a person sees and touches, and how it behaves

Rendered by `shinchoku why render meeting.b`, never edited. Long form: [`docs/PANELS.md`](../docs/PANELS.md), [`docs/GLASS.md`](../docs/GLASS.md), [`docs/PICKER.md`](../docs/PICKER.md), [`docs/MOTION.md`](../docs/MOTION.md)

```mermaid
flowchart LR
  classDef chosen fill:#1565c0,color:#fff
  classDef measured fill:#2e7d32,color:#fff
  classDef read fill:#a5d6a7,color:#000
  classDef assumed fill:#ef6c00,color:#fff
  classDef word fill:#eceff1,color:#000
  meeting_flat_and_calm["flat-and-calm"]:::chosen
  meeting_glow_waits["glow-waits"]:::read
  meeting_a_dead_writer_never_looks_quiet["a-dead-writer-never-looks-quiet"]:::chosen
  meeting_room_is_a_band["room-is-a-band"]:::chosen
  meeting_light_as_the_compositor_blends["light-as-the-compositor-blends"]:::measured
  meeting_glass_is_sharp["glass-is-sharp"]:::chosen
  meeting_window["window"]:::word
  meeting_panel["panel"]:::word
  meeting_place["place"]:::word
  meeting_glass["glass"]:::word
  meeting_flat_and_calm["flat-and-calm"] --> meeting_glow_waits
  meeting_panel["panel"] --> meeting_a_dead_writer_never_looks_quiet
  meeting_panel["panel"] --> meeting_room_is_a_band
  meeting_place["place"] --> meeting_room_is_a_band
  meeting_glass["glass"] --> meeting_light_as_the_compositor_blends
  meeting_glass["glass"] --> meeting_glass_is_sharp
  growing_pane["growing:pane"] --> meeting_window
  meeting_window["window"] --> meeting_panel
  meeting_panel["panel"] --> meeting_place
  meeting_window["window"] --> meeting_glass
```

## What we believe

🧭 chosen by us · 🟢 measured by us · 📖 read in a source · ⚠️ assumed, not shown yet · 🔎 asked at its source

| | belief | says | because | falls when | |
|---|---|---|---|---|---|
| 🧭 | **flat-and-calm** | mado is a terminal that you do not notice: flat, sharp, calm in its motion, and without a shadow | the destination in docs/ROADMAP.md, 2026-10-24; the shadow of the cards is off by default since 2026-10-22 (commit 2efef0a) | 🔎 the default look draws a shadow | v1 · 2026-10-24 · seen 2027-01-01 |
| 📖 | **glow-waits** | two of our pages part on the glow of the exit status, so the operator says whether it starts on | docs/ROADMAP.md wants no glow, docs/NOTIFICATIONS.md says it is on by design, and the code has it on; all three read on 2027-01-01 | one of the two pages changes its word, or the operator answers | v1 · 2027-01-01 · seen 2027-01-01 |
| 🧭 | **a-dead-writer-never-looks-quiet** | a panel whose writer stopped keeps its last words, dims them, and says for how long | a dead writer must never look like `all quiet` (docs/PANELS.md, 2026-12-31) | 🔎 a panel whose promise ran out still looks fresh | v1 · 2026-12-31 · seen 2027-01-01 |
| 🧭 | **room-is-a-band** | room for a panel is a band at the top or the bottom edge, and new words never change its size | new words draw the panel again and leave the size of the shell alone (docs/PANELS.md, 2027-01-01) | 🔎 new words in a panel resize the shell | v1 · 2027-01-01 · seen 2027-01-01 |
| 🧭 | **defaults-change-nothing** | a new look of the window is a setting, and its default gives the picture of before | 54 scenes of an opaque window were the same with and without the code of the glass (commit 7995ccc, 2026-11-03) | 🔎 a new setting changes a window that does not name it | v1 · 2026-11-03 · seen 2027-01-01 |
| 🟢 | **light-as-the-compositor-blends** | one last pass stores each translucent pixel in the values in which the compositor blends | stored in linear light, nord0 at 50% gives 31 where 23 is right, and the edge of a white glyph gives more light than it covers (docs/GLASS.md, 2026-11-03) | 🔎 glass has another colour than its theme under a compositor that we support | v1 · 2026-11-03 · seen 2027-01-01 |
| 🧭 | **glass-is-sharp** | glass shows sharply what is behind it | docs/GLASS.md, 2026-11-03; nothing reads `appearance.background_blur` |  | v1 · 2026-11-03 · seen 2027-01-01 |
| 🧭 | **the-name-is-the-line** | in the Ctrl-S picker, the vim keys edit the name of the chosen session | the name is the text on the line under the cursor, so a vim key has one target (commit 8e94198, 2026-12-24; docs/PICKER.md) | 🔎 an operator of vim in normal mode changes the filter and not the name | v1 · 2026-12-24 · seen 2027-01-01 |
| 🧭 | **motion-is-time** | where a moving thing stands follows from the time that passed, never from the number of frames | the flash of the bell counted frames, and at 120 Hz it was over in half the time (docs/MOTION.md, 2026-07-16) |  | v1 · 2026-07-16 · seen 2027-01-01 |
| 🧭 | **no-script-for-a-notice** | a notification goes through a script only when a person asks for that | `osascript` sent it in the name of Script Editor, asked for a permission and lost the urgency (docs/NOTIFICATIONS.md, 2026-07-04) |  | v1 · 2026-07-04 · seen 2027-01-01 |
| 🧭 | **bold-is-bright** | bold text in one of the first eight colours is drawn in the bright form of that colour | older terminals do so, and programs that send exact colours are not touched (CLAUDE.md, 2026-03-08) | 🔎 bold text in a basic colour keeps the dark form | v1 · 2026-03-08 · seen 2027-01-01 |

## What we turned down

| not this | because | we chose |
|---|---|---|
| text that flows along the side of a panel | a terminal is a grid of full rows | room-is-a-band |
| premultiply in linear light and let the surface convert it | it stores too much light | light-as-the-compositor-blends |
| a blurred background | mutter has no protocol by which a program can ask for it (commit 7995ccc) | glass-is-sharp |
| keys that move over the sessions and edit the filter in one mode | one mode had two targets, and the actions on a session sat on keys that vim does not have; the old keys stay as settings | the-name-is-the-line |
| a counter of frames | a faster screen plays it faster | motion-is-time |
| the same form for the snow and the glide of a scroll | they have no end and no length, so a form with both does not fit them (docs/MOTION.md) | motion-is-time |
| `osascript` as the default | the wrong sender, a question to the person, no urgency, and one process for each notice | no-script-for-a-notice |

## The words

| word | means | not to be taken for | held by | also called | |
|---|---|---|---|---|---|
| **window** | what the desktop shows of mado: one pane of tear, or one shell of its own | a window of tear or tmux, which is a set of panes in a session | src/gui_tear_attach.rs, src/single_pane.rs |  | v1 · 2026-05-17 · seen 2027-01-01 |
| **panel** | a few lines of text in the window that a person declares and a program writes | a pane, which runs a shell; `FloatPanel` in the code, which is a page of the browser | src/panels |  | v1 · 2026-12-31 · seen 2027-01-01 |
| **place** | where a panel stands now: a corner, or a share of the free room | the `corner` or `at` of the configuration, which is where it starts | src/panels/place.rs Place |  | v1 · 2027-01-01 · seen 2027-01-01 |
| **glass** | a translucent window, with its rounded shape and its rim, where the compositor grants it | frost, which is rime in the margin of the glass; the opacity of a panel | src/glass.rs |  | v1 · 2026-11-03 · seen 2027-01-01 |

## How it changed

| | day | what | now says |
|---|---|---|---|
| ➕ | 2027-01-01 | place | where a panel stands now: a corner, or a share of the free room |
| ➕ | 2027-01-01 | room-is-a-band | room for a panel is a band at the top or the bottom edge, and new words never change its size |
| ➕ | 2027-01-01 | glow-waits | two of our pages part on the glow of the exit status, so the operator says whether it starts on |
| ➕ | 2026-12-31 | panel | a few lines of text in the window that a person declares and a program writes |
| ➕ | 2026-12-31 | a-dead-writer-never-looks-quiet | a panel whose writer stopped keeps its last words, dims them, and says for how long |
| ➕ | 2026-12-24 | the-name-is-the-line | in the Ctrl-S picker, the vim keys edit the name of the chosen session |
| ➕ | 2026-11-03 | glass | a translucent window, with its rounded shape and its rim, where the compositor grants it |
| ➕ | 2026-11-03 | glass-is-sharp | glass shows sharply what is behind it |
| ➕ | 2026-11-03 | light-as-the-compositor-blends | one last pass stores each translucent pixel in the values in which the compositor blends |
| ➕ | 2026-11-03 | defaults-change-nothing | a new look of the window is a setting, and its default gives the picture of before |
| ➕ | 2026-10-24 | flat-and-calm | mado is a terminal that you do not notice: flat, sharp, calm in its motion, and without a shadow |
| ➕ | 2026-07-16 | motion-is-time | where a moving thing stands follows from the time that passed, never from the number of frames |

3 older: `shinchoku why changed meeting.b`.
