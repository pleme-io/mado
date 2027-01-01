# The roadmap of mado

What is wanted and not built yet, one road for each wish. Nobody writes "done" here: the state of a step is read from its proof.

```mermaid
flowchart LR
  wish([a wish]) --> road["NAME.b<br/>steps with proofs"]
  road --> check{"road check"}
  check --> next["road next<br/>one step"]
  next --> owed["spec: owed<br/>the same name"]
  owed --> build["the code and its test"]
  build -->|the proof is read| road
  road -->|road render| page["NAME.md"]
```

| Road | What it gives |
|---|---|
| [`sensors`](sensors.md) | every speed, size and smoothness is a number that a check can refuse |
| [`quiet`](quiet.md) | no work at idle, a key within one refresh, memory inside a budget |
| [`motion`](motion.md) | what moves is calm, can be turned round, and drops no frame |
| [`contained`](contained.md) | nothing a program prints can stop mado |
| [`blue`](blue.md) | a person who writes blue needs no YAML |
| [`reach`](reach.md) | what people expect of a terminal in 2026 and mado does not do yet |

| Do | With |
|---|---|
| ask for the next step | `shinchoku road next roadmap/*.b` |
| read one step | `shinchoku road show ID roadmap/*.b` |
| hold the laws | `shinchoku road check roadmap/*.b` |
| write the page again | `shinchoku road render roadmap/NAME.b` |

- Edit `NAME.b`, never `NAME.md`.
- A step that is one commit here has the same name in `owed` of [`spec/`](../spec/README.md). `spec/check.b` tells when it has not.
- A step is done when its test is on `main`. Move its name from `owed` to `promises` in that commit.
- 🟡 asks the operator: the answer and its day go into `said`.

`shinchoku` is the program of [`bidama-shinchoku`](https://github.com/pleme-io/bidama-shinchoku). Why: [`../philosophy`](../philosophy/README.md). History: [`docs/ROADMAP.md`](../docs/ROADMAP.md).
