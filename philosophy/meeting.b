@moduledoc """
meeting: what a person sees and touches, and how it behaves. Long form: [`docs/PANELS.md`](../docs/PANELS.md), [`docs/GLASS.md`](../docs/GLASS.md), [`docs/PICKER.md`](../docs/PICKER.md), [`docs/MOTION.md`](../docs/MOTION.md)
"""

@doc """
beliefs: What we hold to be true of how a person meets mado, with what would prove it wrong.
"""
def beliefs()
  [
    {
      id: "flat-and-calm",
      says: "mado is a terminal that you do not notice: flat, sharp, calm in its motion, and without a shadow",
      stands: "chosen",
      because: "the destination in docs/ROADMAP.md, 2026-10-24; the shadow of the cards is off by default since 2026-10-22 (commit 2efef0a)",
      falls: "the default look draws a shadow",
      probe: "test mado the_default_configuration_renders_no_shadow",
      since: "2026-10-24",
      seen: "2027-01-01"
    },
    {
      id: "glow-waits",
      says: "two of our pages part on the glow of the exit status, so the operator says whether it starts on",
      stands: "read",
      because: "docs/ROADMAP.md wants no glow, docs/NOTIFICATIONS.md says it is on by design, and the code has it on; all three read on 2027-01-01",
      falls: "one of the two pages changes its word, or the operator answers",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["flat-and-calm"]
    },
    {
      id: "a-dead-writer-never-looks-quiet",
      says: "a panel whose writer stopped keeps its last words, dims them, and says for how long",
      stands: "chosen",
      because: "a dead writer must never look like `all quiet` (docs/PANELS.md, 2026-12-31)",
      falls: "a panel whose promise ran out still looks fresh",
      probe: "test mado a_document_turns_stale_exactly_when_its_promise_runs_out",
      since: "2026-12-31",
      seen: "2027-01-01",
      rests: ["panel"]
    },
    {
      id: "room-is-a-band",
      says: "room for a panel is a band at the top or the bottom edge, and new words never change its size",
      stands: "chosen",
      because: "new words draw the panel again and leave the size of the shell alone (docs/PANELS.md, 2027-01-01)",
      falls: "new words in a panel resize the shell",
      probe: "test mado text_around_reserves_room_that_words_and_a_drag_in_hand_never_change",
      instead: [
        {
          what: "text that flows along the side of a panel",
          why: "a terminal is a grid of full rows"
        }
      ],
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: %w[panel place]
    },
    {
      id: "defaults-change-nothing",
      says: "a new look of the window is a setting, and its default gives the picture of before",
      stands: "chosen",
      because: "54 scenes of an opaque window were the same with and without the code of the glass (commit 7995ccc, 2026-11-03)",
      falls: "a new setting changes a window that does not name it",
      probe: "test mado every_new_window_default_changes_nothing",
      since: "2026-11-03",
      seen: "2027-01-01"
    },
    {
      id: "light-as-the-compositor-blends",
      says: "one last pass stores each translucent pixel in the values in which the compositor blends",
      stands: "measured",
      because: "stored in linear light, nord0 at 50% gives 31 where 23 is right, and the edge of a white glyph gives more light than it covers (docs/GLASS.md, 2026-11-03)",
      falls: "glass has another colour than its theme under a compositor that we support",
      probe: "test mado a_translucent_pixel_is_premultiplied_in_the_electrical_space_the_compositor_blends_in",
      instead: [
        {
          what: "premultiply in linear light and let the surface convert it",
          why: "it stores too much light"
        }
      ],
      since: "2026-11-03",
      seen: "2027-01-01",
      rests: ["glass"]
    },
    {
      id: "glass-is-sharp",
      says: "glass shows sharply what is behind it",
      stands: "chosen",
      because: "docs/GLASS.md, 2026-11-03; nothing reads `appearance.background_blur`",
      instead: [
        {
          what: "a blurred background",
          why: "mutter has no protocol by which a program can ask for it (commit 7995ccc)"
        }
      ],
      since: "2026-11-03",
      seen: "2027-01-01",
      rests: ["glass"]
    },
    {
      id: "the-name-is-the-line",
      says: "in the Ctrl-S picker, the vim keys edit the name of the chosen session",
      stands: "chosen",
      because: "the name is the text on the line under the cursor, so a vim key has one target (commit 8e94198, 2026-12-24; docs/PICKER.md)",
      falls: "an operator of vim in normal mode changes the filter and not the name",
      probe: "test mado vim_every_operator_works_on_the_name",
      instead: [
        {
          what: "keys that move over the sessions and edit the filter in one mode",
          why: "one mode had two targets, and the actions on a session sat on keys that vim does not have; the old keys stay as settings"
        }
      ],
      since: "2026-12-24",
      seen: "2027-01-01"
    },
    {
      id: "motion-is-time",
      says: "where a moving thing stands follows from the time that passed, never from the number of frames",
      stands: "chosen",
      because: "the flash of the bell counted frames, and at 120 Hz it was over in half the time (docs/MOTION.md, 2026-07-16)",
      instead: [
        {what: "a counter of frames", why: "a faster screen plays it faster"},
        {
          what: "the same form for the snow and the glide of a scroll",
          why: "they have no end and no length, so a form with both does not fit them (docs/MOTION.md)"
        }
      ],
      since: "2026-07-16",
      seen: "2027-01-01"
    },
    {
      id: "no-script-for-a-notice",
      says: "a notification goes through a script only when a person asks for that",
      stands: "chosen",
      because: "`osascript` sent it in the name of Script Editor, asked for a permission and lost the urgency (docs/NOTIFICATIONS.md, 2026-07-04)",
      instead: [
        {
          what: "`osascript` as the default",
          why: "the wrong sender, a question to the person, no urgency, and one process for each notice"
        }
      ],
      since: "2026-07-04",
      seen: "2027-01-01"
    },
    {
      id: "bold-is-bright",
      says: "bold text in one of the first eight colours is drawn in the bright form of that colour",
      stands: "chosen",
      because: "older terminals do so, and programs that send exact colours are not touched (CLAUDE.md, 2026-03-08)",
      falls: "bold text in a basic colour keeps the dark form",
      probe: "test mado bold_bright_substitution",
      since: "2026-03-08",
      seen: "2027-01-01"
    }
  ]
