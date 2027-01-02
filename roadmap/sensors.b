@moduledoc """
sensors: Every speed, size and smoothness of mado is a number, and a check refuses a worse one. Why: docs/ROADMAP.md, phase P0
"""

@doc """
steps: The steps to measures that hold, each with its proof.
"""
def steps()
  [
    {
      id: "budget",
      says: "a number past its ceiling in the budget file is refused",
      proof: "test mado a_number_past_its_budget_is_refused",
      serves: %w[speed:sensors-first speed:one-budget-file],
      needs: [],
      where: "mado: perf-budget.toml, mado: tests/budget.rs",
      price: "S",
      by: ""
    },
    {
      id: "frame-time",
      says: "each painted frame adds one sample to a histogram of frame times",
      proof: "test mado every_painted_frame_adds_one_frame_time_sample",
      serves: ["speed:sensors-first"],
      needs: ["budget"],
      where: "mado: src/perf.rs",
      price: "S",
      by: ""
    },
    {
      id: "gpu-time",
      says: "the GPU time is told where the GPU can tell it, and is blind elsewhere",
      proof: "test mado a_gpu_that_cannot_tell_time_is_blind_never_zero",
      serves: %w[speed:sensors-first knowing:blind-is-not-zero],
      needs: ["frame-time"],
      where: "mado: src/perf.rs, mado: src/render.rs",
      price: "M",
      by: ""
    },
    {
      id: "dropped",
      says: "a present later than one refresh after its demand is counted",
      proof: "test mado a_late_present_counts_as_one_dropped_frame",
      serves: ["speed:sensors-first"],
      needs: ["frame-time"],
      where: "mado: src/perf.rs, mado: src/render.rs",
      price: "S",
      by: ""
    },
    {
      id: "launch",
      says: "the phases of the start are on frame_perf, in order",
      proof: "test mado the_launch_phases_are_told_in_order",
      serves: ["speed:sensors-first"],
      needs: ["budget"],
      where: "mado: src/perf.rs",
      price: "S",
      by: ""
    },
    {
      id: "footprint",
      says: "status tells the memory the system charges mado for",
      proof: "test mado status_tells_the_footprint_the_system_charges",
      serves: ["speed:sensors-first"],
      needs: ["budget"],
      where: "mado: src/platform.rs, mado: src/mcp.rs",
      price: "S",
      by: ""
    },
    {
      id: "flood",
      says: "mado bench sends 100 MB of output through the parser and tells a rate",
      proof: "test mado a_flood_of_output_leaves_a_rate",
      serves: ["speed:sensors-first"],
      needs: ["budget"],
      where: "mado: src/bench.rs",
      price: "M",
      by: ""
    },
    {
      id: "ceilings",
      says: "every row of the budget file has a ceiling",
      proof: "test mado no_row_of_the_budget_is_unmeasured",
      serves: %w[speed:sensors-first speed:one-budget-file],
      needs: %w[gpu-time dropped launch footprint flood],
      where: "mado: perf-budget.toml, mado: tests/budget.rs",
      price: "S",
      by: ""
    }
  ]
end
