# Public evidence API confirmation

The supported Python pipeline recovered a late exact link and fixed the unchanged
reader's answer in a persisted store. Across two fresh 320-query families it did
not improve complete evidence or exact answers reliably. Both families missed the
25% relative complete-evidence failure reduction and five-point answer gates.
[Native mechanism tests](API_FOLLOW_UP.md)

| Endpoint | Family | Strongest frozen control | Public API | Gained / lost | Paired 95% interval |
|---|---|---:|---:|---:|---:|
| Complete evidence | HotpotQA | 222/320 | 223/320 | 2 / 1 | −0.63 to +1.25 pp |
| Complete evidence | 2WikiMultiHopQA | 231/320 | 230/320 | 3 / 4 | −1.88 to +1.25 pp |
| Exact answer | HotpotQA | 140/320 | 138/320 | 4 / 6 | −2.50 to +1.25 pp |
| Exact answer | 2WikiMultiHopQA | 79/320 | 79/320 | 1 / 1 | −0.94 to +0.94 pp |

Complete-set failures changed from 98 to 97 and from 89 to 90, relative
reductions of +1.02% and −1.12%. Answer accuracy changed by −0.63 and 0.00
points. All supporting-title-cluster intervals also cross zero. The strongest
controls were `joint_text_split` for evidence and for 2Wiki answers, and
`independent` for HotpotQA answers. The exact records contain each arm's
ordered case bitsets and intervals.
[HotpotQA paired results](api-confirmation-hotpot.json) ·
[2Wiki paired results](api-confirmation-wiki.json)

## Failure stages and ablations

| Family | Complete after 12 reads | Complete in six delivery candidates | Complete delivered | Annotated excerpts fit |
|---|---:|---:|---:|---:|
| HotpotQA | 286 | 264 | 223 | 320 |
| 2WikiMultiHopQA | 292 | 278 | 230 | 320 |

The largest loss followed the six-source cut. It accounted for 41 and 48
queries where the delivery candidates contained the required documents but
the delivered spans were incomplete. The annotation-based budget check measures
headroom only. Diagnosing reader headroom separately on development data gave
163 and 134 exact answers with annotated excerpts, against 139 and 101 on
retrieved contexts. [Development diagnostics](API_FOLLOW_UP.md)

Turning off indexed title lookup changed complete delivery from 223 to 186
and 230 to 193. Exact answers changed from 138 to 123 and 79 to 83. Using
independent selection with the same acquisition changed complete delivery to
216 and 162 and exact answers to 138 and 67. All cases were scored, including
five of 59 HotpotQA and three of 43 2Wiki early link closures whose six-source
pools omitted required support. The original two-title shortcut lacked required
support on 11 of 56 and 56 of 126 routed queries. The static cohorts include
ordinary and multihop comparisons, ambiguous titles and negative answers.
Time-bounded observations, updates and deletions were tested separately through
the native contract. [Native contract tests](../../../tests/python/test_evidence_selection.py)

## Frozen inputs and costs

The scored partitions excluded previously scored IDs and normalized questions.
Their retained source stores contained 6,308 and 4,185 documents. Two
supporting titles overlap across the families, and 30 and 45 titles overlap
earlier cohorts. An independent review covered selection of cases, lookup
parity and hidden inputs. Input verification checked every retained document
and both compressed lookup indexes. A separate diagnostic regenerated 24
document vectors per family with the pinned Granite pack and checked the stored
vectors. Labels were joined after retrieval. The scoped API update followed the
comparison freeze. Its unscoped evidence, routes and acquisition charges match
the frozen wheel on all 640 previously scored replay cases.

Every arm shared the 256-token o200k budget, 12 source reads, six delivery
candidates, five searches and 64 ranked candidates. The public arms shared one
live query embedding per question. The public API averaged 231.0 and 224.1
delivered tokens, with maxima of 256, 12 reads and four searches in each family.
Observed p95 query embedding, retrieval and assembly times were respectively
53.85, 10.26 and 5.73 ms on HotpotQA and 49.15, 8.68 and 13.49 ms on 2Wiki.
The host was shared during scoring. The isolated 59.38 and 37.63 ms original
p95 reference and the +5 ms, +32 MiB RSS and +1 MiB storage margins remain
the resource gate.

The same CPU FLAN-T5-small checkpoint and greedy 32-token decoding scored
all 20 arms. Inference took 820.0 and 781.8 seconds for 2,867 and 2,827 distinct
inputs respectively. These costs are measured separately from acquisition and
assembly. No paid inference was used.

## Reproduce

For the frozen local wheel, prepared stores and offline models, run the saved
command below. It verifies the input and code hashes and writes a fresh result
directory. Both original `comparison.json` files record `passed: false`.
Preserve both case sets as previously adjudicated data for any future candidate.

```sh
bash "$HOME/.cache/warm-bench/production-20261202/run-public-api-v1.sh"
```

[Pinned corpus and model preparation](REPRODUCE.md) ·
[Original gates](PROTOCOL.md) ·
[Raw pair and reader checksums](/home/davidcondrey/.cache/warm-bench/production-20261202/public-api-v1-confirmation/SHA256SUMS)
