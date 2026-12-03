# Lane cache: an experiment in three arms

Status: experiment, closed. Neither new arm met the bar (verdicts at the end; the numbers behind them in the eval
report section), so their code was dropped (journal:ATLAS-V03:0525) and only the eval harness,
`cargo xtask lane-cache-eval`, ships. Arms B and C as built and measured on #459's branch are described below so
the verdicts can be read against them; nothing in atlas implements them now.

## The rulings

The experiment is journal:ATLAS-V03:0515 (queued). The owner's rulings on it, verbatim:

- 0515: "right i think it's worth testing a curated KV cache, basically what you would normally include in the
  digest but indexed by atlas as a KV cache that lives with the lane".
- 0516, where the block sits: "Launch-prompt head (Recommended)".
- 0517, the bar: "it has to be at least as cheap as what we do now and provide better accuracy". Cost: total
  billed input per launch, cache write premium included, no more than today's digest launch. Accuracy: strictly
  better, not equal. Fails either bar: not shipped.
- 0518, the third arm: "yes add the local arm, if it can run on the CPU that would be cool too".
- 0521, the handover: "can we do the initial read on the GPU and map it to system ram?" The one-off read runs on
  the GPU; the KV cache is saved and loaded into system RAM; answers and small appends run on the CPU.

## The arms

- **A, today.** A launched agent gets the Binding block at its start (`recall.subagent_context = "binding"`, about
  200 tokens: the lane's newest six rulings, its handoff, three open questions) and recalls the rest by query.
- **B, a provider prefix.** atlas renders a byte-stable lane block and writes it at the head of the launch prompt,
  so that prompt caching could reuse it across launches on the lane.
- **C, a local lane cache.** A local model reads the lane's whole raw history once, its KV cache is saved to disk
  with the lane, new rows are appended without re-reading, and it answers lane questions through an atlas op.
  Every answer cites `key@hash`; atlas checks each citation and falls back to recall when one fails.

## Arm B: the lane block

As built on #459's branch (`src/lane_cache.rs`, `render` and `current`; dropped).

- **Content**, in this order, each line a `key@sha12` ref: a head line naming the lane and agent kind; the kind's
  standing rule (`agent-kind:<kind>`, up to 2,400 characters); the lane's newest active handoff (title and up to
  1,200 characters of body); its live rulings, newest first, up to 40 (the Binding's selection, superseded
  rulings replaced by their live successors and tagged `replaces KEY`); its open questions, newest first, up to
  12; an end line `end of lane block <hash>`.
- **Byte stability.** The text is a pure function of the store: no clock, no counts that move without a lane event,
  sorted by time then key. The hash is the first 12 hex characters of the SHA-256 of the text before the end line.
- **Versioned and stored with the lane.** The block is kept in the store's side table (`mem_meta`, key
  `lane_block:<lane>:<kind>`) as `{hash, upto, text}`, `upto` being the time of the newest lane event it holds. No
  schema change.
- **Rebuilt only on a lane event, deltas after it.** A lane event is a ruling (journal `decision`, a `rule` or
  `decision` record), a handoff, or a question opened, answered, deferred or reopened. Commits, notes,
  measurements and launches are not events. Events after `upto` are written as `delta:` lines after the kept block,
  so the cached part stays valid; once more than `max_deltas` (default 4) have built up, the block is re-rendered and
  stored. A store that cannot be written still answers with the fresh render.
- **Placement** (0516). The PreToolUse hook for `Agent`/`Task` returns `updatedInput` with the prompt replaced by
  block, deltas, a blank line, then the prompt as written. Only when `recall.lane_cache.prefix` is on, the brief
  declares a `Lane:`, no earlier step denied or rewrote the call, and the lane had at least `min_launches` launch
  entries (default 2) in the last `window_secs` (default 3,600): a lane that launches too rarely to reuse the block
  inside the TTL keeps today's launch (0517).

### What breaks the cached prefix across launches

