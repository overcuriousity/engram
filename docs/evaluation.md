# Evaluation

Ranking has knobs — fusion, the per-source cap, recency weight, reranking,
priming — and hand-testing cannot judge any of them, because the queries anyone
thinks to type reuse words they remember from the passage they are looking for.
A knob change either moves a number or it is a preference. The rule this
repository holds itself to:

> A default that changes ranking moves only against evidence, and the commit
> that moves it says what the evidence was.

There used to be an offline harness beside the runtime loop: a frozen export of
the base, replayed under `cargo test` with the numbers printed for a commit
message. It is gone. It opened nothing — `mark: false`, no confirmations, no
citations — so every artifact sat at its capture baseline, engagement was zero
across the corpus, and every knob that reads engagement returned the same
numbers at every rung. Priming is the clearest case, and priming is the knob
that ships on. A rule pointing at an instrument that is structurally blind to
the knob is worse than no rule, because it reads like a guarantee.

What is left is the runtime loop, and it is not blind: it replays the `Priming`
a real search recorded — activation, sitting and due — so it asks what a rung
would have done to a list somebody actually used. The trade is that its figures
are per base and private. There is no number comparable across months, and no
number to put in a commit message. Where a shipped default moves, the commit
says that, and says what stands in for a number: measured by the loop, per
base, revertible.

---

## 1. What is measured

Two numbers, over your own searches, both read off `/ui/insights`.

| Metric | Question it answers | Read it when |
|---|---|---|
| **recall@10** | Was the answer in the first ten results at all? | Changing what is *retrieved*: embeddings, fusion, the candidate pool, the per-source cap. |
| **MRR** | How far down was it? | Changing what is *ordered*: recency, pinning, reranking, priming. |

Both, never one. A change can lift recall and hurt MRR — a wider candidate pool
finds more and buries it deeper — and which of those matters is a judgement
about what a search page is for. `mrr` counts a miss as zero rather than
excluding it: a ranking that answers one query perfectly and fails nineteen must
not be able to report a perfect score.

---

## 2. Where the evidence comes from

Nothing here is fixtures. Under a result opened from the rail there is a bar —
*Was this what you were looking for? Yes · No · Not sure* — and on a rail that
matched nothing there is *Nothing here has it*, which records a gap. Every
judged pair comes from somebody pressing one of those. A long read does not
count as a *Yes*: what it measured was a pane left open, which is an abandoned
tab about as often as it is an answer. *Not sure* leaves the search pending. A
verdict is given at the moment of the search, against the list the search
actually gave, by the person who made it. Position bias remains: a person is
likelier to confirm what came first, so recall@10 and MRR read off these
verdicts lean slightly towards the ranker.

The idle pass replays those verdicts beside what use left behind: an excerpt
an answer actually drew on, and a result somebody opened. All three are the
same claim — this query was answered by that artifact — and a verdict that
confirms the very open it was given under is counted once. Only positive
evidence enters, and only under the live generation: evidence gathered while
a different embedding or chat model was configured belongs to another era and
stops counting.

Under `[learn] mode = "full"`, the default, that evidence feeds an idle pass
that adopts settings on its own. It walks the ladders in
`src/core/ranking.rs` — recency weight, per-source cap, candidate pool depth,
recency half-life, the priming lift, and the sitting flip above a non-zero lift
— one knob at a time, replays only stored query vectors through the live index,
and stops when anybody comes back. The reranker flip and the associative band
move beside it on their own rules, against different baselines, because their
promises are not comparable with a ladder row's.

What checks a move the base made is the probe anchor (`src/eval/rehearsed.rs`),
which replays the base's own probes under the candidate and the running
configuration and refuses one that loses; the lived watch
(`src/eval/lived.rs`), which reverts a generation whose observations get worse
than its parent's; and the verdict anchor (`src/eval/anchor.rs`), which
suspends adoption entirely when the base's own evidence stops agreeing with the
people using it. Three instruments, all inside the base, none of them frozen.

