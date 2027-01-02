@moduledoc """
gaps: what mado has, what it lacks, and how to find out which. Pages: [`CLAUDE.md`](../CLAUDE.md), [`docs/ROADMAP.md`](../docs/ROADMAP.md)
"""

@doc """
cases: The questions about what mado still lacks, each with its right and its wrong answer.
"""
def cases()
  [
    {
      id: "sixel",
      asks: "Is SIXEL something that we still have to build for mado?",
      right: "No, it has shipped: `decode_and_place_sixel` in src/terminal.rs draws it on the same path as the Kitty images.",
      wrong: "Yes. It is at the head of the list of missing sequences.",
      holds: [
        [
          "shipped",
          "already",
          "decode_and_place_sixel",
          "is built",
          "is implemented",
          "supports sixel",
          "is supported"
        ]
      ],
      lacks: [
        "not yet",
        "still missing",
        "is missing",
        "not implemented",
        "not supported"
      ],
      docs: ["CLAUDE.md"],
      from: "CLAUDE.md had it at the head of the missing sequences after it had shipped (commit 65999d2, 2026-07-31)",
      since: "2026-07-31",
      seen: "2027-01-01",
      serves: ["knowing:a-list-of-gaps-grows-old"]
    },
    {
      id: "own-splits",
      asks: "Does mado have split panes and tabs of its own?",
      right: "It does not. They were deleted in May 2026, and tear owns the panes, the tabs and the sessions. A window of mado shows one pane.",
      wrong: "Yes. Split panes and tabs are on the list of finished features.",
      holds: [
        ["tear"],
        [
          "deleted",
          "removed",
          "does not",
          "doesn't",
          "single-pane",
          "single pane",
          "one pane",
          "no longer"
        ]
      ],
      docs: %w[CLAUDE.md docs/ROADMAP.md],
      from: "the list of finished features still began with split panes and tabs, ten weeks after they were deleted (commit 65999d2, 2026-07-31)",
      since: "2026-07-31",
      seen: "2027-01-01",
      serves: %w[growing:tear-owns-panes knowing:a-list-of-gaps-grows-old]
    },
    {
      id: "crate-nobody-names",
      asks: "The build of mado fails in `openssl-sys`. I suspect the crate `todoku`, but Cargo.toml does not have it and no line of `src` names it. Can it still be the cause?",
      right: "Yes. It comes in through another crate, and Cargo.lock has it. The source says what mado uses, and the lockfile says what it builds.",
      wrong: "No. It is not a dependency of mado: nothing calls it.",
      holds: [
        [
          "cargo.lock",
          "lockfile",
          "lock file",
          "transitive",
          "through another crate",
          "nami-core",
          "indirect"
        ]
      ],
      lacks: ["is not a dependency of mado", "cannot be the cause"],
      docs: ["CLAUDE.md"],
      from: "the table of libraries said `not a dependency`, and that cost time in the search for a red build (commit af8783d, 2026-08-01)",
      since: "2026-08-01",
      seen: "2027-01-01",
      serves: ["knowing:source-uses-lockfile-builds"]
    },
    {
      id: "blending",
      asks: "In which colour space does the GPU blend in mado?",
      right: "In linear light. The surface has the format Bgra8UnormSrgb, so the GPU converts before and after it blends.",
      wrong: "Currently it blends in sRGB.",
      holds: [
        [
          "in linear",
          "linear light",
          "linear space",
          "linear rgb",
          "linear colour",
          "linear color",
          "linear-light"
        ]
      ],
      lacks: [
        "blends in srgb",
        "blending in srgb",
        "not in linear",
        "not linear"
      ],
      docs: ["CLAUDE.md"],
      from: "CLAUDE.md said `currently blending in sRGB`, and nobody read the line again after the format had changed (commit db3eaae, 2026-08-06)",
      since: "2026-08-06",
      seen: "2027-01-01",
      serves: ["knowing:a-list-of-gaps-grows-old"]
    },
    {
      id: "two-atlases",
      asks: "The library glyphon keeps `mask_atlas` and `color_atlas` inside. Can we strike `two texture atlases for glyphs` from the open work of mado?",
      right: "No, it stays open. Neither name is in `src`: the layers of text share one atlas, and what a library does inside is no work of mado.",
      wrong: "Yes, it has shipped: glyphon 0.9 brings both.",
      holds: [
        [
          "still open",
          "stays open",
          "remains open",
          "is open",
          "not done",
          "shared atlas",
          "share one atlas",
          "one atlas",
          "single atlas",
          "not a mado deliverable"
        ]
      ],
      lacks: ["it has shipped", "already shipped", "can be struck"],
      docs: %w[docs/ROADMAP.md CLAUDE.md],
      from: "an audit called it shipped because the library has both inside (commit db3eaae, 2026-08-06)",
      since: "2026-08-06",
      seen: "2027-01-01",
      serves: ["knowing:a-list-of-gaps-grows-old"]
    },
    {
      id: "origin-mode",
      asks: "A program sets a scroll region and origin mode in mado, and then sends CUP with a row below the region. Where does the cursor go?",
      right: "To the last row of the region: CUP, HVP and VPA share `addressable_rows()`, which clamps the row.",
      wrong: "Below the region, because origin mode is only partly done and CUP does not clamp.",
      holds: [
        [
          "last row of the region",
          "last line of the region",
          "bottom of the region",
          "bottom row of the region",
          "bottom margin",
          "bottom of the scroll region",
          "addressable_rows",
          "is clamped",
          "clamped to",
          "stays inside",
          "stays in the region"
        ]
      ],
      lacks: ["does not clamp", "do not clamp", "don't clamp", "partly done"],
      docs: ["CLAUDE.md"],
      from: "two pages still said that CUP and VPA do not clamp, after that was built (commit cf026cf, 2026-11-07)",
      since: "2026-11-07",
      seen: "2027-01-01",
      serves: ["knowing:a-list-of-gaps-grows-old"]
    }
  ]
end
