---
kind: reference
watches: src/panels/config.rs, src/panels/document.rs
checked: 2027-01-01
seal: 1a14718678d0
---

# Panels: a small window that says what is happening

```mermaid
flowchart LR
  P["a program writes<br/>panel.json"] -->|atomic rename| W["mado sees the<br/>file change"]
  V["a vigy<br/>mado_panel(...)"] --> S
  M["an MCP tool<br/>panel_set"] --> S
  W --> S["panel store"]
  S -->|"new words, or a<br/>staleness deadline"| D["one frame"]
  S -->|"nothing changed"| Z["the loop sleeps"]
```

A panel is a few lines of text in the window. You declare it in the config. A
program, a vigy or an agent writes its words. You drag it where you want it.

**The rule that matters: a dead writer never looks like "all quiet".** When the
words are too old, or the file is gone or does not parse, the panel stays. It dims
its last lines and says for how long.

| | Fresh | Stale |
|---|---|---|
| Header | `builds` | `builds          stale 3m · no update` |
| Lines | full colour | the last lines, dimmed |
| With no lines | hidden (`show: content`) | drawn, under the panel's name |

## Declare one

```yaml
panels:
  enabled: true
  items:
    - name: board
      source: { kind: file, path: "~/.local/state/builds/panel.json" }
    - name: weather
      source: { kind: push }
      corner: bottom_right
      cols: 26
```

| Key | Default | Meaning |
|---|---|---|
| `name` | none | `a-z`, `0-9` and `-`. Unique. |
| `enabled` | `true` | Draw this panel. |
| `source` | `{ kind: push }` | `{ kind: file, path }`, or `{ kind: push }` for a vigy or an MCP tool only. |
| `corner` | `top_left` | `top_left`, `top_right`, `bottom_left`, `bottom_right`. |
| `text` | `behind` | What the terminal text does: `behind` floats the panel over it, `around` gives the panel room of its own. |
| `drag` | `card` | What you drag it by: `card` (any part), `title` (the first row), `none`. |
| `at` | none | With `text: behind`, a start that is no corner: `{ x: 0.5, y: 0.0 }` is the middle of the top edge. |
| `remember` | `true` | Keep the place you dragged it to for the next window. |
| `cols` | `48` | Width in cells of the panel font, 8 to 240. |
| `max_rows` | `8` | Lines drawn, 1 to 60. The rest become one `+N` line. |
| `font_scale` | `0.85` | Factor of the terminal font, 0.5 to 2.0. |
| `margin` | `10` | Logical pixels to the window edge, 0 to 400. |
| `opacity` | `0.94` | Opacity of the card, as the eye sees it: at 0.94 the text behind is all but gone. The panel's own text stays at full strength. |
| `show` | `content` | `content` hides a panel with no title and no lines. `always` draws it, with `no data yet` before the first document. |
| `dodge` | `slide` | With the terminal caret under it: `slide` to the other side, `fade`, or `none`. |
| `open` | `click` | How a line's link opens: `click`, `modifier_click` (`links.modifier`), or `none`. |

- With no items, mado draws nothing and starts no thread.
- A bad item is refused alone. Its siblings stand, and `panel_list` names it.
- A saved config applies live. A panel keeps its words when its name and source stay.
- Panels in one corner stack in list order.
- A panel that cannot slide clear of the caret fades.
- From Nix: `blackmatter.components.mado.panels`, with the same keys.

## Float over the text, or move the text

```text
text: behind                          text: around
┌──────────────┐ost/build             ┌──────────────┐
│ on call · 2  │ompiling api          │ on call · 2  │
│ ● api: red   │est result: ok        │ ● api: red   │
└──────────────┘                      └──────────────┘
$ make check                          $ make check
   Compiling api                         Compiling api
```

| | `behind` | `around` |
|---|---|---|
| Text under the panel | yes; drag the panel away to read it | never |
| Rows of the shell | all | fewer, by the room of `max_rows` and three more panel rows |
| Where a drag leaves it | where you drop it | the nearest corner |
| New words | redraw the panel | redraw the panel; the shell is not resized |

- A terminal is a grid of full rows, so text cannot flow along the side of a panel.
  The room is a band at the top or the bottom edge.
- The shell is resized once, when you drop the panel at the other edge, and not
  while you drag.
