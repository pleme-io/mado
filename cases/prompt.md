# prompt: where to look when a prompt or a test of a shell is not where it should be

Rendered by `shinchoku cases render prompt.b`, never edited. Pages: [`CLAUDE.md`](../CLAUDE.md), [`docs/INTEGRATION-TESTING.md`](../docs/INTEGRATION-TESTING.md)

How they stand today: `shinchoku cases results prompt.b`.

| case | asked | right | it went wrong | taught by |
|---|---|---|---|---|
| **one-row-lower** | In mado, each Enter puts the next prompt of the shell one row lower than it should be. Where do I look first? | At what the shell and mado agree on, not at one part: run the seam matrix in src/shell_seam.rs. The shell asks for the row of the cursor and paints there, and two parsers read the same bytes. | seven checks of single parts were green while the prompt stood in the wrong row (commit 1725fea, 2026-08-02) | [CLAUDE.md](../CLAUDE.md), [INTEGRATION-TESTING.md](../docs/INTEGRATION-TESTING.md) |
| **keys-that-vanish** | A test of mado starts a shell in a PTY, waits for the first `ESC[6n` and then types. In about one run of six the keys are lost. What should it wait for? | Until the prompt is on the screen. At the first cursor question the line editor is still starting, and keys that come then are lost. | the seam matrix lost keys in about one run of six until it waited for the painted prompt (commit 92fb49d, 2026-08-02) | [CLAUDE.md](../CLAUDE.md) |
