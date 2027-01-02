@moduledoc """
contained: Nothing a program prints can stop mado, and what could is in few, named places. Why: docs/ROADMAP.md, phase P5
"""

@doc """
steps: The steps that keep bad input from doing harm, each with its proof.
"""
def steps()
  [
    {
      id: "corpus",
      says: "the terminal replays a kept fuzz corpus without a panic, and a fuzzer can feed it",
      proof: "test mado the_fuzz_corpus_replays_without_a_panic",
      serves: ["knowing:fuzzer-needs-a-door"],
      needs: [],
      where: "mado: fuzz, mado: src/lib.rs, mado: src/terminal.rs",
      price: "M",
      by: ""
    },
    {
      id: "fuzz-day",
      says: "the fuzzer runs for 24 hours and finds no crash",
      proof: "look 24 hours of the fuzzer on a build machine, crashes found",
      serves: ["knowing:fuzzer-needs-a-door"],
      needs: ["corpus"],
      where: "mado: fuzz",
      price: "S",
      by: ""
    },
    {
      id: "seams",
      says: "unsafe code compiles only in the named seams",
      proof: "test mado unsafe_code_stands_only_in_the_named_seams",
      serves: %w[growing:system-through-objc2 knowing:unsafe-grows-unwatched],
      needs: [],
      where: "mado: src/main.rs, mado: src/pty.rs, mado: src/platform.rs",
      price: "M",
      by: ""
    },
    {
      id: "panics",
      says: "the count of unwrap, expect and panic outside tests only falls",
      proof: "test mado panic_sites_outside_tests_only_fall",
      needs: ["sensors:budget"],
      where: "mado: tests/budget.rs",
      price: "S",
      by: ""
    },
    {
      id: "crash",
      says: "status tells the uptime and the last crash",
      proof: "test mado status_tells_the_uptime_and_the_last_crash",
      needs: [],
      where: "mado: src/mcp.rs, mado: src/kanshou_state.rs",
      price: "S",
      by: ""
    }
  ]
end