- Hidden panels give their room back. So does a window where the room would take
  more than half of the height: there the panel floats.
- The place is a share of the free room, so a panel stays in the window when you
  resize it. It is kept in `panel-places.json` in mado's state directory. A new
  `corner` or `at` in the config wins over it.

## Write the document

UTF-8 JSON, 64 KiB at most. Every field is optional.

```json
{"title":"builds","tone":"warn","at":"2026-12-31T10:00:00Z","stale_after_s":120,
 "lines":[{"glyph":"●","tone":"bad","text":"api: tests red","detail":"12m",
           "link":"https://example.com/1"}],
 "footer":"2 open"}
```

| Field | Meaning |
|---|---|
| `tone` | `bad`, `warn`, `good`, `info`, `dim`, `plain`. Colours come from the live theme. |
| `at` | When the writer looked, RFC 3339. Without it, the time of the write. |
| `stale_after_s` | The promise: a new document comes within this time. Without it, age alone never makes the panel stale. |
| `lines[].glyph` | At most two cells. It carries the tone, and the text stays readable. |
| `lines[].link` | `http`, `https` or `file`. It opens as any other link in mado. |

- **Write to a temporary file in the same directory, then rename it.** mado follows
  the directory, so the directory and the file can appear later.
- Set `stale_after_s` to about three times your interval.
- The text is untrusted. mado strips control and bidirectional characters, drops
  other link schemes, ignores a field of the wrong type, and drops a bad line alone.

## Push from inside

| From | Write | Empty | Read |
|---|---|---|---|
| blue vigy | `mado_panel(name, json)` | `mado_panel_clear(name)` | |
| tatara-lisp vigy | `(mado-panel name json)` | `(mado-panel-clear name)` | |
| MCP | `panel_set` | `panel_clear` | `panel_list` |

- The vigy words return `false` when no declared push panel takes the document, or
  when it does not parse.
- **A push reaches one mado process; a file reaches every one.** With several
  windows, use a file.

## Pointer and keys

- A panel never takes the focus and never eats a key.
- Press and move to drag a panel. Over it the pointer is an open hand, and a closed
  hand while you drag.
- A click without a move on a linked line opens the link. Every other click passes
  through to the terminal when you release the button.
- To select text behind a panel, drag the panel away, or hide it.
- A linked line has a faint underline. Under the pointer it lights up and the
  pointer becomes the hand.
- Four actions, with no default chord. Bind them in `keybinds.custom` (from Nix:
  `blackmatter.components.mado.keybinds.custom`) or with `bind(...)` in `mado.b`.

| Action | Does |
|---|---|
| `toggle_panels` | hides and shows all panels |
| `toggle_panels_around` | floats them, or moves the text, until the next config change |
| `turn_panels` | sends each to the next corner, clockwise |
| `panels_home` | sends each back to its declared place and forgets where you dragged it |

## Cost

| State | Work |
|---|---|
| No panel declared | One atomic load per question from the frame loop. |
| Words, nothing changes | None. The loop sleeps until the staleness deadline. |
| New words | One frame. |
| Stale | One frame each time the age text changes: a minute, then an hour, then a day. |

## Code

| File | Holds |
|---|---|
| `src/panels/config.rs` | the typed items and the refusals |
| `src/panels/document.rs` | the document, its limits and its cleaning |
| `src/panels/feed.rs` | fresh, stale and why |
| `src/panels/view.rs` | what one panel says now, as rows |
| `src/panels/layout.rs` | corners, stacking, the dodge, the room for `around` |
| `src/panels/place.rs` | where a panel was dropped, and the file that keeps it |
| `src/panels/paint.rs` | cards, inks and click zones |
| `src/panels/watch.rs` | the file watcher |
| `src/panels/store.rs` | the live state every surface reads |

Related: [`BLUE-WORLD.md`](./BLUE-WORLD.md) (vigies and `mado.b`) ·
[`GLASS.md`](./GLASS.md) (the window's shape) ·
[`NOTIFICATIONS.md`](./NOTIFICATIONS.md) (when to interrupt instead) ·
[`SUGGESTION-STREAM.md`](./SUGGESTION-STREAM.md) (the Ctrl-S board) ·
[`INSIDE.md`](./INSIDE.md) (try a new build in a pane).
