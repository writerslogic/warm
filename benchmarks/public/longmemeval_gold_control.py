# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy==2.2.6", "tiktoken==0.14.0", "openai==2.8.1", "tqdm==4.67.1", "backoff==2.2.1"]
# ///
"""Gold-evidence reader control for the LongMemEval-S 0.7.7 frozen k=10 run.

The wrong held-out answers from the evidence trace (`longmemeval_evidence_trace_v077/trace.json`) are
re-read by the same reader, prompt and judges with the annotated rounds supplied:

  frozen     the original top-10 rounds; every call must be a cache hit of the frozen run and the
             reader text must equal the committed hypothesis, or the script stops before spending.
  packed     context-loss questions only: the 10-round budget is kept and each missing evidence round
             replaces the lowest-ranked round that carries no evidence.
  gold_only  every target question: only the rounds that carry annotated evidence.

The prompt builder, request body, call cache and spend ledger are the bodies of
benchmarks/public/longmemeval_official_qa_500.py at e467e861 (pruned from main; the file used for the
run had sha256 d2f38c8b...). Run with `--dry-run` first: it builds and checks every prompt and prices
the run without an API call.

  uv run --no-project --script benchmarks/public/longmemeval_gold_control.py --dry-run --out OUT.json
"""

import argparse
import copy
import hashlib
import importlib.util
import json
import os
import threading
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import tiktoken

ROOT = Path(__file__).resolve().parents[2]
TRACE_DIR = ROOT / "benchmarks/results/longmemeval_evidence_trace_v077"
DOWNLOADS = Path.home() / ".cache/warm-bench/downloads"
SOURCE_SHA256 = "d6f21ea9d60a0d56f34a05b609c79c88a451d2ae03597821ea3d5a9678c3a442"
RANKINGS_SHA256 = "edba139e7086ec44ebaa393bd948cf6f1c84de10c1b64a9e87964d2e576fbe66"
EVALUATE_QA_SHA256 = "ecce9c4c79dc89d99534ac17b383a5cbb5b9f0c69ee98adaf0684742e3d95251"
STATE = Path(os.environ.get("LME_STATE", "/Volumes/A/.hms-lb/lme2/gold-control-20261129"))
# The 0.7.7 run's call cache, read only.
FROZEN_CACHE = Path(os.environ.get(
    "LME_FROZEN_CACHE", "/Volumes/A/.hms-lb/submissions-20261128/lme-077-evidence/lme-calls"))
CACHE = STATE / "calls"
LEDGER = STATE / "spend_ledger.json"
READER = "gpt-4o-2024-08-06"
JUDGES = {"gpt-4o": "gpt-4o-2024-08-06", "gpt-4o-mini": "gpt-4o-mini-2024-07-18"}
PRICES = {"gpt-4o-2024-08-06": (2.5e-6, 1.25e-6, 10e-6), "gpt-4o-mini-2024-07-18": (0.15e-6, 0.075e-6, 0.6e-6)}
TOPK = 10
GEN_LENGTH = 800
JUDGE_MAX_TOKENS = 10
MAX_RETRIEVAL_TOKENS = 128000 - GEN_LENGTH - 1000
TEMPLATE = ("I will give you several history chats between you and a user. Please answer the question based on the "
            "relevant chat history. Answer the question step by step: first extract all the relevant information, "
            "and then reason over the information to get the answer.\n\n\nHistory Chats:\n\n{}\n\nCurrent Date: {}\n"
            "Question: {}\nAnswer (step by step):")
LOCK = threading.Lock()
ENC = tiktoken.get_encoding("o200k_base")
SPEND = {"cap_usd": None}


