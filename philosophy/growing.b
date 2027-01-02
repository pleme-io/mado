@moduledoc """
growing: what mado is made of, what it leaves to others, and how something new comes in. Long form: [`CLAUDE.md`](../CLAUDE.md), [`docs/BLUE-WORLD.md`](../docs/BLUE-WORLD.md), [`docs/MACRO-VOCABULARY.md`](../docs/MACRO-VOCABULARY.md)
"""

@doc """
beliefs: What we hold to be true of how mado grows, with what would prove it wrong.
"""
def beliefs()
  [
    {
      id: "tear-owns-panes",
      says: "mado shows one pane; tear owns the panes, the tabs and the sessions",
      stands: "chosen",
      because: "tear held them correctly already; about 1,621 lines left mado (commits bdb8721 and f26bb00, 2026-05-17)",
      instead: [
        {
          what: "panes, tabs and windows kept in mado",
          why: "it was a second copy of what tear does, and it drifted (docs/ROADMAP.md)"
        }
      ],
      since: "2026-05-17",
      seen: "2027-01-01",
      rests: %w[pane session]
    },
    {
      id: "shared-window-loop",
      says: "madori owns the window and its loop, and mado answers its events",
      stands: "chosen",
      because: "every GPU program of the house needs the same 200 lines or so: event loop, GPU start, render loop, input (CLAUDE.md, 2026-03-08)",
      instead: [
        {what: "winit alone", why: "each program would hold those lines again"}
      ],
      since: "2026-03-08",
      seen: "2027-01-01"
    },
    {
      id: "known-parser",
      says: "the crate `vte` reads the escapes",
      stands: "chosen",
      because: "Alacritty uses it, it reads DCS, OSC and APC correctly, and it is easy to extend (CLAUDE.md, 2026-03-08)",
      instead: [
        {
          what: "a parser of our own",
          why: "many months of work, and little gain at the end"
        }
      ],
      since: "2026-03-08",
      seen: "2027-01-01"
    },
    {
      id: "shared-gpu-parts",
      says: "the device, the text and the shader set-up come from garasu",
      stands: "chosen",
      because: "all GPU programs of the house share these parts (CLAUDE.md, 2026-03-08)",
      instead: [
        {
          what: "wgpu alone",
          why: "the same parts would be built again in each program"
        }
      ],
      since: "2026-03-08",
      seen: "2027-01-01"
    },
    {
      id: "tables-not-derives",
      says: "a table of cases is written once and makes the code that reads and reports them; other methods stay hand-written",
      stands: "chosen",
      because: "the table of DEC modes stood in three copies, and mode 12 was in one of them alone, so a report was wrong (commit 901dc17, 2026-07-09)",
      falls: "a mode is set in one place and reported in another way",
      probe: "test mado dec_mode_12_no_longer_drifts_and_is_caps_honest",
      instead: [
        {
          what: "a derive for every getter, setter, builder and predicate",
          why: "four were weighed and none fits: they change signatures and add methods that nobody uses (docs/MACRO-VOCABULARY.md)"
        }
      ],
      since: "2026-07-09",
      seen: "2027-01-01"
    },
    {
      id: "system-through-objc2",
      says: "mado calls macOS through objc2, and unsafe code belongs in a few named places",
      stands: "chosen",
      because: "CLAUDE.md, 2026-03-09; docs/ROADMAP.md wants one permission for each such place, and a compiler that refuses the rest (2026-10-24)",
      since: "2026-03-09",
      seen: "2027-01-01"
    },
    {
      id: "blue-for-what-is-new",
      says: "a new setting or script of a person is written in blue, and YAML keeps working",
      stands: "chosen",
      because: "commit 0cead22 and docs/BLUE-WORLD.md, 2026-11-03",
      instead: [
        {
          what: "Rhai as the script language",
          why: "its functions had no hold on the real terminal, and one engine for scripts is enough (removed on 2026-05-31, commit 25fa7d4)"
        }
      ],
      since: "2026-11-03",
      seen: "2027-01-01",
      rests: ["world"]
    },
    {
      id: "only-live-state",
      says: "a script inside mado does only what needs the live state of mado",
      stands: "chosen",
      because: "the grid, the selection, the blocks and the input of a pane are out of reach for a shell (CLAUDE.md, 2026-05-31)",
      instead: [
        {
          what: "a general language for automation in the terminal",
          why: "files, git and processes are the work of a shell, and mado must not do them a second time"
        }
      ],
      since: "2026-05-31",
      seen: "2027-01-01"
    },
    {
      id: "blue-away-from-the-window",
      says: "blue never runs on the render loop, and `mado.b` runs in a child that can be killed",
      stands: "chosen",
      because: "a budget of steps stops a loop, and does not stop one long native call (docs/BLUE-WORLD.md, 2026-11-03)",
      falls: "code in `mado.b` holds the window",
      probe: "test mado a_loop_and_a_native_runaway_cannot_hold_the_window",
      instead: [
        {
          what: "a budget of steps and nothing more",
          why: "one native call, such as a huge `range`, is not stopped by it"
        }
      ],
      since: "2026-11-03",
      seen: "2027-01-01",
      rests: ["world"]
    },
    {
      id: "refused-alone",
      says: "a bad entry is refused alone and by name, and the entries beside it stand",
      stands: "chosen",
      because: "`mado.b` (2026-11-03), the keys of the picker (2026-12-24) and the panels (2026-12-31) all do so (docs/BLUE-WORLD.md, docs/PICKER.md, docs/PANELS.md)",
      falls: "one bad field in `mado.b` costs the fields beside it",
      probe: "test mado a_bad_field_is_refused_alone_and_its_siblings_apply",
      since: "2026-11-03",
      seen: "2027-01-01"
    }
  ]
end

@doc """
words: The words of growing, and what each one is not.
"""
def words()
  [
    {
      id: "session",
      says: "the panes that tear keeps together under one name",
      because: "the word of tear; mado has none of its own",
      apart: "a window of mado, which shows one pane of it and may close before it",
      held: "tear: tear-types, praca",
      since: "2026-05-17",
      seen: "2027-01-01",
      rests: ["pane"]
    },
    {
      id: "pane",
      says: "one shell with its screen; tear owns it, and a window of mado shows one",
      because: "the word of tear and tmux",
      apart: "a panel, which is text in a corner and runs nothing",
      held: "tear: tear-core",
      since: "2026-05-17",
      seen: "2027-01-01"
    },
    {
      id: "attach",
      says: "to show a pane of tear in this window and to send it the keys",
      because: "the word of tear and tmux",
      apart: "to start a session; attach starts nothing",
      held: "src/gui_tear_attach.rs",
      since: "2026-05-17",
      seen: "2027-01-01",
      rests: %w[pane session]
    },
    {
      id: "world",
      says: "what `mado.b` declares: values, keys and commands, laid over the YAML",
      because: "the variable `MADO_WORLD` and the command `mado blue-world`",
      apart: "the configuration, which is what is in force after all layers",
      held: "src/world.rs",
      since: "2026-11-03",
      seen: "2027-01-01"
    }
  ]
end
