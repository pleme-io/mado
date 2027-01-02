@moduledoc """
blue: A person who writes blue needs no YAML, and sees in blue how each surface moves. Why: docs/BLUE-WORLD.md and docs/ROADMAP.md, phase P6
"""

@doc """
steps: The steps that bring blue into mado, each with its proof.
"""
def steps()
  [
    {
      id: "round-trip",
      says: "a configuration goes from blue to YAML and back and is the same",
      proof: "test mado blue_to_yaml_to_blue_is_the_same_configuration",
      serves: ["growing:blue-for-what-is-new"],
      needs: [],
      where: "mado: src/world.rs, mado: tests/blue_world.rs",
      price: "M",
      by: ""
    },
    {
      id: "alone",
      says: "a window starts from mado.b alone, and the YAML is written from it",
      proof: "test mado a_window_starts_from_blue_alone",
      serves: ["growing:blue-for-what-is-new"],
      needs: ["round-trip"],
      where: "mado: src/world.rs, mado: src/config.rs",
      price: "M",
      by: ""
    },
    {
      id: "recipes",
      says: "every surface that moves names its recipe: a spring or a fade, from the tokens",
      proof: "test mado every_moving_surface_names_its_recipe",
      serves: ["growing:blue-for-what-is-new"],
      needs: %w[motion:picker motion:still],
      where: "mado: src/motion, mado: src/world.rs",
      price: "M",
      by: ""
    },
    {
      id: "live",
      says: "an edited recipe moves the open window",
      proof: "test mado an_edited_recipe_moves_the_open_window",
      serves: ["growing:blue-for-what-is-new"],
      needs: ["recipes"],
      where: "mado: src/world.rs",
      price: "S",
      by: ""
    }
  ]
end
