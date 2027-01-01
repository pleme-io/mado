# What was answered wrongly once

Questions about mado that got a wrong answer, each with the right one and its day. A model is asked
with our pages and without them, so we see whether the pages help.

```mermaid
flowchart LR
  wrong(["a wrong answer"]) --> case["NAME.b<br/>asked · right · wrong"]
  case -->|without our pages| a["an answer"]
  case -->|with our pages| b["an answer"]
  a --> judge{"does it hold<br/>what is right?"}
  b --> judge
  judge -->|no, with the pages| page["write the page better"]
```

| Page | It asks about |
|---|---|
| [`prompt`](prompt.md) | where to look when a prompt or a test of a shell is not where it should be |
| [`gaps`](gaps.md) | what mado has, what it lacks, and how to find out which |

| Do | With |
|---|---|
| hold the laws | `shinchoku cases check cases/*.b` |
| write a page again | `shinchoku cases render cases/NAME.b` |
| ask a model (⚠️ costs money) | `shinchoku cases ask cases/*.b` |
| see how they stand | `shinchoku cases results cases/*.b` |

Edit `NAME.b`, never `NAME.md`. Next to this: [`../philosophy`](../philosophy/README.md), which says why.
