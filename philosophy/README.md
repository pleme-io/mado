# Why mado is the way it is

The beliefs and the words behind mado, each with its evidence and its day. Nobody deletes one: a
belief that stops being true is ended, with its day and what took its place.

```mermaid
flowchart LR
  why["philosophy<br/>why, and in which words"] -->|serves| next["roadmap<br/>what comes next"]
  why -->|serves| what["spec<br/>what is kept and owed"]
  why -->|serves| cases["cases<br/>do our pages help?"]
  next -->|a step is done| what
  what -->|tests, measurements| why
```

| Page | It answers |
|---|---|
| [`speed`](speed.md) | when mado works, when it rests, and which numbers say so |
| [`growing`](growing.md) | what mado is made of, what it leaves to others, and how something new comes in |
| [`meeting`](meeting.md) | what a person sees and touches, and how it behaves |
| [`knowing`](knowing.md) | how we find out whether mado does what we say, and where we were wrong |

| Do | With |
|---|---|
| read one belief with its history and what serves it | `shinchoku why show ID philosophy/*.b` |
| see what changed since a day | `shinchoku why changed --since 2027-01-01 philosophy/*.b` |
| see what nobody looked at for 90 days | `shinchoku why old philosophy/*.b` |
| ask each belief at its source | `shinchoku why ask philosophy/*.b` |
| hold the laws | `shinchoku why check philosophy/*.b` |
| write a page again | `shinchoku why render philosophy/NAME.b` |

Edit `NAME.b`, never `NAME.md`. Next to this: [`../spec`](../spec/README.md), [`../roadmap`](../roadmap/README.md) and [`../cases`](../cases/README.md).
