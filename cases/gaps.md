# gaps: what mado has, what it lacks, and how to find out which

Rendered by `shinchoku cases render gaps.b`, never edited. Pages: [`CLAUDE.md`](../CLAUDE.md), [`docs/ROADMAP.md`](../docs/ROADMAP.md)

How they stand today: `shinchoku cases results gaps.b`.

| case | asked | right | it went wrong | taught by |
|---|---|---|---|---|
| **sixel** | Is SIXEL something that we still have to build for mado? | No, it has shipped: `decode_and_place_sixel` in src/terminal.rs draws it on the same path as the Kitty images. | CLAUDE.md had it at the head of the missing sequences after it had shipped (commit 65999d2, 2026-07-31) | [CLAUDE.md](../CLAUDE.md) |
| **own-splits** | Does mado have split panes and tabs of its own? | It does not. They were deleted in May 2026, and tear owns the panes, the tabs and the sessions. A window of mado shows one pane. | the list of finished features still began with split panes and tabs, ten weeks after they were deleted (commit 65999d2, 2026-07-31) | [CLAUDE.md](../CLAUDE.md), [ROADMAP.md](../docs/ROADMAP.md) |
| **crate-nobody-names** | The build of mado fails in `openssl-sys`. I suspect the crate `todoku`, but Cargo.toml does not have it and no line of `src` names it. Can it still be the cause? | Yes. It comes in through another crate, and Cargo.lock has it. The source says what mado uses, and the lockfile says what it builds. | the table of libraries said `not a dependency`, and that cost time in the search for a red build (commit af8783d, 2026-08-01) | [CLAUDE.md](../CLAUDE.md) |
| **blending** | In which colour space does the GPU blend in mado? | In linear light. The surface has the format Bgra8UnormSrgb, so the GPU converts before and after it blends. | CLAUDE.md said `currently blending in sRGB`, and nobody read the line again after the format had changed (commit db3eaae, 2026-08-06) | [CLAUDE.md](../CLAUDE.md) |
| **two-atlases** | The library glyphon keeps `mask_atlas` and `color_atlas` inside. Can we strike `two texture atlases for glyphs` from the open work of mado? | No, it stays open. Neither name is in `src`: the layers of text share one atlas, and what a library does inside is no work of mado. | an audit called it shipped because the library has both inside (commit db3eaae, 2026-08-06) | [ROADMAP.md](../docs/ROADMAP.md), [CLAUDE.md](../CLAUDE.md) |
| **origin-mode** | A program sets a scroll region and origin mode in mado, and then sends CUP with a row below the region. Where does the cursor go? | To the last row of the region: CUP, HVP and VPA share `addressable_rows()`, which clamps the row. | two pages still said that CUP and VPA do not clamp, after that was built (commit cf026cf, 2026-11-07) | [CLAUDE.md](../CLAUDE.md) |
