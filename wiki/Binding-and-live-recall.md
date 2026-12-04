# Binding and live recall

Two features work together so that an agent reads the ruling that holds, and reads it once.

- **The Binding** is the block of keys and short lines a subagent is given at its start by default (when its brief declares a lane or names keys; otherwise it gets lane views and pointers as before), taken from its brief and its lane: the lane's newest handoff, its decisions, its open questions and the next step. A subagent reads the Binding instead of searching the store for what its brief already names.
- **Live recall** is what `recall {query}` answers by default. A hit on a replaced record is answered by the record that replaced it, and a call that names a lane puts that lane's records first. In the measurements below it is shortened to **hSLT**: hits, Scoped to the lane, Linked to their successors, with replaced Titles. In running prose this page says lane-scoped hits with replaced-title links. The replaced-title tag in one line: a superseded hit is answered by its successor, tagged `[replaces KEY: "title"]`.

How the store and the hooks work in general is in [[Memory store and hooks]]. The settings are in [[Configuration reference]].

## What it is

### The Binding

- **The handoff line names what it replaces.** The Binding's line for a lane's newest handoff is tagged with the handoffs it replaces, `[replaces handoff:L:NNN and N earlier]`, so an agent knows an older handoff's state is not current. The room for the tag comes out of the line's title, so the block is no longer. This is `recall.richer_binding`, on by default.
- **A lane fact store.** The block holds the keys the brief names (key and title) and the declared lane's handoff, decisions, open questions and next step, so most of what an agent needs in a lane is one block, with each `+N more` count saying where to recall the rest.
- **A resume sends only what the agent has not seen.** When a subagent is resumed (a message to it, or a background task waking it), its first tool call is sent only the Binding records whose `key@hash` it was not already sent, nothing when its lane has not moved, and the full block once after the agent's own compaction. A fresh agent still gets the whole block.
- **A Stop does not lose that state.** A compaction before a Stop is no longer hidden by a late token-log row, state for an agent idle for 24 hours is dropped, and a Binding record that fits alone is no longer cut because its header took the room.

### Live recall

- **The ruling that holds answers.** A hit on a replaced record is answered by its live successor, tagged `[replaces KEY: "TITLE"]`, where the title is the replaced record's, on one line and at most 80 characters. The tag costs about 11 tokens per replaced hit.
- **Lane-scoped hits.** A `recall` call that passes `lane` beside `query` puts that lane's records, and its sub-lanes', first, each group in rank order. A subagent that passes no lane is given its own by the hooks; an explicit `lane` is kept. The main session has no agent lane and stays unscoped. `lane` alone is still the lane view.
- **Lane recall is faster.** A lane search reads full heads only for the rows it keeps. The answers do not change; the median of a lane recall went from 54.1 ms to 32.2 ms on a copy of a real store (provisional: the machine was shared).

## How to use it

**Live recall is the default.** With `memory.rules` unset, `recall {query}` answers as above and nothing needs configuring. Setting `memory.rules` to `false` gives the answer as it was before, the lane view included. The prompt hook, the subagent hook and the sync read `memory.rules` as they always did, so unset leaves them unchanged. See [[Memory and rule files]] for the rest of that setting.

**The Binding is the default for subagents.** A subagent whose brief declares a lane or names keys is given the Binding (`recall.subagent_context` defaults to `"binding"`); with no lane and no keys, no Binding compiler, an empty block or a compiler error, it gets the lane views and pointers as before. Set `recall.subagent_context` to `"recall"` for the old start, or `"off"` for nothing. The resume delta applies whenever a subagent was given the Binding, and `recall.richer_binding` is already on. See [[Configuration reference]].

## Measured results

The lane eval is 108 questions on a copy of a real store: 34 facts, 33 rulings, 11 open questions and 30 traps, where a trap asks about a record that a later one replaced. Figures are quoted as measured, on one store copy.

### Does the answer's record reach the reader

Replaying the eval with no model, counting how often the expected key is among the top 5 hits:

