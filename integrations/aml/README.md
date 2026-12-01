# WARM adapter for the Agent Memory Leaderboard (AML)

HTTP Add/Search service over the in-process WARM engine (`warm-python`). Standard library
server, one WARM store per `user_id` (hard isolation), synchronous persistence.
Spec checked 2026-11-25 against agentmemoryleaderboard.ai (docs, api-guide, rules) and
github.com/AML-memory/agent-memory-leaderboard. Cycle 3 is not announced; recheck before submitting.

```sh
uv run python warm_aml_adapter.py --data ./aml-data --port 8080   # AML_MEMORY_KEY sets the key
uv run pytest                                                       # offline tests, no network
```

## Platform contract (Textual track)

- Participant hosts public HTTPS Add/Search (no loopback/private targets, no creds in URL). The platform does not deploy systems. Unauthenticated GET health check, any 2xx. Auth: `Authorization: Token|Bearer` or `X-Api-Key`. Requests may run 30 minutes.
- Add POST: `request_id, messages[{role, content, timestamp?(unix ms)}], user_id, session_id`. Reply 200 `{success:true, request_id, user_id, session_id}` only once searchable. Retries reuse `request_id` (up to 32); Add must be idempotent. Chunks: 20 messages or 2,000 words, whichever first.
- Search POST: `query, options?(multiple choice), user_id, top_k` (100 in formal runs; Coding allows up to 1,000). Reply `{data:[{id, content, score?, created_at?}]}`, ranked, never more than `top_k`, `[]` when empty. Evidence only; no generated answers.
- Platform answers and judges with locked components; answer model is unnamed; input budget 117,760 tokens, overflow trimmed from the end of the ranking. Streaming tasks interleave Add and Search; multiple-choice questions carry `options`.
- Flow: submit endpoints and fixed commit, get an Eval Key, Smoke (1/hour, max 30 per track, private), Full (max 2 per key per track, second 30 days after the first completes), review, public.
- Integrity: all samples stay in the denominator; no cross-user retrieval, hard-coding, benchmark-sample identification, prompt injection; disclose reused code; delete evaluation data within 30 days.
- Cycle 2 dates (UTC+8): opened Sep 20, materials Oct 31, formal evaluation closed Nov 4, results Nov 19. Prize pool (US$22,000 in English text, RMB 150,000 in Chinese text) is open-source division only.

## Model rules

- Open-source Methods: embeddings must be `text-embedding-v4`; LLM components must be `gpt-4o-mini`, including during Add; rerankers unrestricted. Commercial Products: no restrictions.
- Default mode here is lexical BM25 with no embeddings and no LLM, so neither rule is exercised. `--local-embed` adds WARM's local embedder and is NOT permitted in the open-source division. Whether a no-embedding system qualifies there is unconfirmed.

## Design

Each Add chunk becomes one WARM document (id = `request_id`, text = `[ISO time] role: content` lines, `created_at` metadata from the first timestamp). Replaying a `request_id` replaces it. Search runs `search_documents` with `k = top_k` and returns chunk text, de-duplicated and capped. Stores live under `--data/<sha256(user_id)[:32]>`; at most 64 stay open (WARM allows one writer per store directory).

## Offline test result

`tests/stub_platform.py` replays the documented flow (chunking, Add echo check, Search, isolation probe, stub answer and judge) against the server on localhost. 12 pytest cases pass: end to end with cross-user isolation, auth, `top_k` limit-1/limit/limit+1, empty result, idempotent retry, malformed Add, restart persistence. The real AML answer/judge prompts live in the framework repo's `data/*/pipeline.py`; they were read, not executed (they need a paid LLM).

## Other tracks

- Coding (CAMBench Coding: 150 tasks, `relevant` and `noisy`, 300 units): Add receives repository or session trajectories (preserved, not chunked); the agent calls Search repeatedly with `top_k` up to 1,000. Needs trajectory-aware rendering (tool calls, diffs, file paths) and a code-token tokenizer for BM25; not implemented.
- Multimodal (ATM-Bench, Mem-Gallery): `content` is an ordered `text`/`image_url` array with inline Base64 JPEG/PNG/WebP (10 MiB per image, 30 MiB per request); Search may return image-text parts. This adapter keeps only the text parts; it needs a captioning/embedding path for images and accurate media-type declaration.

## Scored run needs

- Textual datasets (public names: BEAM, PersonaMem-v2, LoCoMo-refined, LongMemEval-S; the platform may add others; sizes are not published). Public sizes for orientation, not AML's counts: LongMemEval-S about 500 questions with roughly 115k-token histories (about 57M tokens ingested); LoCoMo about 2,000 questions over 10 conversations.
- Participant LLM calls with the lexical default: none. Platform pays answer and judge (about one answer call and one judge call per question).
- With `text-embedding-v4` for the open-source division: embedding cost scales with ingested tokens (tens of millions at LongMemEval scale); price not verified here, on the order of single-digit dollars.
- Wall time: ingest is local and CPU-bound; measure on a full-size LongMemEval-S history before a Smoke run. Needs a stable public HTTPS host that stays up until queued jobs finish (about two days after the deadline).
