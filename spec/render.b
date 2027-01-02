@moduledoc """
mado's spec as one page: `blue run spec/render.b` writes `spec/MAP.md`, and the test here is red when the page is older than the spec.

    map_file #=> path_join(getenv("SPEC_ROOT", "."), "spec/MAP.md")
"""

use("jisho", [:keys])
use("moji", [:before_first])
use("retsu", %i[first second size])
use("shiyou", %i[chapters claims crossings layers owed promises standings])

@doc """
map_file: Where the page is written.
"""
def map_file()
  path_join(getenv("SPEC_ROOT", "."), "spec/MAP.md")
end

@doc """
table: A table of a page: its heads and its rows.

    table(["a", "b"], [["1", "2"]]) #=> ["| a | b |", "|---|---|", "| 1 | 2 |"]
"""
def table(heads, rows)
  append(
    ["| #{join(heads, " | ")} |", "|#{join(map((_h) -> "---", heads), "|")}|"],
    map((r) -> "| #{join(r, " | ")} |", rows)
  )
end

@doc """
code: Words as code.
"""
def code(words)
  join(map((w) -> "`#{w}`", words), " ")
end

@doc """
ordered: The layers in their order.
"""
def ordered()
  join(map((l) -> to_s(l[:name]), layers), " --> ")
end

@doc """
against: The uses that go against the order, for each layer.
"""
def against()
  map(
    fn(u)
      [code([u]), code(map(second, filter((c) -> first(c) == u, crossings)))]
    end,
    distinct(map(first, crossings))
  )
end

@doc """
mark: The symbol of a belief's standing.
"""
def mark(standing)
  before_first(get(standings, standing), " ")
end

@doc """
page: The whole spec on one page.
"""
def page()
  pages = chapters
  unlines(
    append(
      [
        "# The spec of mado on one page",
        "",
        "Rendered by `blue run spec/render.b`, never edited. The source is [`shiyou/shiyou.b`](shiyou/shiyou.b), the plan is [`roadmap/`](../roadmap/README.md).",
        "",
        "## What mado is made of",
        "",
        "Lowest first. A layer may use only layers before it, and of those the ones its `hears` names.",
        "",
        "```mermaid",
        "flowchart LR",
        "  #{ordered}",
        "```",
        ""
      ],
      table(
        ["layer", "what it gives", "modules"],
        map((l) -> [to_s(l[:name]), l[:gives], code(l[:parts])], layers)
      ),
      [
        "",
        "## What breaks the order today",
        "",
        "#{size(crossings)} uses. Each is to be removed; the check refuses a new one.",
        ""
      ],
      table(["module", "uses, against the order"], against),
      [
        "",
        "## What mado keeps",
        "",
        "#{size(promises)} promises, each held by the test of that name.",
        ""
      ],
      table(["✅ promise", "test"], map((p) -> [p[:says], p[:name]], promises)),
      [
        "",
        "## What mado owes",
        "",
        "#{size(owed)} debts, in building order.",
        ""
      ],
      table(
        ["➖ debt", "the test it will have"],
        map((o) -> [o[:says], o[:name]], owed)
      ),
      [
        "",
        "## Where a page and the code differ",
        "",
        "What the code shows, read each time the check runs.",
        ""
      ],
      table(
        ["the code", "seen in"],
        map((c) -> [c[:says], "`#{c[:file]}`"], claims)
      ),
      [
        "",
        "## The pages",
        "",
        join(map((s) -> get(standings, s), keys(standings)), " · "),
        ""
      ],
      table(
        ["", "page", "what it holds"],
        map(
          fn(p)
            [
              mark(first(get(pages, p))),
              "[#{p}](../#{p})",
              second(get(pages, p))
            ]
          end,
          keys(pages)
        )
      )
    )
  )
end

@doc """
main: Writes the page from the spec.
"""
def main()
  write_file(map_file, page)
end

test "the map says what the spec says"
  assert read_file(map_file) == page
end
