@moduledoc """
quiet: Nobody waits for mado and nobody pays for it: no work at idle, a key within one refresh, memory inside a budget. Why: docs/ROADMAP.md, phases P1 to P3
"""

@doc """
steps: The steps to a window that rests when nothing happens, each with its proof.
"""
def steps()
  [
    {
      id: "idle",
      says: "sixty idle seconds on a false clock paint nothing",
      proof: "test mado sixty_idle_seconds_paint_nothing",
      serves: ["speed:draw-on-demand"],
      needs: [],
      where: "mado: src/render.rs",
      price: "S",
      by: ""
    },
    {
      id: "late-paints",
      says: "at most one paint in a hundred changes no pixel",
      proof: "test mado at_most_one_paint_in_a_hundred_changes_nothing",
      serves: %w[speed:targets-of-october speed:not-painting-is-the-gain],
      needs: ["idle"],
      where: "mado: src/render.rs, mado: src/perf.rs",
      price: "M",
      by: ""
    },
    {
      id: "glow",
      says: "the operator says whether the exit-code glow starts off",
      proof: "yes may the exit-code glow start off: the goal says no glow, NOTIFICATIONS.md says it is on",
      serves: ["meeting:glow-waits"],
      needs: [],
      where: "mado",
      price: "S",
      by: ""
    },
    {
      id: "glow-off",
      says: "the exit-code glow starts off, and one setting brings it back",
      proof: "test mado the_exit_code_glow_starts_off",
      serves: ["meeting:glow-waits"],
      needs: ["glow"],
      where: "mado: src/config.rs",
      price: "S",
      by: ""
    },
    {
      id: "link",
      says: "a handle on a tear session only queues, and never waits for an answer",
      proof: "test tear a_link_handle_only_queues",
      serves: ["speed:key-waits-for-a-queue"],
      needs: [],
      where: "tear: tear-client/src",
      price: "M",
      by: ""
    },
    {
      id: "keys",
      says: "a key makes no tear call on the UI thread",
      proof: "test mado a_key_makes_no_tear_call_on_the_ui_thread",
      serves: ["speed:key-waits-for-a-queue"],
      needs: ["link"],
      where: "mado: src/ux, mado: src/gui_tear_attach.rs",
      price: "M",
      by: ""
    },
    {
      id: "history",
      says: "one byte budget holds the history of a session in both parsers",
      proof: "test mado a_session_past_its_byte_budget_evicts_and_does_not_grow",
      serves: ["speed:targets-of-october"],
      needs: [],
      where: "mado: src/terminal.rs",
      price: "M",
      by: ""
    },
    {
      id: "images",
      says: "one byte budget holds the images of all terminals",
      proof: "test mado all_terminals_together_stay_under_one_image_cap",
      serves: ["speed:targets-of-october"],
      needs: [],
      where: "mado: src/terminal.rs",
      price: "S",
      by: ""
    },
    {
      id: "key-seen",
      says: "a key is on the glass within 16.7 ms at p99, in an hour of real work",
      proof: "look frame_perf after an hour of real work, input_to_present p99",
      serves: ["speed:targets-of-october"],
      needs: %w[keys late-paints],
      where: "mado",
      price: "S",
      by: ""
    },
    {
      id: "size-seen",
      says: "one session stays under 150 MB in an hour of real work",
      proof: "look status after an hour of real work, footprint",
      serves: ["speed:targets-of-october"],
      needs: %w[history images sensors:footprint],
      where: "mado",
      price: "S",
      by: ""
    }
  ]
end
