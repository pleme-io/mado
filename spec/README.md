# The spec of mado

🟢 **This project is developed here.** Change the spec first. Then bring the code to agree.

```mermaid
flowchart LR
  you([you and an agent talk]) --> spec["spec/shiyou<br/>layers · promises · owed · claims · chapters"]
  spec -->|render.b| map["MAP.md<br/>the whole spec on one page"]
  spec --> check{"spec/check.b<br/>do they agree?"}
  code["src · tests · docs"] --> check
  roads["roadmap<br/>what is wanted, in order"] --> check
  check -->|yes| done([build the next step of a road])
  check -->|no| you
```

| Step | Do | Proof |
|---|---|---|
| 1 | `nix build .#checks.<system>.spec`. If a line is printed, settle it first | `the spec and the code agree` |
| 2 | Edit [`shiyou/shiyou.b`](shiyou/shiyou.b), then `blue run spec/render.b` | its own tests, and the one of `render.b` |
| 3 | Write the code, with a test named as the spec names it | step 1 again |
| 4 | Move the name from `owed` to `promises`, in the same commit | step 1 again |

| The spec says | Told when |
|---|---|
| `layers` | a module of `src` is in no layer, or uses a layer it may not hear |
| `crossings` | a use against the order is new, or one that is listed is gone |
| `promises` | no test has the name |
| `owed` | a test already pays it, or it waits for one that is not owed before it |
| `claims` | the text in the code came or went |
| `chapters` | a page has no standing, or is gone |
| `roadmap/` | a road waits for a test of mado that nobody owes |

⚠️ A line from the check is a question for the operator. Never edit one side only to silence it.
⚠️ A held promise means a test has that name. It does not mean the test is good.

| Read | For |
|---|---|
| [`MAP.md`](MAP.md) | the whole spec on one page |
| [`EVIDENCE.md`](EVIDENCE.md) | what was read, and on which day |
| [`../philosophy/README.md`](../philosophy/README.md) | why it says so, and in which words |
| [`../cases/README.md`](../cases/README.md) | what was answered wrongly once |
| [`../roadmap/README.md`](../roadmap/README.md) | what comes next |

Worked example: [engenho/spec](https://github.com/pleme-io/engenho/tree/main/spec)
