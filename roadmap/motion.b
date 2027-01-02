@moduledoc """
motion: What moves is calm, can be turned round, and drops no frame. Why: docs/MOTION.md and docs/ROADMAP.md, phase P4
"""

@doc """
steps: The steps to calm motion, each with its proof.
"""
def steps()
  [
    {
      id: "spring",
      says: "the house has one spring: it settles, and passes its target only as far as its damping lets it",
      proof: "test ishou a_spring_settles_within_its_declared_damping",
      needs: [],
      where: "ishou: crates/ishou-tokens/src/motion",
      price: "M",
      by: ""
    },
    {
      id: "picker",
      says: "the picker moves on the spring of ishou as it moved on its own",
      proof: "test mado the_picker_moves_on_the_shared_spring",
      needs: ["spring"],
      where: "mado: src/picker/spring.rs, mado: src/picker/motion.rs",
      price: "S",
      by: ""
    },
    {
      id: "quick-terminal",
      says: "the quick terminal slides on the spring and can be turned round",
      proof: "test mado the_quick_terminal_slides_on_the_shared_spring",
      needs: ["picker"],
      where: "mado: src/platform.rs",
      price: "M",
      by: ""
    },
    {
      id: "still",
      says: "every surface that moves has a still form for less motion",
      proof: "test mado every_moving_surface_has_a_still_form",
      needs: [],
      where: "mado: src/motion, mado: src/render.rs",
      price: "S",
      by: ""
    },
    {
      id: "crisp",
      says: "a surface at rest stands on whole device pixels",
      proof: "test mado a_settled_surface_stands_on_whole_pixels",
      serves: ["meeting:flat-and-calm"],
      needs: [],
      where: "mado: src/render.rs",
      price: "S",
      by: ""
    },
    {
      id: "fixtures",
      says: "a scroll, a resize and the picker drop no frame on a false clock",
      proof: "test mado the_motion_fixtures_drop_no_frame",
      serves: ["meeting:flat-and-calm"],
      needs: ["sensors:dropped"],
      where: "mado: src/render.rs, mado: tests",
      price: "M",
      by: ""
    },
    {
      id: "seen",
      says: "ten minutes of scroll, resize and picker on a real panel drop no frame",
      proof: "look frame_perf after ten minutes of scroll, resize and picker, dropped frames",
      serves: ["meeting:flat-and-calm"],
      needs: %w[fixtures quick-terminal crisp],
      where: "mado",
      price: "S",
      by: ""
    }
  ]
end
