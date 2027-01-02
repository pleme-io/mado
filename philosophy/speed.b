@moduledoc """
speed: when mado works, when it rests, and which numbers say so. Long form: [`docs/ROADMAP.md`](../docs/ROADMAP.md), [tear's `PERFORMANCE.md`](https://github.com/pleme-io/tear/blob/main/docs/PERFORMANCE.md)
"""

@doc """
beliefs: What we hold to be true of speed, with what would prove it wrong.
"""
def beliefs()
  [
    {
      id: "draw-on-demand",
      says: "a frame is drawn because something changed or a deadline came, never because a clock ticked",
      stands: "chosen",
      because: "a window that nobody touched turned its loop 3,613 times in 60 seconds and used 764 ms of CPU (commit 856e0cb, 2026-10-08)",
      falls: "the renderer asks for a frame while nothing changed",
      probe: "test mado a_settled_quiet_renderer_needs_no_frame",
      instead: [
        {
          what: "a loop that ticks 60 times a second",
          why: "it works while nothing happens; `performance.pacing: capped` still gives it"
        }
      ],
      since: "2026-10-08",
      seen: "2027-01-01",
      rests: %w[pacing ring]
    },
    {
      id: "idle-costs-nothing",
      says: "an idle window costs what a parked window costs, apart from the watchers of the board",
      stands: "measured",
      because: "60 quiet seconds: 0 turns, 0 frames, 0.93 ms of CPU; 0.67 wakeups a second, as a parked window; with the watchers 3.0 against 1.0 (commit 856e0cb, 2026-10-08)",
      falls: "a quiet minute without the watchers turns the loop or paints a frame",
      since: "2026-10-08",
      seen: "2026-10-08",
      rests: ["draw-on-demand"]
    },
    {
      id: "not-painting-is-the-gain",
      says: "one changed row costs nearly as much as all rows, so the gain is in frames that are not painted",
      stands: "measured",
      because: "`mado bench present`, 163 by 48 cells: 595 µs of CPU for a full rebuild, 505 µs for one row, 498 µs for a repeat (commit 856e0cb, 2026-10-08)",
      falls: "`mado bench present` shows one changed row under half the price of a full rebuild",
      since: "2026-10-08",
      seen: "2026-10-08",
      rests: ["draw-on-demand"]
    },
    {
      id: "no-repaint-for-safety",
      says: "a repaint made only to be safe is waste, since every painted frame draws its whole slot",
      stands: "measured",
      because: "three of them after each change were 66% of 349,777 frames (2026-10-22); off by default, they were 0 of 80,818 two days later (docs/ROADMAP.md)",
      falls: "an old picture is seen with `effects.forced_scrub` off",
      probe: "test mado incremental_frames_match_a_full_repaint_oracle_across_a_rotating_swapchain",
      instead: [
        {
          what: "three forced repaints after each change and each new grid",
          why: "the one path that left an old picture is gone (commit 2efef0a); one setting brings them back"
        }
      ],
      since: "2026-10-22",
      seen: "2026-10-24"
    },
    {
      id: "one-law-for-a-deadline",
      says: "what an animation shows, and when it changes next, come from one law of the clock",
      stands: "measured",
      because: "with two laws a cursor drew 87 of 113 flips after 8 hours and 6 of 113 after 7 days, in a simulation at 120 Hz (commit 856e0cb, 2026-10-08)",
      falls: "a cursor loses flips in a window that was open for weeks",
      probe: "test mado the_cursor_blinks_in_even_halves_after_two_weeks_of_uptime",
      since: "2026-10-08",
      seen: "2027-01-01",
      rests: ["draw-on-demand"]
    },
    {
      id: "embedded-first",
      says: "a window keeps its sessions in its own process until a person chooses another runtime",
      stands: "chosen",
      because: "one window is the common case, and it saves the hop between processes: about 16 ms against 25 to 45, worked out and not measured (commit bc47541, 2026-05-20)",
      falls: "a window without settings starts with another runtime",
      probe: "test mado tear_runtime_default_is_embedded_for_zero_config_speed",
      instead: [
        {
          what: "the tear daemon as the default",
          why: "it serves several windows, and one window alone would pay for the socket"
        }
      ],
      since: "2026-05-20",
      seen: "2027-01-01",
      rests: ["runtime"]
    },
    {
      id: "rows-not-pages",
      says: "the grid is a queue of rows, not a paged memory",
      stands: "chosen",
      because: "a scroll costs the same at any length, and a queue is simple to get right (CLAUDE.md, 2026-03-08)",
      instead: [
        {
          what: "paged memory with shared pages, as in ghostty",
          why: "it saves memory with millions of lines and is much more complex; it was to wait until the emulation is proved"
        }
      ],
      since: "2026-03-08",
      seen: "2027-01-01"
    },
    {
      id: "sensors-first",
      says: "a speed, a size or a smoothness is a number before anybody improves it",
      stands: "chosen",
      because: "docs/ROADMAP.md ranks the sensors first: what has no number has no ceiling, and five of its rows had none (2026-10-24)",
      since: "2026-10-24",
      seen: "2027-01-01"
    },
    {
      id: "targets-of-october",
      says: "a key within 16.7 ms, a session under 150 MB and one empty paint in a hundred are the right targets",
      stands: "assumed",
      because: "set on 2026-10-24 against 66 to 70 ms at p99, 385 MB and 8.4%; nobody measured since (docs/ROADMAP.md)",
      falls: "a new reading shows that one is met already, or that mado alone cannot meet it",
      since: "2026-10-24",
      seen: "2027-01-01",
      rests: ["sensors-first"]
    },
    {
      id: "one-budget-file",
      says: "one file, `perf-budget.toml`, can hold a ceiling for each number, and the ratchet of the house can read it",
      stands: "assumed",
      because: "docs/ROADMAP.md names both (2026-10-24); nobody tried the two together",
      falls: "the first step of the road `sensors` shows that the ratchet cannot read the file",
      since: "2026-10-24",
      seen: "2027-01-01",
      rests: ["sensors-first"]
    },
    {
      id: "key-waits-for-a-queue",
      says: "a key can leave the UI thread only when tear gives a handle that queues and never waits",
      stands: "read",
      because: "tear's PERFORMANCE.md, R13 (2026-10-07); 6,751 of 7,574 calls to tear on the UI thread were keys (docs/ROADMAP.md, 2026-10-24)",
      falls: "keys reach tear in order from another thread without that handle",
      since: "2026-10-07",
      seen: "2027-01-01",
      rests: ["growing:tear-owns-panes"]
    },
    {
      id: "tear-decides-the-order",
      says: "a render thread, one parser for each byte and several panes in one window wait for the plan of tear",
      stands: "read",
      because: "they change both programs, and tear's PERFORMANCE.md orders them: R13, R30, R31, R38 (docs/GRID-THREADING-CONTRACT.md); so no road of mado names them",
      falls: "mado ships one of them alone, or the plan of tear drops it",
      since: "2026-10-07",
      seen: "2027-01-01",
      rests: %w[growing:tear-owns-panes knowing:mirror]
    }
  ]