end

@doc """
words: The words of meeting, and what each one is not.
"""
def words()
  [
    {
      id: "window",
      says: "what the desktop shows of mado: one pane of tear, or one shell of its own",
      because: "mado (窓) means window",
      apart: "a window of tear or tmux, which is a set of panes in a session",
      held: "src/gui_tear_attach.rs, src/single_pane.rs",
      since: "2026-05-17",
      seen: "2027-01-01",
      rests: ["growing:pane"]
    },
    {
      id: "panel",
      says: "a few lines of text in the window that a person declares and a program writes",
      because: "the setting `panels.items`",
      apart: "a pane, which runs a shell; `FloatPanel` in the code, which is a page of the browser",
      held: "src/panels",
      since: "2026-12-31",
      seen: "2027-01-01",
      rests: ["window"]
    },
    {
      id: "place",
      says: "where a panel stands now: a corner, or a share of the free room",
      because: "kept in `panel-places.json`, so that a panel is where the person left it",
      apart: "the `corner` or `at` of the configuration, which is where it starts",
      held: "src/panels/place.rs Place",
      since: "2027-01-01",
      seen: "2027-01-01",
      rests: ["panel"]
    },
    {
      id: "glass",
      says: "a translucent window, with its rounded shape and its rim, where the compositor grants it",
      because: "docs/GLASS.md",
      apart: "frost, which is rime in the margin of the glass; the opacity of a panel",
      held: "src/glass.rs",
      since: "2026-11-03",
      seen: "2027-01-01",
      rests: ["window"]
    }
  ]
end
