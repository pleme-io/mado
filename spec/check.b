@moduledoc """
mado's spec held against mado's code, both ways: `blue run spec/check.b` says where they part, one sentence each, and ends with status 1 when they do. `spec/render.b` writes what is read here as `spec/MAP.md`.

    root == "" #=> false
"""

use("genba", %i[status tests_under])
use("jisho", [:keys])
use("junjo", [:sort])
use("moji", %i[before_first is_alnum lines])
use("retsu", %i[first flat_map last rest])
use("shiyou", %i[chapters claims crossings layers owed promises standings])

use(
  "tsukiawase",
  %i[
    apart
    crossed
    disordered
    misshapen
    moved
    paid
    parts_of
    sentence
    unheld
    verdict
  ]
)

@doc """
root: The checkout that is read; `SPEC_ROOT` names another.
"""
def root()
  getenv("SPEC_ROOT", ".")
end

@doc """
at: A path inside the repository.
"""
def at(path)
  path_join(root, path)
end

@doc """
files_in: The files in a directory with this ending.
"""
def files_in(dir, ending)
  filter((p) -> ends_with?(p, ending), walk_dir(at(dir)))
end

@doc """
module_of: The module a source file belongs to: its name, or the directory it stands in.

    module_of("/r/src/ux/engine.rs") #=> "ux"
    module_of("/r/src/links.rs") #=> "links"
"""
def module_of(path)
  replace(first(split(last(split(path, "/src/")), "/")), ".rs", "")
end

@doc """
word_at: The name a text begins with.

    word_at("vt_answer::reply(x)") #=> "vt_answer"
    word_at("{a, b}") #=> ""
"""
def word_at(text)
  step = fn(acc, c)
    if acc[:on] and (c == "_" or is_alnum(c))
      {on: true, got: append(acc[:got], [c])}
    else
      {on: false, got: acc[:got]}
    end
  end
  join(reduce(step, {on: true, got: []}, chars(text))[:got], "")
end

@doc """
opens_tests?: Whether a line begins code that exists only in tests.
"""
def opens_tests?(line)
  starts_with?(line, "#[cfg(") and
    contains?(line, "test") and
    not contains?(line, "not(")
end

@doc """
names_a_module?: Whether a line names a module of mado.
"""
def names_a_module?(line)
  contains?(line, "crate::") or contains?(line, "mado::")
end

@doc """
shipped: The lines of a Rust source that name another module, without the modules that only a test build holds.

    shipped(join_lines(["use crate::vt;", "#[cfg(test)]", "mod tests {", "    use crate::ux;", "}"])) #=> ["use crate::vt;"]
"""
def shipped(text)
  step = fn(acc, l)
    if acc[:tests]
      {tests: l != "}", armed: false, kept: acc[:kept]}
    elsif opens_tests?(l)
      {tests: false, armed: true, kept: acc[:kept]}
    elsif acc[:armed] and starts_with?(l, "#[")
      acc
    elsif acc[:armed] and contains?(l, "mod ") and ends_with?(l, "{")
      {tests: true, armed: false, kept: acc[:kept]}
    elsif names_a_module?(l)
      {tests: false, armed: false, kept: append(acc[:kept], [l])}
    else
      {tests: false, armed: false, kept: acc[:kept]}
    end
  end
  reduce(step, {tests: false, armed: false, kept: []}, lines(text))[:kept]
end

@doc """
named_in: The modules a line of code names; a comment and the target of a log line name none.

    named_in("let a = crate::vt::csi(mado::float::ID); // crate::ux") #=> ["vt", "float"]
"""
def named_in(line)
  code = replace(
    replace(before_first(line, "//"), "\"mado::", ""),
    "mado::",
    "crate::"
  )
  map(word_at, rest(split(code, "crate::")))
end

@doc """
sources: Every Rust source file.
"""
def sources()
  files_in("src", ".rs")
end

@doc """
modules: Every module of mado.
"""
def modules()
  sort(distinct(map(module_of, sources)))
end

@doc """
uses: What each module of `src` uses of the others, as `[user, used]`.
"""
def uses()
  known = modules
  distinct(
    flat_map(
      sources,
      fn(p)
        mine = module_of(p)
        map(
          (n) -> [mine, n],
          filter(
            (n) -> n != mine and member?(n, known),
            distinct(flat_map(shipped(read_file(p)), named_in))
          )
        )
      end
    )
  )
end

@doc """
texts_for: The text behind every claim, read once for each file.
"""
def texts_for(said)
  reduce(
    (acc, f) -> assoc(acc, f, read_file(at(f))),
    {},
    filter((f) -> path_exists(at(f)), distinct(map((c) -> c[:file], said)))
  )
end

@doc """
documents: Every document that exists.
"""
def documents(written)
  append(
    filter((n) -> not starts_with?(n, "docs/") and path_exists(at(n)), written),
    map((p) -> "docs/#{last(split(p, "/docs/"))}", files_in("docs", ".md"))
  )
end

@doc """
road_steps: The tests of mado that the text of a road waits for, as words.

    road_steps("") #=> []
"""
def road_steps(text)
  map((t) -> sentence(before_first(t, "\"")), rest(split(text, "\"test mado ")))
end

@doc """
unplanned: The steps of a road that the spec does not know: nobody owes them and no test holds them.

    unplanned(["a", "b", "c"], ["a"], ["b"]) #=> ["a road waits for c, and the spec does not owe it"]
"""
def unplanned(steps, debts, tests)
  map(
    (s) -> "a road waits for #{s}, and the spec does not owe it",
    filter((s) -> not member?(s, debts) and not member?(s, tests), steps)
  )
end

@doc """
found: Every place the spec and the code part, as sentences.

    found #=> []
"""
def found()
  tests = tests_under(root)
  pages = chapters
  append(
    apart("module", parts_of(layers), modules),
    misshapen(layers),
    crossed(layers, uses, crossings),
    unheld(promises, tests),
    paid(owed, tests),
    disordered(owed),
    unplanned(
      flat_map(files_in("roadmap", ".b"), (p) -> road_steps(read_file(p))),
      map((o) -> o[:name], owed),
      tests
    ),
    moved(claims, texts_for(claims)),
    apart("document", keys(pages), documents(keys(pages))),
    map(
      (d) -> "document #{d} has a standing nobody explained",
      filter((d) -> get(standings, first(get(pages, d))).nil?, keys(pages))
    )
  )
end

test "the target of a log line names no module"
  assert named_in("info!(target: \"mado::seam\", phase = name);") == []
end

test "a road names the tests of mado it waits for"
  road = "{proof: \"test mado a_b\"}, {proof: \"test tear c_d\"}"
  assert road_steps(road) == ["a b"]
end

test "the spec and the code agree"
  assert found == []
end

@doc """
main: Compares the code with the spec, prints every difference, and exits by what it found.
"""
def main()
  parted = found
  write_stdout(unlines(verdict(parted, owed)))
  exit_with(status(parted))
end