end

@doc """
words: The words of speed, and what each one is not.
"""
def words()
  [
    {
      id: "pacing",
      says: "how a window decides when to draw: `demand`, `capped` or `continuous`",
      because: "the setting `performance.pacing`",
      apart: "the refresh rate of the screen, which is only the upper limit",
      held: "src/config.rs PacingMode",
      since: "2026-10-08",
      seen: "2027-01-01"
    },
    {
      id: "ring",
      says: "to wake the window after a change that it has to show",
      because: "a sleeping loop sees nothing by itself, so each part that changes the picture rings; no type forces it",
      apart: "the bell, which a program sounds for a person",
      held: "src/ring.rs WINDOW",
      since: "2026-10-08",
      seen: "2027-01-01"
    },
    {
      id: "runtime",
      says: "where the sessions of a window live: `embedded` in its process, `daemon` in tear until the window closes, `resident` in tear for as long as they run",
      because: "the setting `tear.runtime`",
      apart: "`tear.mode`, which says whether tear is used at all",
      held: "src/config.rs TearRuntime",
      since: "2026-05-20",
      seen: "2027-01-01",
      rests: ["growing:session"],
      was: [
        {
          says: "where the sessions of a window live: `embedded` in its process or `daemon` in tear",
          until: "2026-09-22",
          why: "`resident` came, for sessions that outlive every window (commit 5a7fd4f)"
        }
      ]
    }
  ]
end
