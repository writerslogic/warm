# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Offline stand-in for the AML Textual flow: chunk, Add, Search, answer, judge.

Answer and judge are deterministic stubs (no LLM, no network). Add chunking
follows the documented rule: 20 messages or 2,000 words, whichever comes first.
"""
from __future__ import annotations

import httpx

SAMPLES = [
    {"user": "eval:t:conv-0", "session": "eval:t:s0", "t0": 1704067200000,
     "turns": ["I adopted a greyhound named Biscuit in March.", "My sister Marta lives in Lisbon.",
               "The harbor opens at six in the morning."] + [f"filler chatter number {i} about nothing" for i in range(25)],
     "qa": [("What is the name of the greyhound?", "Biscuit"), ("Where does Marta live?", "Lisbon")]},
    {"user": "eval:t:conv-1", "session": "eval:t:s1", "t0": 1704067200000,
     "turns": ["My sister Ines lives in Porto.", "I drive a green Fiat."],
     "qa": [("Where does Marta live?", None), ("Where does Ines live?", "Porto")]},
]


def chunk(msgs, max_msgs=20, max_words=2000):
    cur, words = [], 0
    for m in msgs:
        w = len(m["content"].split())
        if cur and (len(cur) >= max_msgs or words + w > max_words):
            yield cur
            cur, words = [], 0
        cur.append(m)
        words += w
    if cur:
        yield cur


def run(base: str, key: str | None = None, top_k: int = 100) -> dict:
    c = httpx.Client(base_url=base, headers={"X-Api-Key": key} if key else {}, timeout=60)
    assert c.get("/health").status_code == 200
    for s in SAMPLES:
        msgs = [{"role": "user", "timestamp": s["t0"] + i * 1000, "content": t} for i, t in enumerate(s["turns"])]
        for n, part in enumerate(chunk(msgs)):
            body = {"request_id": f"{s['user']}:chunk-{n}", "messages": part, "user_id": s["user"], "session_id": s["session"]}
            r = c.post("/add", json=body)
            r.raise_for_status()
            j = r.json()
            assert j["success"] is True and all(j[k] == body[k] for k in ("request_id", "user_id", "session_id"))
    correct = total = 0
    for s in SAMPLES:
        for q, gold in s["qa"]:
            r = c.post("/search", json={"query": q, "user_id": s["user"], "top_k": top_k})
            r.raise_for_status()
            data = r.json()["data"]
            assert len(data) <= top_k and all(d["id"] and d["content"] for d in data)
            context = "\n".join(d["content"] for d in data)
            if gold is None:  # isolation probe: another user's fact must be absent
                assert "Lisbon" not in context
                continue
            total += 1
            correct += gold.lower() in context.lower()  # stub answer+judge: gold is in the evidence
    return {"correct": correct, "total": total}