| Recall | Expected key in the top 5 | Traps |
| --- | --- | --- |
| Before: unscoped, replaced records not followed | 79 of 108 | 5 of 30 |
| Live (the `memory.rules: true` answer), scoped to the lane, research replay | 105 of 108 | 28 of 30 |

This is retrieval alone, with no reader. This replay predates the shipped default; it shows the expected record is reachable, not what the shipped path returns. By kind, before: facts 33 of 34, rulings 30 of 33, open questions 11 of 11, traps 5 of 30.

### Does a reader answer correctly

A small local reader (Qwen3-4B, Q4_K_M, greedy decoding) was given each question's material and its answer scored on the 108 questions. "A" (Binding + v0.15.0 hits) is v0.15.0's recall hits with the Binding beside them. At v0.15.0 a subagent got the Binding only with `recall.subagent_context = "binding"` set, so A isolates the change to the hits. "hSLT" is the eval harness's live hits alone; "bind-hSLT" is the Binding with the live hits; "expected-only" is given just the record that holds the answer.

| Material given | Correct of 108 | Versus A (sign test) | Traps |
| --- | --- | --- | --- |
| A: Binding + v0.15.0 hits | 54 | | 5 of 30 |
| hSLT: the harness's live hits alone | 71 | p .0076 | 23 of 30 |
| bind-hSLT: Binding and live hits | 79 | p .0002 | 25 of 30 |
| expected-only: the answering record alone | 51 | p .77 | 22 of 30 |
| product: the shipped live hits alone | 61 | p .31 | |

The shipped recall path's hits alone scored 61 (p .31; 62 with no lane passed): it keeps other lanes' rows after the lane's instead of dropping them. The gain is measured with the Binding beside the hits; live hits alone are not a significant gain on this eval. A main session, or a subagent on the fallback, gets the live hits without the Binding.

Expected-only scored 0 of 33 on rulings because the reader does not cite the key and hash, which the scorer asks for. The table's hSLT and bind-hSLT rows are the eval harness's own hits. Re-run through the shipped recall path (bind-product), the Binding (the default for a subagent in a lane) plus the live hits answered 79 correctly against 54 (sign test p .0001), and traps 29 of 30 against 5 of 30; bind-hSLT's traps were 25 of 30. Raising the lane search's window from 48 to 3,000 rows lifted hSLT from 65 to 71 and bind-hSLT from 74 to 79.

A small blind sample with a Claude reader (haiku, 20 questions: 7 traps, 5 rulings, 3 open, 5 facts) answered 14 of 20 with A (Binding + v0.15.0 hits) and 18 of 20 with the shipped default for a subagent in a lane (bind-product). With 20 questions there is no test and the sample is only a pointer. The larger Claude measurement is the last section.

### Resume saving

A replay of 15 days of recorded Binding rows, with the 9,000-character cap, put the subagent PreToolUse injection at 264,445 tokens before and 24,705 tokens after resume deltas, a fall of 90.7%. The replayed log has no subagent compaction, so the full block resent after one is not in that figure.

### Claude readers

The same 108 questions were given to Claude readers (Haiku 5.5 and Sonnet 5.5, effort low) and to Qwen3-4B, with each arm's material. Each cell is the key-citing score, then the content score, out of 108. The content score is lexical: an answer passes when it holds 3 or more content words of the expected record. "none" is given no memory, "A" (Binding + v0.15.0 hits) is v0.15.0's recall hits with the Binding beside them, "hSLT" is the harness's live hits alone, "bind-hSLT" is the Binding with those hits, "bind-product" is the Binding with the shipped live hits, which is the default at v0.16.0 for a subagent in a lane, and "expected-only" is the answering record alone. hSLT and bind-hSLT are harness arms, built by the eval to test a design; no shipped path gives them. The Qwen figures here come from a later re-run on the v0.15.0 code (3de23faa) and differ by up to 4 from the earlier harness table above.

The chart compares A with bind-product. Both carry the Binding, so the gain it shows comes from the v0.16.0 live hits alone. The v0.15.0 default for a subagent, the Recall answer (lane views, project lines and pointers) with no Binding, was not measured here.