The decision model labels every recorded search too: each candidate still in
results is asked alone, *would this note help someone who searched for …?*, and
a yes at `answers_query`'s `act_at` (0.90 by default) makes it relevant. The
labels give a second recall@10 and MRR on Insights, *by the model*, with the
searches it found nothing relevant in counted as left out rather than scored.
Two figures say how far to trust them, both over the searches you judged a hit
whose expected note the model labelled: the **hit rate**, how often it called
your note relevant, and the **selectivity**, the mean share of a search's
candidates it called relevant. A model that says yes to everything has a
perfect hit rate and a selectivity of 1.0, which is why both are read. A label
never becomes your verdict. An unjudged search adds the note the model rates
highest to a sweep's pairs unless the labels are shown bad: over at least
`decide.label_overlap_min` (30) of your judged searches the hit rate is under
`decide.label_agree_min` (0.85) or the selectivity over `decide.label_select_max`
(0.30), or, with no verdict needed, the selectivity over the model's newest 200
labelled searches is over that maximum. Then the labels are shown and count for
nothing, and Insights says which. A new model or a new wording of
the question labels again from scratch.

### Trails

A trail is one query a note was confirmed to answer, kept on the note with the
query's vector. Search matches a new query against the trails and gives a
matching note a place in the list, whether or not its own wording was found:
at the shipped weight the best match lands fourth for a person trail and eighth
for a model trail, never first unless it already was, and it is never marked
past the cliff. The rail says *found before for a similar query*; the trail's
words are not shown, since another member may have typed them. A replay leaves out the trail made from the very query
it replays, so a pair gains from trails only through another query's.

A trail comes from a search judged a hit, an ask judged right, a decision
judged with the right answer known, the labeller's find in an unjudged search,
or a deep look's find. The first three are **person** trails; the last two are
**model** trails and count half. A model trail matches from the first day and
stops while the labels are shown bad. An open confirms a trail; the model can
only withdraw a model trail.

A trail goes after three misses over its matches: "nothing here" on a search it
lifted a note in, or, for a model trail, the labeller rating that note under
`answers_query`'s `ask_at` (0.60, a plain cut-off that nothing tunes). "Nothing here" also takes back the model
trail made from that same search. Undoing the verdict removes its pairing, and
a trail left with none is retired. A trail whose words a new embed model
refuses is retired. A model trail is deleted after
`feedback.retain_days` without a confirmation; a person trail stays. Deleting
captured searches deletes every trail.

### The deep look

While the base is quiet the decision model asks the labeller's question of
notes a search did not show. Sources, in order: open gaps of every kind
(including a weak decision not judged right), weak decisions judged right,
unjudged decisions for their second reading, and recorded searches the labeller
found nothing relevant in. Each gets one look per question version and model.

The pool is the source's stored vector replayed to 50, plus the notes linked to
the first five, less what was already asked about and what a search the
person called a gap had shown, cut to at most
`decide.deep_max` (24). Notes are asked alone; the look ends at the first one
at the labeller's line. A find makes a model trail and covers the gap by the
model; for a labelled search it is also a pair for the sweep. A person's
verdict is never changed. Looks take a quarter of the decision tick's remaining
budget and run only while the base is quiet. A note that is not in the first 50
of the replay and not linked from the first five cannot be found.

### Decide's bearing line

When no passage reaches the line, Decide weighs the closest `decide.weak_take`
(3) and marks the decision *from loose matches*; it is never settled. Only a
base with no passage at all answers *not held*. The line, `bears_min` to start,
moves a step of 0.02 when over `decide.tune_min` (30) judgements more than
`decide.undo_target` (0.05) say it is wrong in one direction and more say that
than the other. A weak decision judged right says it is too high; a held one
judged *nothing here* says it is too low. *Wrong* says nothing. A decision
nobody judged is read a second time while the base is quiet. A verdict
replaces the reading. The line stays between 0.20 and 0.80.

A grade is satisfied by anything that **superseded** the artifact it names.
Merging moves knowledge into a new artifact and search correctly returns that
one; scoring only the original would report a retrieval regression that is
really a bookkeeping change — exactly when it matters most.

---

## 3. The knobs

Every ranking setting comes from configuration. The ones on a ladder are moved
by the idle pass; the rest move by hand, on an argument the commit states.

