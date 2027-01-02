@moduledoc """
knowing: how we find out whether mado does what we say, and where we were wrong. Long form: [`docs/INTEGRATION-TESTING.md`](../docs/INTEGRATION-TESTING.md), [`spec/EVIDENCE.md`](../spec/EVIDENCE.md)
"""

@doc """
beliefs: What we hold to be true of how mado knows its state, with what would prove it wrong.
"""
def beliefs()
  [
    {
      id: "layers-in-one-order",
      says: "mado is sixteen layers in one order, with the screen below the settings and the input above the paint",
      stands: "assumed",
      because: "mado is one crate, so only the spec holds an order; CLAUDE.md gives the terminal to tear and the input to one engine, and nobody wrote down the other layers before 2027-01-01",
      falls: "a change that helps a person cannot be made without a use against the order",
      since: "2027-01-01",
      seen: "2027-01-01"
    },
    {
      id: "layers-have-a-circle",
      says: "the terminal cannot leave for tear while `terminal`, `ux` and `render` use each other in a circle",
      stands: "measured",
      because: "35 uses go against the order; `terminal` uses `ux`, `ux` uses `render`, `render` uses `terminal` (the modules of `src` without tests and comments, 2027-01-01)",
      falls: "the terminal moves to tear and the circle is still there",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["layers-in-one-order"]
    },
    {
      id: "four-free-modules",
      says: "`float`, `hanko`, `ibuki` and `motion` use no other module, so they are the library part of the crate",
      stands: "measured",
      because: "read from the uses between the modules of `src`, without tests and comments, 2027-01-01",
      falls: "one of the four uses another module",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["layers-in-one-order"]
    },
    {
      id: "promises-a-person-would-miss",
      says: "the promises of the spec are what a person, an agent or an operator would miss first",
      stands: "assumed",
      because: "88 of 2,390 tests were picked by their names on 2027-01-01, and the unclear ones were read; 92 later that day",
      falls: "somebody misses a behaviour that no promise names",
      since: "2027-01-01",
      seen: "2027-01-01"
    },
    {
      id: "promises-held-by-less",
      says: "seven promises are held by less than a run on every machine",
      stands: "measured",
      because: "five need a GPU, and no CI job turns `gpu_tests` on; the seam matrix skips a shell that is not installed; the one on resident sessions reads a declared answer (2027-01-01)",
      falls: "a CI job runs the GPU tests, or one of the other two runs everywhere",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["promises-a-person-would-miss"]
    },
    {
      id: "debts-are-absent",
      says: "nothing that the spec owes is in the code",
      stands: "measured",
      because: "each of the 38 debts was searched in `src` and in the names of the tests, 2027-01-01",
      falls: "the code does already what a debt asks for",
      since: "2027-01-01",
      seen: "2027-01-01"
    },
    {
      id: "fuzzer-needs-a-door",
      says: "no fuzzer can feed the terminal until the library shows it",
      stands: "measured",
      because: "`src/lib.rs` shows four modules, and `terminal` is none of them (2027-01-01)",
      falls: "a fuzzer outside the program feeds the terminal, and the library still hides it",
      since: "2027-01-01",
      seen: "2027-01-01"
    },
    {
      id: "unsafe-grows-unwatched",
      says: "the count of unsafe places grows while nothing refuses a new one",
      stands: "measured",
      because: "43 places in 10 files on 2026-10-24 and on 2026-11-04, 46 in 11 on 2027-01-01, with the search of docs/ROADMAP.md each time",
      falls: "a later count is lower, and no check was added",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["growing:system-through-objc2"]
    },
    {
      id: "a-prompt-is-agreed",
      says: "where a prompt lands is agreed between the shell, tear and mado, so a test of one part cannot prove it",
      stands: "measured",
      because: "seven checks of single parts were green while the prompt stood in the wrong row (docs/INTEGRATION-TESTING.md, 2026-08-02)",
      falls: "the test of one part finds a wrong prompt that the seam matrix passes",
      probe: "test mado shell_seam_matrix",
      since: "2026-08-02",
      seen: "2027-01-01",
      rests: ["mirror"]
    },
    {
      id: "a-list-of-gaps-grows-old",
      says: "a page that lists what is missing is soon wrong, so look in `src` before you call a thing missing",
      stands: "measured",
      because: "49 of 134 open items had shipped (commit db3eaae, 2026-08-06), and 12 more rows were closed on 2026-11-07 (commit f7879c5)",
      falls: "the next such list is read again, and nothing on it has shipped",
      since: "2026-08-06",
      seen: "2027-01-01"
    },
    {
      id: "source-uses-lockfile-builds",
      says: "`src` says what mado uses, and `Cargo.lock` says what it builds",
      stands: "measured",
      because: "`todoku` was noted as `not a dependency`, and its TLS setting broke our build through another crate (commit af8783d, 2026-08-01)",
      falls: "a crate that is not in `Cargo.lock` breaks the build",
      since: "2026-08-01",
      seen: "2027-01-01"
    },
    {
      id: "blind-is-not-zero",
      says: "a number that could not be read is told as blind, never as zero",
      stands: "chosen",
      because: "`frame_perf` answers blind when there is no window to ask (commit 9561b3e, 2026-10-07)",
      falls: "`frame_perf` gives zeros without a window",
      probe: "test mado frame_perf_with_no_gui_is_blind_never_zeros",
      since: "2026-10-07",
      seen: "2027-01-01",
      rests: ["speed:sensors-first"]
    },
    {
      id: "tried-inside-first",
      says: "a new build is tried in a pane of the window that stays open",
      stands: "chosen",
      because: "the open window holds the sessions, so no moment is good to restart it (docs/INSIDE.md, 2026-12-31)",
      falls: "a build that is tried inside changes something of the outer window",
      probe: "test mado the_inner_mado_leaves_the_machine_to_the_outer_window",
      instead: [
        {
          what: "quit the window and start the new build",
          why: "the layout is lost, and when the new build crashes the window is gone"
        }
      ],
      since: "2026-12-31",
      seen: "2027-01-01",
      rests: ["growing:pane"]
    },
    {
      id: "a-wish-makes-a-road",
      says: "a road begins with the wish of somebody, not with an old list",
      stands: "chosen",
      because: "roadmap/README.md, 2027-01-01: one road for each wish; six were written that day",
      instead: [
        {
          what: "roads for a screen reader, text from right to left and a command palette",
          why: "open in the audit of May 2026, and nobody asked since"
        },
        {
          what: "roads for the widget library, the agent in the terminal and the other tracked signals",
          why: "designs in `docs/`, with no step that somebody waits for"
        }
      ],
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["a-list-of-gaps-grows-old"]
    }
  ]
end

@doc """
words: The words of knowing, and what each one is not.
"""
def words()
  [
    {
      id: "mirror",
      says: "the terminal that mado keeps of a pane: it parses the same bytes as tear, draws the screen and answers the questions of the program",
      because: "two parsers read one stream, and nothing in the types makes them agree (docs/INTEGRATION-TESTING.md, 2026-08-02)",
      apart: "the grid of tear, which tear parses by itself",
      held: "src/terminal.rs Terminal, src/gui_tear_attach.rs",
      since: "2026-08-02",
      seen: "2027-01-01",
      rests: ["growing:pane"]
    }
  ]
end
