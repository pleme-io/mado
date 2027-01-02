@moduledoc """
reach: What people expect of a terminal in 2026 and mado does not do yet. Why: docs/GAP-ANALYSIS.md and docs/COMPETITIVE.md, each row read again in the code on 2027-01-01
"""

@doc """
steps: The steps to what mado promises and does not do yet, each with its proof.
"""
def steps()
  [
    {
      id: "shader",
      says: "a shader of your own runs after the last pass, as README.md says",
      proof: "test mado a_user_shader_runs_after_the_last_pass",
      needs: [],
      where: "mado: src/render.rs",
      price: "M",
      by: ""
    },
    {
      id: "contrast",
      says: "text that is too close to its background is lifted to the declared contrast",
      proof: "test mado text_below_the_minimum_contrast_is_lifted",
      needs: [],
      where: "mado: src/render.rs, mado: src/config.rs",
      price: "S",
      by: ""
    },
    {
      id: "knobs",
      says: "no setting is parsed and then ignored: each is read, or is gone from the schema",
      proof: "test mado every_knob_is_read_by_something",
      needs: %w[shader contrast],
      where: "mado: src/config.rs",
      price: "M",
      by: ""
    },
    {
      id: "composing",
      says: "text in composition is drawn at the cursor and not sent",
      proof: "test mado text_being_composed_is_drawn_and_not_sent",
      needs: [],
      where: "mado: src/ux/engine.rs, mado: src/render.rs",
      price: "M",
      by: ""
    },
    {
      id: "xtgettcap",
      says: "XTGETTCAP is answered from the capabilities mado advertises",
      proof: "test mado xtgettcap_answers_from_the_advertised_capabilities",
      needs: [],
      where: "mado: src/caps.rs, mado: src/terminal.rs",
      price: "S",
      by: ""
    },
    {
      id: "modified-keys",
      says: "modifyOtherKeys gives a program every modifier",
      proof: "test mado modified_keys_reach_a_program_that_asks_for_them",
      needs: [],
      where: "mado: src/keybind.rs, mado: src/terminal.rs",
      price: "S",
      by: ""
    },
    {
      id: "pixel-mouse",
      says: "mouse mode 1016 reports pixels",
      proof: "test mado sgr_pixel_mouse_reports_pixels",
      needs: [],
      where: "mado: src/ux/mouse_report.rs, mado: src/terminal.rs",
      price: "S",
      by: ""
    },
    {
      id: "graphemes",
      says: "mode 2027 gives a whole grapheme one width",
      proof: "test mado mode_2027_measures_a_whole_grapheme",
      needs: [],
      where: "mado: src/terminal.rs",
      price: "M",
      by: ""
    },
    {
      id: "in-band",
      says: "mode 2048 tells a new size in the stream",
      proof: "test mado a_resize_is_reported_in_band",
      needs: [],
      where: "mado: src/terminal.rs",
      price: "S",
      by: ""
    },
    {
      id: "block",
      says: "a block selection copies a rectangle",
      proof: "test mado a_block_selection_copies_a_rectangle",
      needs: [],
      where: "mado: src/selection.rs, mado: src/ux/engine.rs",
      price: "M",
      by: ""
    },
    {
      id: "hints",
      says: "each link on the screen opens with two keys",
      proof: "test mado a_hint_opens_any_link_without_the_mouse",
      needs: [],
      where: "mado: src/links.rs, mado: src/ux/engine.rs",
      price: "M",
      by: ""
    }
  ]
end