def sha256(path: Path) -> str:
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def official_prompt(entry: dict, ranked: list[str], topk: int) -> str:
    """run_generation.prepare_prompt with flat-turn, json, cot=true, merge none, useronly false."""
    by_id, dates = {}, {}
    for date, sid, session in zip(entry["haystack_dates"], entry["haystack_session_ids"], entry["haystack_sessions"]):
        by_id[sid], dates[sid] = session, date
    chunks = []
    for corpus_id in ranked:
        converted = corpus_id.replace("noans_", "answer_")
        sid, turn = "_".join(converted.split("_")[:-1]), int(converted.split("_")[-1]) - 1
        if sid not in by_id or turn >= len(by_id[sid]):
            continue
        round_ = [by_id[sid][turn]]
        if turn + 1 < len(by_id[sid]):
            round_.append(by_id[sid][turn + 1])
        chunks.append((dates[sid], copy.deepcopy(round_)))
    chunks = chunks[:topk]
    for _, session in chunks:
        for turn in session:
            turn.pop("has_answer", None)
    chunks.sort(key=lambda chunk: chunk[0])
    history = ""
    for i, (date, session) in enumerate(chunks):
        history += "\n### Session {}:\nSession Date: {}\nSession Content:\n{}\n".format(
            i + 1, date, "\n" + json.dumps(session))
    tokens = ENC.encode(history, allowed_special={"<|endoftext|>"})
    if len(tokens) > MAX_RETRIEVAL_TOKENS:
        history = ENC.decode(tokens[:MAX_RETRIEVAL_TOKENS])
    if "has_answer" in history:
        raise ValueError("evidence label reached the reader input")
    return TEMPLATE.format(history, entry["question_date"], entry["question"])


def request_body(model: str, prompt: str, max_tokens: int) -> dict:
    return {"model": model, "messages": [{"role": "user", "content": prompt}], "n": 1,
            "temperature": 0, "max_tokens": max_tokens}


def cache_key(request: dict) -> str:
    return hashlib.sha256(json.dumps(request, sort_keys=True).encode()).hexdigest()


def cached(model: str, prompt: str, max_tokens: int, cache: Path = CACHE) -> dict | None:
    path = cache / f"{cache_key(request_body(model, prompt, max_tokens))}.json"
    return json.loads(path.read_text()) if path.exists() else None


def _ledger() -> dict:
    if LEDGER.exists():
        return json.loads(LEDGER.read_text())
    return {"schema_version": 1, "prices_usd_per_token": PRICES, "total_usd": 0.0, "calls": 0,
            "by_model_usd": {}, "by_run_usd": {}, "reserved_usd": {}}


def _write_ledger(ledger: dict) -> None:
    CACHE.mkdir(parents=True, exist_ok=True)
    LEDGER.write_text(json.dumps(ledger, indent=1, sort_keys=True) + "\n")


def _worst_case(model: str, prompt: str, max_tokens: int) -> float:
    price_in, _, price_out = PRICES[model]
    return (len(ENC.encode(prompt)) + 16) * price_in + max_tokens * price_out


def call(client, run: str, model: str, prompt: str, max_tokens: int) -> dict:
    """The frozen script's cached call. The cap is this run's own, counted from its ledger entry."""
    request = request_body(model, prompt, max_tokens)
    path = CACHE / f"{cache_key(request)}.json"
    if path.exists():
        return json.loads(path.read_text())
    price_in, price_cached, price_out = PRICES[model]
    reserve = _worst_case(model, prompt, max_tokens)
    with LOCK:
        ledger = _ledger()
        if ledger["by_run_usd"].get(run, 0.0) + ledger.setdefault("reserved_usd", {}).get(run, 0.0) + reserve \
                > SPEND["cap_usd"]:
            raise RuntimeError("spend cap reached")
        ledger["reserved_usd"][run] = ledger["reserved_usd"].get(run, 0.0) + reserve
        ledger["total_usd"] += reserve
        _write_ledger(ledger)
    cost = reserve
    try:
        for attempt in range(4):
            try:
                completion = client.chat.completions.create(**request)
                break
            except Exception:
                if attempt == 3:
                    raise
                threading.Event().wait(2 ** attempt * 5)
        usage = completion.usage
        hit = getattr(usage.prompt_tokens_details, "cached_tokens", 0) or 0
        cost = (usage.prompt_tokens - hit) * price_in + hit * price_cached + usage.completion_tokens * price_out
        out = {"text": completion.choices[0].message.content.strip(), "model": completion.model,
               "prompt_tokens": usage.prompt_tokens, "cached_tokens": hit,
               "completion_tokens": usage.completion_tokens, "cost_usd": cost}
    finally:
        with LOCK:
            ledger = _ledger()
            ledger["reserved_usd"][run] -= reserve
            ledger["total_usd"] += cost - reserve
            ledger["calls"] += 1
            ledger["by_model_usd"][model] = ledger["by_model_usd"].get(model, 0.0) + cost
            ledger["by_run_usd"][run] = ledger["by_run_usd"].get(run, 0.0) + cost
            _write_ledger(ledger)
    path.write_text(json.dumps(out))
    return out


