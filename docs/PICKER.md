---
kind: reference
watches: src/picker/maps.rs, src/config.rs#PickerConfig
checked: 2026-12-24
seal: b433f251d8ef
---

# The Ctrl-S picker

```mermaid
flowchart LR
  open([Ctrl-S]) --> insert
  insert["INSERT<br/>type to filter"] -- Esc --> normal["NORMAL<br/>cursor on the name"]
  normal -- "gi" --> insert
  normal -- "o" --> new["INSERT<br/>name of a new session"]
  new -- Enter --> done([session])
  new -- Esc --> normal
  normal -- "i a cw cc" --> rename["RENAME<br/>edit on the row"]
  rename -- "Esc / Enter: save" --> normal
  normal -- "/ ?" --> search["SEARCH"]
  search -- "Enter / Esc" --> normal
  insert -- Enter --> done
  normal -- Enter --> done
  normal -- "q / Esc" --> closed([closed])
```

## Default keys, normal mode

| Do | Keys |
|---|---|
| Move | `j` `k` `gg` `G` `5G` `Ctrl-d` `Ctrl-u` `Ctrl-f` `Ctrl-b` |
| Open the session | `Enter` |
| Make a session | `o`, type its name, `Enter` |
| Edit the name | `i` `a` `I` `A` `x` `r` `s` `c{motion}` `d{motion}` `ciw` `cc` `C` `D` `p` |
| Undo, redo, repeat | `u` `Ctrl-r` `.` |
| Delete the row | `dd`, `3dd` |
| Copy the name | `yy` `Y` `y{motion}` |
| Search | `/` `?` `n` `N` `*` `#` |
| Mark, jump | `m{a-z}` `'{a-z}` |
| Reattach | `gr` |
| Back to the filter | `gi` |

- ⚠️ `u` brings back a name or a dismissed suggestion. It cannot bring back a deleted session or preset.
- A count on `dd` takes the rows below, never the ones above.
- If the row under the cursor goes away by itself, a delete or a name edit in the next 300 ms does nothing.

## Settings, under `picker`

| Setting | Values, default first | Controls |
|---|---|---|
| `keys` | `vim`, `plain` | modes, or the old single mode |
| `normal_keys` | `vim`, `line`, `list` | the normal-mode key set |
| `insert_keys` | `vim`, `readline`, `motion` | the insert-mode key set |
| `open_mode` | `insert`, `normal` | the mode the picker opens in |
| `rename_escape` | `save`, `discard` | what `Esc` does to a name edit |
| `wrap` | `insert`, `always`, `never` | where a move wraps past the ends |
| `confirm_delete` | `false`, `true` | the same `dd` twice to delete |
| `help` | `short`, `full`, `off` | the key line on the card |
| `labels` | `symbols`, `words` | how the card speaks |
| `cursor`, `cursor_blink`, `cursor_blink_ms` | `vim`, `false`, `530` | the cursor |
| `rename_prefill` | `true`, `false` | the rename prompt of `line` and `list` |
| `bindings` | empty | your own keys |

In Nix: `blackmatter.components.mado.extraSettings.picker = { … };`

## Your own keys

```yaml
picker:
  bindings:
    insert: { jk: <Esc> }
    normal: { X: dd, dd: <Nop> }
```

- Tables: `insert`, `normal`, `search`, `rename`. Each entry is `keys: keys`, like vim's `noremap`.
- `<Nop>` turns a key off. The right side can be several keys.
- A bad entry is refused alone. The card names the first one; the log names all.
- The `rename` table needs `normal_keys: vim`.

## The keys before 2026-12-24

```yaml
picker: { normal_keys: line, insert_keys: readline, wrap: always, help: full }
```

Related: [ROADMAP](ROADMAP.md) · [SUGGESTION-STREAM](SUGGESTION-STREAM.md) · [README](../README.md)
