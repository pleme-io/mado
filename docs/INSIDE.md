---
kind: howto
watches: src/inside.rs#InsideArgs
checked: 2026-12-31
seal: 86adfaab2ebe
---

# Inside: a new mado in a pane of the window you keep open

```mermaid
flowchart LR
  subgraph W["the window that stays open (an older mado)"]
    P["one pane"]
  end
  subgraph N["mado inside (the new build)"]
    E["the whole mado:<br/>renderer, tear, vigy, panels, MCP"]
  end
  E -->|"frames, as images<br/>(Kitty graphics)"| P
  P -->|"keys, mouse, paste,<br/>focus, size"| E
  A["an agent<br/>MADO_WINDOW=mado-inside"] -->|MCP| E
```

A window that holds your sessions is never a good moment to restart. So a new mado
does not replace it. It runs in one of its panes, as a normal program, and draws the
real thing there: the same renderer, the same keys, the same panels.

**What is at stake:** the old window and its sessions. The new mado never touches them.

| | Before | With `mado inside` |
|---|---|---|
| See a new feature | quit the window, lose the layout | open a pane |
| A new build crashes | the window is gone | the pane shows a prompt again |
| An agent tests a build | needs a screen | `--still` writes a picture |

## Use it

```
mado inside                                          # in any pane
nix run ~/code/github/pleme-io/mado -- inside        # a build that is not installed
```

| Keys | Do |
|---|---|
| `Ctrl-]` then `q` | leave; the pane is as it was |
| `Ctrl-]` then `s` | Ctrl-S for the inner mado (the outer window keeps its own) |
| `Ctrl-]` then `T` | Cmd-T for the inner mado; any capital is Cmd with that key |
| `Ctrl-]` twice | the key itself |

Everything else goes straight in: typing, the mouse, the wheel, a paste.

## What it keeps apart

| Thing | Inside |
|---|---|
| Sessions | ✅ its own, in the process; they end with it (`--runtime embedded`) |
| Your config | ✅ read as it is, so you see your own setup |
| Notifications, janitors, quick terminal, window chrome | ➖ off, the outer window has them |
| MCP | ✅ its own name, `mado-inside` |
| `tear_*` MCP tools with `MADO_WINDOW=mado-inside` | ❌ refused: the daemon holds the outer window's sessions |
| The log | ✅ a file (`--log`), because the pane shows frames |

`--runtime resident` shows the same sessions as the outer window. The inner mado refuses
to switch to the pane it is drawn in.

## Settings

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--runtime` | `MADO_INSIDE_RUNTIME` | `embedded` | where the inner sessions live |
| `--density` | `MADO_INSIDE_DENSITY` | `2` | pixels for each logical pixel; `1` sends a quarter |
| `--fps` | `MADO_INSIDE_FPS` | `30` | most frames each second |
| `--band` | `MADO_INSIDE_BAND` | `8` | most rows in one image |
| `--patience-ms` | `MADO_INSIDE_PATIENCE_MS` | `400` | longest wait for the outer terminal's answer |
| `--escape-ms` | `MADO_INSIDE_ESCAPE_MS` | `25` | wait before a lone escape byte is the Esc key; an outer terminal with the Kitty keyboard protocol never needs it |
| `--leader` | `MADO_INSIDE_LEADER` | `]` | the key that starts a chord |
| `--log` | `MADO_INSIDE_LOG` | the state directory | the inner log |

## For an agent

A picture needs no terminal and no window:

```
mado inside --still /tmp/board.png --cols 120 --rows 32 --type "ls{enter}" --type "{ctrl+s}"
```

Each `--type` waits `--after-ms` first. To steer one that runs in a pane, start the MCP
server with its name. A call without the variable still reaches the outer window.

```
MADO_WINDOW=mado-inside mado mcp
```

## Cost

| State | Work |
|---|---|
| Nothing changes | None. The loop sleeps and no image is sent. |
| One row changes | One image, the band that holds the row. |
| The outer terminal is slow | One frame waits at a time; the frames between are never drawn. |

The outer terminal keeps each band under one image id, so its memory does not grow.
`src/inside.rs` holds a test that feeds these bytes to mado's own terminal and counts.

## Limits

- The outer terminal must know Kitty graphics. mado and ghostty do.
- Chords the outer window keeps for itself need the leader.
- The outer window's own zoom changes the pane's size in cells, not the inner font.

## Code

| Place | Holds |
|---|---|
| `src/inside.rs` | the command, the scoped config, the still picture |
| [madori `host`](https://github.com/pleme-io/madori/tree/main/src/host) | the seam: an app runs in a window or in any host that shows its frames |
| [madori `host/pane`](https://github.com/pleme-io/madori/tree/main/src/host/pane) | the terminal pane: images out, keys and mouse in |

Related: [`PANELS.md`](./PANELS.md) (the panels you will want to try in it) ·
[`INTEGRATION-TESTING.md`](./INTEGRATION-TESTING.md) (the test layers) ·
[`MADO-FOR-CLAUDE-CODE.md`](./MADO-FOR-CLAUDE-CODE.md) (mado as the agent's terminal) ·
[`BLUE-WORLD.md`](./BLUE-WORLD.md) (`mado.b` and vigies).