def load_judge_prompt(path: Path):
    if sha256(path) != EVALUATE_QA_SHA256:
        raise SystemExit("evaluate_qa.py differs from the pinned official file")
    spec = importlib.util.spec_from_file_location("lme_evaluate_qa", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.get_anscheck_prompt


def round_id(sid: str, i: int, role: str) -> str:
    """The ranked id of the round that delivers turn i: a user turn starts it, an assistant turn ends it."""
    return f"{sid}_{i + 1 if role == 'user' else i}"


def evidence(entry: dict) -> tuple[list[tuple[str, int]], list[str]]:
    turns, rounds = [], []
    for sid, session in zip(entry["haystack_session_ids"], entry["haystack_sessions"]):
        for i, turn in enumerate(session):
            if turn.get("has_answer"):
                turns.append((sid, i))
                rid = round_id(sid, i, turn["role"])
                if rid not in rounds:
                    rounds.append(rid)
    return turns, rounds


def delivered(ids: list[str]) -> set[tuple[str, int]]:
    out = set()
    for corpus_id in ids:
        sid, _, num = corpus_id.replace("noans_", "answer_").rpartition("_")
        out.update({(sid, int(num) - 1), (sid, int(num))})
    return out


def resolvable(entry: dict, ranked: list[str]) -> list[str]:
    """The ids official_prompt keeps, in rank order (it skips ids outside the haystack)."""
    sizes = dict(zip(entry["haystack_session_ids"], map(len, entry["haystack_sessions"])))
    keep = []
    for corpus_id in ranked:
        sid, _, num = corpus_id.replace("noans_", "answer_").rpartition("_")
        if sid in sizes and 1 <= int(num) <= sizes[sid]:
            keep.append(corpus_id)
    return keep


def packed(entry: dict, ranked: list[str]) -> list[str]:
    turns, gold = evidence(entry)
    ctx = resolvable(entry, ranked)[:TOPK]
    lost = set(turns) - delivered(ctx)
    missing = [r for r in gold if delivered([r]) & lost]
    carriers = [c for c in ctx if delivered([c]) & set(turns)]
    free = [c for c in ctx if c not in carriers]
    if len(missing) > len(free):
        raise SystemExit(f"{entry['question_id']}: {len(missing)} missing rounds, {len(free)} free slots")
    drop = set(free[len(free) - len(missing):]) if missing else set()
    out = [c for c in ctx if c not in drop] + missing
    if len(out) != len(ctx) or not set(turns) <= delivered(out):
        raise SystemExit(f"{entry['question_id']}: packing did not deliver every evidence turn")
    return out


def check_prompt(entry: dict, prompt: str, turns: list[tuple[str, int]]) -> None:
    sessions = dict(zip(entry["haystack_session_ids"], entry["haystack_sessions"]))
    for sid, i in turns:
        text = json.dumps(sessions[sid][i]["content"])[1:-1]
        if text not in prompt:
            raise SystemExit(f"{entry['question_id']}: evidence turn {sid}[{i}] is not in the prompt")
    history = prompt.split("History Chats:\n\n", 1)[1].rsplit("\n\nCurrent Date:", 1)[0]
    if len(ENC.encode(history, allowed_special={"<|endoftext|>"})) >= MAX_RETRIEVAL_TOKENS:
        raise SystemExit(f"{entry['question_id']}: history reached the truncation limit")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--data", type=Path, default=DOWNLOADS / "longmemeval_s_cleaned.json")
    p.add_argument("--evaluate-qa", type=Path, default=DOWNLOADS / "longmemeval_evaluate_qa_9e0b455f4ef0.py")
    p.add_argument("--rankings", type=Path, default=TRACE_DIR / "lme500.rankings.json")
    p.add_argument("--rows", type=Path, default=ROOT / "benchmarks/results/longmemeval_500_official_v077.json")
    p.add_argument("--trace", type=Path, default=TRACE_DIR / "trace.json")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--dry-run", action="store_true", help="build, check and price every prompt; no API call")
    p.add_argument("--cap-usd", type=float, default=3.0, help="spend cap for this run's ledger entry")
    p.add_argument("--workers", type=int, default=8)
    args = p.parse_args()
    SPEND["cap_usd"] = args.cap_usd
    if sha256(args.data) != SOURCE_SHA256 or sha256(args.rankings) != RANKINGS_SHA256:
        raise SystemExit("dataset or rankings differ from the pinned files")
    entries = {e["question_id"]: e for e in json.loads(args.data.read_text())}
    ranked = json.loads(args.rankings.read_text())
    frozen = {r["qid"]: r for r in json.loads(args.rows.read_text())["rows"]}
    trace = {r["qid"]: r for r in json.loads(args.trace.read_text())["rows"]}
    targets = sorted(q for q, r in trace.items() if r["split"] == "heldout" and not r["correct"]
                     and r["stage"] in ("context_missing", "reader_wrong"))
    stages = {s: sum(trace[q]["stage"] == s for q in targets) for s in ("context_missing", "reader_wrong")}
    if stages != {"context_missing": 23, "reader_wrong": 32}:
        raise SystemExit(f"target set differs from the trace README: {stages}")
    judge_prompt = load_judge_prompt(args.evaluate_qa)

    def judge_input(entry, text):
        return judge_prompt(entry["question_type"], entry["question"], entry["answer"], text,
                            abstention="_abs" in entry["question_id"])

    # Arm prompts, each checked before any spend.
    arms = {"frozen": {}, "packed": {}, "gold_only": {}}
    for q in targets:
        e = entries[q]
        turns, gold = evidence(e)
        arms["frozen"][q] = official_prompt(e, ranked[q], TOPK)
        if trace[q]["stage"] == "context_missing":
            arms["packed"][q] = official_prompt(e, packed(e, ranked[q]), TOPK)
            check_prompt(e, arms["packed"][q], turns)
        else:
            check_prompt(e, arms["frozen"][q], turns)
        arms["gold_only"][q] = official_prompt(e, gold, len(gold))
        check_prompt(e, arms["gold_only"][q], turns)

    # The frozen arm must reproduce the committed run from the call cache.
    for q, prompt in arms["frozen"].items():
        hit = cached(READER, prompt, GEN_LENGTH, FROZEN_CACHE)
        if hit is None or hit["text"] != frozen[q]["hypothesis"]:
            raise SystemExit(f"{q}: frozen prompt is not a cache hit of the committed hypothesis")
        for j, model in JUDGES.items():
            verdict = cached(model, judge_input(entries[q], hit["text"]), JUDGE_MAX_TOKENS, FROZEN_CACHE)
            if verdict is None or ("yes" in verdict["text"].lower()) != frozen[q]["judges"][j]["correct"]:
                raise SystemExit(f"{q}: frozen {j} verdict is not a cache hit of the committed verdict")

    arms["frozen_repeat"] = dict(arms["frozen"])
    pending = [(arm, q) for arm in ("frozen_repeat", "packed", "gold_only") for q in arms[arm]
               if cached(READER, arms[arm][q], GEN_LENGTH) is None]
    reader_tokens = {arm: sum(len(ENC.encode(p)) for p in arms[arm].values()) for arm in arms}
    worst = sum(_worst_case(READER, arms[a][q], GEN_LENGTH) for a, q in pending)
    worst += len(pending) * sum(PRICES[m][0] * 1200 + PRICES[m][2] * JUDGE_MAX_TOKENS for m in JUDGES.values())
    plan = {"targets": len(targets), "stages": stages, "prompts": {a: len(v) for a, v in arms.items()},
            "reader_input_tokens": reader_tokens, "uncached_reader_calls": len(pending),
            "worst_case_usd": round(worst, 2), "cap_usd": args.cap_usd,
            "frozen_arm": "all reader and judge calls are cache hits matching the committed rows"}
    print(json.dumps(plan, indent=1), flush=True)
    if args.dry_run:
        args.out.write_text(json.dumps({"dry_run": True, "plan": plan}, indent=1) + "\n")
        return
    if worst > args.cap_usd:
        raise SystemExit("worst-case spend exceeds --cap-usd")
    from openai import OpenAI

    client, run = OpenAI(), "lme500-gold-control:gpt-4o-2024-08-06"
    rows = {q: {"qid": q, "qtype": entries[q]["question_type"], "stage": trace[q]["stage"],
                "n_evidence_turns": trace[q]["n_evidence"], "arms": {}} for q in targets}

    def run_one(item):
        arm, q = item
        if arm == "frozen":
            hyp = cached(READER, arms[arm][q], GEN_LENGTH, FROZEN_CACHE)
            verdicts = {j: cached(m, judge_input(entries[q], hyp["text"]), JUDGE_MAX_TOKENS, FROZEN_CACHE)
                        for j, m in JUDGES.items()}
        else:
            hyp = call(client, run, READER, arms[arm][q], GEN_LENGTH)
            verdicts = {j: call(client, run, m, judge_input(entries[q], hyp["text"]), JUDGE_MAX_TOKENS)
                        for j, m in JUDGES.items()}
        return arm, q, {"reader_prompt_tokens": len(ENC.encode(arms[arm][q])), "hypothesis": hyp["text"],
                        "reader_model": hyp["model"],
                        "judges": {j: {"model": v["model"], "reply": v["text"], "correct": "yes" in v["text"].lower()}
                                   for j, v in verdicts.items()}}

    with ThreadPoolExecutor(args.workers) as pool:
        for arm, q, row in pool.map(run_one, [(a, q) for a in arms for q in arms[a]]):
            rows[q]["arms"][arm] = row

    def tally(arm, stage):
        sel = [r for r in rows.values() if r["stage"] == stage and arm in r["arms"]]
        return {"n": len(sel), **{f"correct_{j}": sum(r["arms"][arm]["judges"][j]["correct"] for r in sel)
                                  for j in JUDGES}}

    ledger = _ledger()
    out = {"schema_version": "1",
           "inputs": {"data_sha256": SOURCE_SHA256, "rankings_sha256": RANKINGS_SHA256,
                      "rows_sha256": sha256(args.rows), "trace_sha256": sha256(args.trace),
                      "evaluate_qa_sha256": EVALUATE_QA_SHA256, "reader": READER, "topk": TOPK,
                      "temperature": 0, "samples_per_question": 1},
           "definitions": {"frozen": "the committed run's prompt, answer and verdicts, read from its call cache",
                           "frozen_repeat": "a second reader sample of the frozen prompt, judged again; temperature "
                                            "0 is not deterministic, so this is the resampling baseline",
                           "packed": "10 rounds; each missing evidence round replaces the lowest-ranked round "
                                     "that carries no evidence (context-loss questions only)",
                           "gold_only": "only the rounds that carry annotated evidence",
                           "targets": "held-out questions judged wrong by gpt-4o whose first loss is the context "
                                      "(23) or the reader (32)"},
           "summary": {arm: {s: tally(arm, s) for s in stages} for arm in arms},
           "spend_usd": round(ledger["by_run_usd"].get(run, 0.0), 4),
           "reader_snapshots_observed": sorted({a["reader_model"] for r in rows.values()
                                                for a in r["arms"].values()}),
           "rows": [rows[q] for q in targets]}
    args.out.write_text(json.dumps(out, indent=1) + "\n")
    print(json.dumps({"summary": out["summary"], "spend_usd": out["spend_usd"]}, indent=1))


if __name__ == "__main__":
    main()