The prompt cache is a prefix cache over tools, then system, then messages, and "Cache writes occur only at your
breakpoint ... The system does not write entries for any earlier position"; a read walks back at most 20 block
boundaries looking for an earlier write (Anthropic's prompt caching page, read 2026-12-01). So a lane block at the
head of a launch prompt is read from the cache on a later launch only if both hold:

1. **Everything before it is byte-identical.** Before the launch prompt a Claude Code subagent's request carries the
   tool list (built-in tools, every MCP server's tools, the deferred-tool list), the system prompt, and the first
   user message's reminder blocks. Inspecting a builder's own first request on this machine (this agent's, 2026-12-01)
   shows these parts that move:
   - the system prompt names the session's scratchpad folder (a per-session UUID), today's date, the agent types
     and skills on offer, and each MCP server's instructions: a new session, a new day, a skill or MCP change, or a
     different agent type makes every launch after it a miss;
   - the first user message carries CLAUDE.md, the memory index (regenerated on every memory rescan), the git
     status snapshot of the session's start, and the session's attribution lines: a memory write between launches
     changes the index and misses every block after it;
   - model and effort: thinking config and effort "always invalidate messages", and the judge picks effort per
     launch, so two launches on one lane at different efforts share nothing past the system prompt.
2. **Some earlier request wrote an entry exactly at the block's end.** Claude Code places the breakpoints, not
   atlas: on the system prompt and on the last block of the newest message. A launch prompt is one text block, the
   lane block and the brief together, so no request ever ends at the lane block's last byte, and no entry is ever
   written there. The next launch's walk-back finds the entry at the system prompt and nothing after it.

The second point means the block cannot be read from the cache across launches under Claude Code as it is,
whatever atlas does with the bytes: the hook can rewrite the prompt's text but cannot split it into two content
blocks or put `cache_control` on the first. Each launch pays the block as fresh input, once, and its own later turns
read it from cache like any prompt text. That is the analysis from the documented rule and the request's
structure; the measured cache_read and cache_creation counts on real launches are owed (they are in subagent
transcripts, which this run may not read).

## Arm C: the local lane cache

As built on #459's branch (`src/lane_cache.rs` and the op `recall op=ask`; dropped). The history render, the
citation check and the reader client live on in the eval (`xtask/src/lane_cache_eval.rs`: `history`, `citations`,
`verify`, `complete`).

- **Model.** Qwen3-4B-Instruct-2507, GGUF `Q4_K_M` (unsloth), 2.50 GB, file sha256 `3605803b982c...`, under
  a local models directory. Why: a 256k native context holds every lane's raw history whole (the largest measured lane
  here is about 150k tokens); 4B at Q4_K_M decodes at interactive speed on 18 CPU cores; its KV is small
  (36 layers, 8 KV heads of 128: about 76 KB a token at `q8_0`), so a 64k-token lane is about 5 GB of RAM;
  an instruct model with no thinking mode answers in a few sentences. A 24B model was on the machine and was
  rejected: its weights alone (14 GB) exceed the RAM free while the machine is in use.
- **Runtime.** llama.cpp `llama-server` b11757 (CUDA 12.4 build, its CPU backends included), one slot,
  flash attention on, KV cache `q8_0` for K and V on both sides, `--slot-save-path` the lane's folder.
- **The read and the handover (0521).** `history(store, lane, 0)` renders every row of the lane family in row order
  (`== key@sha12 time kind/sub [status]`, title, full body). The prefix (instructions plus history, in the
  model's chat template) is sent once to a GPU server (`-ngl 99`), the slot is saved
  (`POST /slots/0?action=save`), and a CPU-only server (`-ngl 0 --device none`, same model file, quant and KV types)
  restores it (`?action=restore`) into system RAM and answers from there.
- **Appends.** The op keeps `history.txt` and the newest row id in the lane's folder; rows after it are rendered
  with `history(store, lane, upto)` and appended to the text. Because the server's prompt cache matches the
  longest common prefix, the next question evaluates only the appended rows and the question, not the history.
- **Answers and citations.** The reader is told to cite every fact as `key@hash`. `verify` checks each: the key
  exists, the hash starts the SHA-256 of one of its versions, the record still holds (a superseded one is flagged
  with the record that holds now), and the sentence citing it shares at least two words of four letters or more
  with the record. An answer stands when it has at least one citation and every one passes; otherwise the op
  answers with recall's result for the question, saying why.
- **runq.** The GPU read takes `--res gpu`; the CPU server takes `--res cpu --cores 16`.

## The eval

`cargo xtask lane-cache-eval` (`xtask/src/lane_cache_eval.rs`), on a read-only copy of the live store taken
2026-12-01 (a scratch copy, deleted after).

- **Lanes.** ATLAS-DISTRIBUTED (141 rows, 48,849 tokens of raw history by the bytes/4 rule, 60,182 by the reader's
  tokenizer), FIRE-LOOK (86 rows, 31,497 / 46,323), RUN-QUEUE (144 rows, 37,491 / 51,520).
- **Questions**, 36 a lane, 108 in all, built from the journal deterministically with known answers:
  `ruling` (a live decision's title; cite it), `trap` (a replaced handoff, or a ruling another ruling says it
  supersedes; cite the one that holds, and citing only the replaced one is a trap hit), `open` (is this question
  open or settled; cite it and say which), `fact` (which entry records this commit, measurement or review). Per lane:
  ATLAS-DISTRIBUTED 12 ruling, 10 trap, 8 open, 6 fact; FIRE-LOOK 9, 10, 3, 14; RUN-QUEUE 12, 10, 0, 14. A ruling's
  title is in the question, so this measures whether the material puts the right key in front of the reader, not
  paraphrase.
- **Reader.** One model for every arm, so the arms differ only in what they put in front of it: Qwen3-4B-Instruct
  Q4_K_M, greedy, 160 tokens. A and B ran on the GPU server; C's scored run used each lane's GPU-written cache
  restored into that same server; C's CPU run is a timed sample (below). The reader stands in for the Claude
  agent: the answers of a Claude subagent given the same material were not measured.
- **Material.** A: today's Binding block for the lane plus the top 5 query-recall hits for the question (key,
  title, 300 characters). B: the lane block plus the same recall hits. C: the lane's whole raw history.
- **Scoring.** Correct: the answer cites the expected key (and for `open`, says open or settled as the store has
  it). Citations are checked with `verify`. C's fallback column scores a withheld answer by whether recall's top 5
  hold the expected key. The open or settled reading is a word count in which six negated words, "not answered",
  "unanswered", "unresolved", "not resolved", "undecided" and "not decided", count as open; it is crude, and two answers that say "is settled" and add "no unresolved status" now tie
  and score wrong (one in A, one in B; first scoring pass: A 51, B 62, open 5 and 7 of 11).

### Accuracy

| arm | correct / 108 | ruling / 33 | trap / 30 | open / 11 | fact / 34 | trap hits | citations valid | answers passing the check |
|---|---|---|---|---|---|---|---|---|
| A, today | 50 (46%) | 12 | 1 | 4 | 33 | 0 | 50 / 71 (70%) | 48 |
| B, lane block | 61 (56%) | 19 | 3 | 6 | 33 | 1 | 58 / 79 (73%) | 56 |
| C, whole history (raw answer) | 29 (27%) | 0 | 0 | 0 | 29 | 0 | 15 / 36 (42%) | 15 |
| C, with the recall fallback | 79 (73%) | | | | | | | |

Paired on the same 108 questions (each scored 0 or 1; `--score` prints the pairs and an exact two-sided sign
test, McNemar's exact test, on the discordant ones): B right where A was wrong on 19, A right where B was wrong on 8,
both right on 42, neither on 39 (net +11, p = 0.052, not significant at 0.05). C right where A was wrong on 1, the
reverse on 22 (net -21, p below 0.0001). C's fallback row is recall's top 5 holding the key
when C's answer failed the check; it measures recall, not the cache, and an agent handed five pointers still has to
pick one.

Why C fails: given 46k to 60k tokens of raw history the 4B reader answers in prose; of its 108 answers 34 carry a
`key@hash`, 47 name a bare key (`journal:ATLAS-DISTRIBUTED:0095`, which `verify` cannot accept) and 29 name no key
at all, and on rulings and traps it never cited the expected key with a hash. The check did its job: no wrong answer passed.

Per-lane rows: the `--score` output, kept with the run logs.

### Arm C on the GPU and in RAM (0521)

| lane | tokens | GPU prefill | slot file | GPU-written cache restored on the CPU |
|---|---|---|---|---|
| ATLAS-DISTRIBUTED | 60,182 | 26.2 s (2,296 tok/s) | 4.72 GB, saved in 4.4 s | yes, 60,182 tokens in 5.2 s |
| FIRE-LOOK | 46,323 | 16.7 s (2,767 tok/s) | 3.63 GB, 3.3 s | not run |
| RUN-QUEUE | 51,520 | 20.1 s (2,562 tok/s) | 4.04 GB, 3.6 s | not run |

The clean handover works: a cache written by the CUDA build (`-ngl 99`) restores into a CPU-only server
(`-ngl 0 --device none`, same file, quant and `q8_0` KV) with every token, so the hybrid (`--no-kv-offload`) was
not needed and was not run. RAM for the CPU server holding the 60k-token lane: 9.2 GB working set (7.0 GB
private). GPU server: 9.2 GB of VRAM with a 64k context.

CPU answers: one timed trial (kept with the run logs), 160 tokens generated in 416 s after a
15-token prompt on the restored 60k-token cache (8 threads, contended), so minutes per answer. The planned
three-question sample per lane and the CPU-only prefill drift check were not run: the arm was dropped first
(journal:ATLAS-V03:0525), and the one sample started lost its connection after 408 s (lc-cpu-all.log).

Machine state: RTX 3090, i9-10980XE (18 cores), 64 GB; other agents' compiles and GPU work ran throughout, the CPU
server had 8 threads under a runq `cpu` take of 8 cores. All CPU timings are provisional.

## Cost per launch

Claude-side input tokens at bytes/4; launch rates from the lanes' own `launch` entries (gap to the previous launch
on the lane). Opus 5.5 prices per the prompt caching page: write 1.25x (5 min) or 2x (1 h), read 0.05x.

| lane | launches | next launch within 5 min / 1 h | A: Binding | B: block, as Claude Code places it (1x every launch) | B if cached, 5 min TTL | B if cached, 1 h TTL | share of launches that would have to hit the cache to tie A (5 min / 1 h) |
|---|---|---|---|---|---|---|---|
| ATLAS-DISTRIBUTED | 31 | 16% / 74% | 274 | 1,949 | 2,059 | 1,078 | 92% / 95% |
| FIRE-LOOK | 15 | 7% / 20% | 180 | 1,035 | 1,211 | 1,666 | 90% / 94% |
| RUN-QUEUE | 14 | 0% / 57% | 235 | 1,661 | 2,076 | 1,471 | 92% / 95% |

Units are base-input-token equivalents per launch. B adds its block to the launch (the Binding still comes at the
start), so B can never cost less than A. The last column is the most generous reading: it sets the block alone
against A's Binding and asks what share of launches would have to hit a cache whose breakpoint sat at the block's
end. Even then 90 to 95% of a lane's launches would have to be inside the TTL, and the lanes' real rates are 0 to 16% inside 5 minutes and 20
to 74% inside an hour. B's cache reads on real subagent launches were not measured (they need the subagent
transcripts, which this run may not read): owed, though the breakpoint rule above says they would be zero.

C costs no Claude input for the history; per question, the op returns either the checked answer (about 100 to 200
tokens, less than recall's top 5 at about 500) or, when the check fails, a one-line reason plus recall's answer
(about 30 tokens more than recall alone). At C's measured pass rate (15 of 108) the expected cost per question is
slightly above recall's, not below.

## Memory fidelity eval

`cargo xtask memory-eval` with a private copy of the eval config, the frozen question file and the frozen
2026-11-02 store snapshot, run at c6c52a89 (the branch head before arms B and C were dropped from the code; both
arms were off by default there, and the trimmed head's diff is the eval, this note and the changelog marker, so
the run was not repeated on it): (a) recall-check
misses 0 identifier, 0 phrase, 0 grammar, 0 memory drift; (b) 100 questions, 100/100 informed, 99/100 strict, facts
176/176, mean 657 tokens a question; (d), (f), (g) all facts kept. Its (c) work-queue check reports `default WRONG`:
the frozen store is from 2026-11-02, so today its `journal_status` default lists 30-day-stale question lines, which
the eval's parser reads as lanes; that is the clock, not this branch (this branch changes no `journal_status` or
recall code). With both arms off recall and hook output were byte-for-byte today's, and arm B changed only the
Agent launch's prompt, which this eval does not exercise, so it cannot have been strictly better on it. The log
is kept with the run logs.

## Verdicts against the 0517 bar

- **A (today).** The baseline. Stays.
- **B fails the cost bar.** Under Claude Code the lane block is never read from the cache across launches (no
  breakpoint ends at it), so every launch pays 1,035 to 1,949 more input tokens than today's 180 to 274; even with
  perfect caching it would need 90 to 95% of launches inside the TTL against the lanes' 0 to 74%. On accuracy it is
  ahead on the lane eval (61 against 50 of 108, 19 against 8 paired, p = 0.052, short of significance) and equal on
  the memory fidelity eval, which it does not touch, and builder outcomes were not measured, so "strictly better" is
  not shown either. The verdict rests on cost alone; the accuracy gain would not override it. Not shipped; the code was
  dropped. What would change the verdict: a client that lets atlas put the block
  in its own content block with `cache_control` (the Agent SDK or the API directly), and lanes that launch more often
  than every few minutes.
- **C fails the accuracy bar.** Its raw answers are right on 29 of 108 against A's 50, it misses every ruling and
  trap, and its citations check 42% of the time. The citation check and recall fallback keep it safe (no wrong answer
  passes) but then it is recall with extra latency. It is cheap on Claude tokens only when it passes. The 0521
  handover works and is fast on the GPU side (17 to 26 s for a lane, a 3.6 to 4.7 GB slot, restored in 3 to 5 s),
  but answering from a 50k-token cache on the CPU takes minutes per answer. Not shipped; the op was dropped. What would change it: a reader that cites in the required form (a larger
  model, or a constrained `key@hash` grammar), and a shorter cache (the lane block plus the history since it) that
  the CPU can answer from in seconds.

## What next

journal:ATLAS-V03:0525: find which parts of B's block carried its gain and fit them into the Binding at its
current size (RICHER-BINDING, 0526), beside arm D (recall alone, 0527) and arm E (a lane fact store, 0528).

## RICHER-BINDING: ablation, a size-neutral variant, arms D and E

Same 108 questions, same store copy, same reader (Qwen3-4B Q4_K_M on the GPU, greedy), 2026-12-01/02, machine
contended (other agents' compiles; numbers are the reader's, not timings, so contention does not move them).
`cargo xtask lane-cache-eval --arm a|b-PART|d|e` (`xtask/src/lane_arms.rs` rebuilds arm B by parts; three
scoring logs, kept outside the repo). "Bare" counts an answer that names the expected key
without a hash.

### Ablation of B (leave one part out, recall hits kept unless named)

All rows scored by the current `--score` (open or settled read with the six negated words); the paired columns are
its question-by-question output against A (right only in the arm / right only in A, exact two-sided sign test).

| arm | correct / 108 | paired vs A | p |
|---|---|---|---|
| A, today (rerun: identical to #459's 50) | 50 | | |
| B, rebuilt here (#459 measured 61) | 59 | 16 / 7 | 0.093 |
| B without the kind rule | 59 | 18 / 9 | 0.12 |
| B without the handoff (title and 1,200-character body) | 49 | 10 / 11 | 1.0 |
| B without the rulings list (up to 40) | 50 | 10 / 10 | 1.0 |
| B without the `replaces` tags | 60 | 20 / 10 | 0.099 |
| B without the open questions | 59 | 19 / 10 | 0.14 |
| B without the recall hits | 16 | 10 / 44 | below 0.0001 |

What carried B's gain: the long rulings list and the handoff. Neither fits in A's 180 to 274 tokens: the 40
rulings alone are about 1,000 to 1,500 tokens. The recall hits carry most of every arm's score.

### The variant: the handoff names what it replaces

Every arm missed almost all 30 trap questions ("What holds now on this: <an older handoff's title>?", whose
answer is the lane's newest handoff): the reader saw the newest handoff but nothing said it replaced the one asked
about. The variant tags the Binding's handoff line `[replaces handoff:L:NNN and N earlier]` and takes the tag's
room from the title, so the line is never longer than it was (a title that cannot keep 12 of its characters beside
the tag keeps the plain line). Shipped on by default (journal:ATLAS-V03:0548); `recall.richer_binding: false`
gives the Binding as it was, byte for byte. The 12-character floor came after these runs and does not move them:
on the eval lanes' store copy the three handoff lines keep 22, 16 and 40 title characters beside the tag, so each
Binding is the one measured (a 40-character floor would have dropped the tag on two lanes, FIRE-LOOK's among
them, which carried the trap gain). Measured Binding size: 274, 180, 235 tokens, the same as A to the byte rule.

| | ATLAS-DISTRIBUTED | FIRE-LOOK | RUN-QUEUE | total | traps |
|---|---|---|---|---|---|
| A | 12 | 20 | 18 | 50 | 1 |
| variant (tag adds its bytes, first try) | 11 | 24 | 19 | 54 | 6 |
| variant, size-neutral (shipped) | 13 | 24 | 17 | 54 | 5 |

The trap gain (+4) is the change; the rest moves by one either way, the reader's noise. Paired against A the
shipped variant is right only in it on 10 questions and only in A on 6 (exact two-sided sign test p = 0.45; the
first try 8 / 4, p = 0.39): the gain is real on traps, but the 108 questions cannot tell +4 from noise. Memory fidelity eval: see
the PR (the Binding is not exercised by it).

### Arm D, recall alone

`recall query=<question>` (and with `scope=<lane>`), through the tool server on the store copy, no Binding: 0 of
108 by the strict score, 26 bare. recall's query output names keys without a hash, so the reader cites bare keys;
even scored bare it is half of A, because a question's title words do not rank the entry it names first. About
495 tokens per question. Not a substitute for the Binding; per 0530 its misses are presentation (no hash) and
ranking (returned below others or not at all).

### Arm E, a lane fact store

`src/memory/facts.rs`: one record per topic, key `fact:<LANE>/<topic>`, kind `fact`, scope the lane; its text is
the current answer (the entry's first quote, else its title), `ref: key@hash` and `replaces: key@hash`; a later
entry on the topic writes a new version, so history is the record's versions. Written at journal write when the
entry's meta carries `fact: TOPIC`; nothing reads the records at a launch (experimental, readable with
`recall key=fact:LANE/TOPIC`). The backfill (`--backfill`, on a store copy: it refuses the configured store
without `--backfill-live`) keys handoffs as `handoff`
and each decision by its title's first words, a decision that supersedes or names an earlier one taking that
one's topic: 117 entries, 71 topics, 0 mismatches against the journal, about 1.3 s, no model. The launch carries
the key list cut to the Binding's own bytes; the reader picks up to two topics, gets their values, then answers
with the recall hits.

E scored 47, then 49 after the topics stopped starting with a ruling's author and date: below A. The reader picked no
topic for 32 of 108 questions, and a key list in place of the Binding loses the handoff and the open questions
(open 0 of 11 against A's 4; paired 9 / 10 against A). Price: the key list costs what the Binding costs; each lookup adds about 50 to 100
tokens. The live store was not written (0529).

### Verdicts against the 0517 bar

- **Variant: passes the lane eval at equal cost** (54 against 50, the same bytes; traps 5 against 1;
  paired 10 / 6, p = 0.45, so the total alone does not show it better). Builder outcomes are owed on real
  launches; the memory fidelity eval does not exercise the Binding.
- **D fails** accuracy (0 strict, 26 bare).
- **E fails** accuracy as built (49). What would change it: E beside the Binding rather than instead of it (that
  costs the key list), and topics a builder would ask by, which needs real builder questions, not titles.
- The aim of 108 (0530): the remaining misses are mostly rulings (the question names a ruling the Binding's six do
  not list, and the recall hits rank it low: a ranking miss, atlas's) and traps on lanes whose newest handoff the
  reader still does not tie to the old one (presentation). Classified per question in the next round.