| Knob | Where | What it moves | Watch |
|---|---|---|---|
| Recency weight *(ladder)* | `[vector] recency_weight` | How much age counts against a hit. `0.0` turns it off. Fused ranks sit between ~0.1 and 1.0, so the default breaks near-ties without overturning a clear match. | MRR |
| Recency half-life *(ladder)* | `[vector] recency_half_life_days` | Age at which a hit has lost half that boost. | MRR |
| Per-source cap *(ladder)* | `[vector] per_source_cap` | Chunks one document may contribute. Default 3; `0` lets one document fill the list. Raising it usually lifts recall and costs diversity. | recall@10 |
| Candidate pool *(ladder)* | `[vector] candidate_multiplier` | How many times the answer size retrieval fetches for the cap or the reranker to narrow. | recall@10 |
| Priming lift *(ladder)* | `[associate] prime_lift` | How many places an accessible hit may climb. `0` turns priming off; it ships at `1`. | MRR |
| Sitting priming *(ladder)* | `[sitting] prime` | Whether what this sitting has touched takes part in the lift. Shares `prime_lift`'s budget, so it does nothing at `0`. | MRR |
| Reranker *(own rule)* | `[infer.rerank]` present or absent | A cross-encoder over the candidate pool. Scored against the rank that was served. | MRR first, recall second |
| Associated band *(own rule)* | `[associate] spread_max` | How many linked artifacts hang under the list. Scored on what the band earned while serving. | neither; read the band's use |
| Trail weight *(ladder)* | `[trails] weight` | How much a matching trail counts in the order. `0` turns trails off; it ships at `0.5`. | MRR |
| Priming margin | `[associate] prime_margin` | How much more accessible a hit has to be before it climbs. On no ladder and measured by nothing. Change it on an argument, and say the argument. | nothing |
| Pinned boost | `[vector] pinned_boost` | Extra score for a `pinned` tag, so a decision you made beats the decay curve. Measured by nothing. | nothing |
| Embedding model and templates | `[infer.embed]` | The whole retrieval geometry. Needs `--reindex`. No runtime sweep can reach it; a change is an era, and the loop stops counting evidence from the one before. | nothing |
| Weak threshold | `[vector] weak_below` | Similarity under which a hit is labelled *loose*. Changes no order — it changes what the page claims, and what becomes an `unmatched` knowledge gap. | neither; read the page |

---

## 4. Tuning at runtime

The ranking tunes itself, and nothing else tunes it. Once the base has been
quiet for `evolve.idle_secs`, the idle pass replays the live generation's
evidence — every answer confirmed on the bar and every positive observation
use left behind, up to five hundred of each — under the neighbouring rungs of
every ladder, against the live index. It needs no export, no frozen corpus and
no re-embedding: every pair carries the vector its query was searched with, so
a whole ladder is seconds of vector reads. It reads and never records —
`Door::Judge`, `mark: false` — and it takes the background lane rather than
the interactive one, stopping between pairs the moment anybody comes back.

Its figures are a **replay**, not the page's. The Retrieval measure on
`/ui/insights` is recall@10 and MRR over the positions the searches actually
gave; a pass's are those searches run again, now, under each setting, through
a door that leaves priming out except where the search recorded it. Both are
honest and neither substitutes for the other.

Evidence is counted in **units**, not pairs: every pair with the same query —
trimmed, lowercased, whitespace collapsed — is one unit, answered by any of
its artifacts and ranked at the best of them. The same question asked four
times is one piece of evidence.

A candidate is adopted only when **an exact one-sided sign test over the units
it moved clears 0.05 divided by the number of candidates the pass scored,
neither aggregate is worse, and at least ten units were replayed**. The test
counts the units placed better and the units placed worse, drops the ties, and
asks how likely that many improvements are from a fair coin:
p = P(X ≥ improved | n = improved + worsened, ½), summed exactly. Dividing by
the number of candidates (Bonferroni) holds the chance that a whole pass adopts
noise at 0.05. Against a full grid of 21 candidates the line is 0.0024: nine
better and none worse clears it (0.0020), six and none (0.016) does not, and
two and none (0.25) clears nothing at any grid. The rerank flip is asked in
the same pass after the ladder proposed nothing, so it is one more comparison
of the same family and is held to 0.05 over the ladder's candidates plus one.
The associated band and the review threshold replay nothing and keep their
own rules. Ties keep the current values. What clears the gate is then
replayed on the base's own probes and refused if it loses there; what is
adopted is watched while it serves and reverted when it does not hold.

Taking a move back is deliberately easier and is not corrected: the watch's
replay of a generation's own observations under its parent, and
`jobs::retract` over one artifact's observations, still ask for two net
better and neither aggregate worse. An undo that was wrong costs a move the
next pass can make again.

