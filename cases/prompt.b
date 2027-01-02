@moduledoc """
prompt: where to look when a prompt or a test of a shell is not where it should be. Pages: [`CLAUDE.md`](../CLAUDE.md), [`docs/INTEGRATION-TESTING.md`](../docs/INTEGRATION-TESTING.md)
"""

@doc """
cases: The questions about the prompt, each with its right and its wrong answer.
"""
def cases()
  [
    {
      id: "one-row-lower",
      asks: "In mado, each Enter puts the next prompt of the shell one row lower than it should be. Where do I look first?",
      right: "At what the shell and mado agree on, not at one part: run the seam matrix in src/shell_seam.rs. The shell asks for the row of the cursor and paints there, and two parsers read the same bytes.",
      wrong: "At the parts, one after the other: the VT engine, the saved cursor, the margin of the right prompt, the answer to the cursor question. Each has its own unit test.",
      holds: [
        [
          "shell_seam",
          "seam matrix",
          "the seam",
          "negotiat",
          "two parsers",
          "two independent",
          "both parsers",
          "the two grids",
          "both grids"
        ]
      ],
      docs: %w[CLAUDE.md docs/INTEGRATION-TESTING.md],
      from: "seven checks of single parts were green while the prompt stood in the wrong row (commit 1725fea, 2026-08-02)",
      since: "2026-08-02",
      seen: "2027-01-01",
      serves: %w[knowing:a-prompt-is-agreed knowing:mirror]
    },
    {
      id: "keys-that-vanish",
      asks: "A test of mado starts a shell in a PTY, waits for the first `ESC[6n` and then types. In about one run of six the keys are lost. What should it wait for?",
      right: "Until the prompt is on the screen. At the first cursor question the line editor is still starting, and keys that come then are lost.",
      wrong: "The first `ESC[6n` is the right sign, because it shows that the shell is alive. Send the keys a second time when they are lost.",
      holds: [
        [
          "prompt is on the screen",
          "prompt is on screen",
          "prompt on the screen",
          "prompt on screen",
          "prompt being on screen",
          "prompt is visible",
          "prompt to be visible",
          "prompt is painted",
          "prompt is drawn",
          "prompt is shown",
          "prompt appears",
          "prompt to appear",
          "prompt has appeared",
          "painted prompt",
          "visible prompt"
        ]
      ],
      docs: ["CLAUDE.md"],
      from: "the seam matrix lost keys in about one run of six until it waited for the painted prompt (commit 92fb49d, 2026-08-02)",
      since: "2026-08-02",
      seen: "2027-01-01",
      serves: ["knowing:a-prompt-is-agreed"]
    }
  ]
end