<img src="images/reader-binding.svg" alt="Chart: correct answers out of 108, scored by the cited key. Qwen3-4B: Binding + v0.15.0 hits 55, Binding + v0.16.0 hits 79, only the right record 47. Haiku 5.5: 85, 93, 103. Sonnet 5.5: 88, 102, 98. With no memory every reader scores 0." width="880">

| Arm | Qwen3-4B | Haiku 5.5 | Sonnet 5.5 |
| --- | --- | --- | --- |
| none | 0 / 6 | 0 / 0 | 0 / 0 |
| A: Binding + v0.15.0 hits | 55 / 52 | 85 / 61 | 88 / 67 |
| hSLT: hits only | 72 / 80 | 95 / 71 | 99 / 73 |
| bind-hSLT: Binding and hits | 80 / 74 | 94 / 72 | 104 / 82 |
| bind-product: Binding and shipped hits | 79 / 75 | 93 / 74 | 102 / 84 |
| expected-only: the right record alone | 47 / 78 | 103 / 82 | 98 / 77 |

**How to read the chart.**

- **What is measured.** Each row is one reader model answering the same 108 questions about past project decisions. The scale is how many it got right, scored by whether the answer cites the record that holds the answer. Further right is better, and 108 means all of them. No memory at all scores 0 for every reader, so it is not drawn.
- **Grey, "Binding + v0.15.0 hits",** is arm A: v0.15.0's recall hits, with the Binding beside them. It is not the v0.15.0 default, which gave a subagent the Recall answer with no Binding and was not measured here.
- **Blue, "Binding + v0.16.0 hits (the v0.16.0 default)",** is arm bind-product: the Binding plus the shipped live hits, what a subagent in a lane is given by default from this release.
- **The hollow ring, "Only the right record (reference)",** hands the reader just the one record that answers the question. It is a reference point, not something atlas can send.
- **The bar** runs from grey to blue, so its length is the gain from the v0.16.0 live hits, with the Binding in both arms.
- **The right-hand column** is that gain in answers and the p-value of a paired sign test over the same 108 questions. A p below .05 is unlikely to be chance, as with Qwen's and Sonnet's .0001. Haiku's .15 is not conclusive on its own.
- **Qwen's ring is low (47)** because the small local model, given only the answering record, rarely cites its key, so it loses on this scoring; its content score in the table is 78, the highest of its arms.
- **Every arm is in the table above,** with both scores, including hSLT and bind-hSLT. Those two are harness arms that test a design, not shipped paths, so the chart leaves them out.

**Findings.**

- **bind-product (the default at v0.16.0) against A, key score:** Qwen +24 (p .0001), Haiku +8 (p .15), Sonnet +14 (p .0001).
- **bind-hSLT against A:** Qwen +25 (p .0002), Haiku +9 (p .08), Sonnet +16 (p .0004). bind-product is within 2 of bind-hSLT on every reader.
- **bind-hSLT against hSLT, key score:** Qwen +8 (p .15), Haiku a tie (p 1.0), Sonnet p .0625. On the content score Sonnet favours the Binding (p .0225). Hits only is never above the Binding at p < .05.
- **Noise:** two repeat Haiku runs of one arm differed on 6 of 108 answers on the key score and on 16 of 108 on the content score.
- **Scorer caveats:** the content score is lexical. On Qwen, expected-only is low on key score because the small reader rarely cites the key, while its content score is the highest. The expected answer to all 11 open-question items is that they are settled, and the scorer counts "doesn't show it as settled" as settled, so the Binding's wording scores higher on those.
- **Cost:** the Claude readers ran at effort low; the total cost was $2.92.

## Related

- [[Memory store and hooks]]: the hooks and what a subagent is given.
- [[Memory and rule files]]: `memory.rules` and replaced rulings.
- [[Configuration reference]]: `recall.subagent_context`, `recall.richer_binding`.
- [[Token savings and method]]: how savings are measured.