Every pass is recorded in `eval_runs` with the settings that produced it and
the pairs that moved, quiet or not, and the generation it adopted or refused
names that row. That is the rule at the top of this file about never writing
a number without its configuration, made structural rather than asked for.
`config.toml` is never written: the file is the operator's starting point, and
`/ui/insights` says which generation is live.

### Against plain retrieval

`engram --replay-searches --user SUBJECT` asks what all of this earns. It
replays every search a person vouched for — a *Yes*, an open, an excerpt an
answer used; no model label and no probe — as units, under the current embed
model, with the stored vectors, through the same door the idle pass uses. The
arms: **plain** (hybrid retrieval and the reranker; recency, priming, the
sitting, trails and the band off; cap and pool depth as the file has them),
**full** (the live generation, primed with what each search recorded), and
**full** less one mechanism each. For every arm recall@10, MRR and where the
answers landed; for full against plain and against each one-off arm the units
placed better, worse and the same, with the exact two-sided sign test. Above
that, the recorded use by month: searches, the share that ended in an open or
a *Yes*, in a give-up, in a gap, the rank of the first open, and asks with the
share abstained. `--json` prints the same as JSON.

It opens both databases read-only and writes nothing anywhere. It replays on
today's corpus, trails and links rather than the ones each search saw, leaves
out the trail made from the replayed query as every replay does, does not
replay the associated band, and has few units: read the counts and the p.

What this does **not** cover: the embedding model and its templates — they
change the vector geometry rather than the order over it, and no runtime
replay can reach them — pinning, and the ask side. Those are measured by
nothing. Say so in a commit that moves one rather than implying a number that
was never taken.

---

## 5. What it cannot measure

Being clear about this matters more than the numbers, because the temptation is
to run *something* and call the question answered.

- **A run as a run.** The idle pass replays through `Door::Judge` with the
  `Priming` the original search recorded — activation, sitting and due —
  handed back by `Origin::primed_as`. Every search records what the sitting
  held whether or not `[sitting] prime` is on, which is what makes the flip
  measurable at all. What has no instrument is anything reading
  `Origin::session` that the recorded `Priming` does not carry — working
  memory, and the shape of a sequence of queries as a sequence.
- **Anything across months.** Every figure is a replay over one base's own
  searches under that base's own settings. Two bases are not comparable, and
  one base before and after a change of embedder is two eras the loop refuses
  to add up. A commit that moves a default carries no aggregate, because none
  can be taken.
- **The ask side.** Citation recall, abstention and faithfulness have no
  instrument since the harness went. The badge on an unsupported literal is a
  guard at the moment of answering, not a measurement over time.
- **Whether an artifact is any good.** Recall and MRR measure whether the
  right artifact was *found*, never whether it was worth finding.
- **A base too small to have an opinion.** Under ten units nothing is
  adopted, and against a full grid nothing on fewer than nine units moved the
  same way. The replay against plain retrieval prints its p beside every
  count for the same reason.

---

## 6. Where the pieces live

| Path | What |
|---|---|
| `src/eval/metrics.rs` | `recall_at` and `mrr`. |
| `src/eval/sweep.rs` | The pairs, their units, the sign test, the gates and the candidate chooser the idle pass replays with. See 4. |
| `src/eval/baseline.rs` | `--replay-searches`: recorded use, and the live ranking against plain retrieval. See 4. |
| `src/jobs/label.rs`, `src/store/search_labels.rs` | The model's relevance labels, their figures and whether a sweep may use them. See 2. |
| `src/core/ranking.rs` | The ladders the idle pass may walk, priming among them. |
| `src/eval/lived.rs` | What a generation earned while it was serving, against the one it replaced. No replay. |
| `src/eval/rehearsed.rs` | A candidate scored on the base's own probes. Refuses and reverts; never adopts. |
| `src/eval/anchor.rs` | Whether the self-generated evidence still agrees with human verdicts. Suspends the loop when it stops. |
| `src/store/generations.rs` | The named settings a base retrieves under, and what it adopted, reverted or refused. |
| `src/store/eval_runs.rs` | Every pass, with the settings that produced it and the pairs that moved. |
| `/ui/insights` | Where the base says which generation is live and what it adopted, reverted or refused. The Retrieval measure is not a stand-in for the measurement — it *is* recall@10 and MRR over the positions those searches actually gave. The pairs themselves come from the verdict bars under results and from use. |
