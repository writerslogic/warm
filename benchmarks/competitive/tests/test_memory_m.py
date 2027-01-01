# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import hashlib
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from warmbench import runner, textdata  # noqa: E402


def test_memory_m_is_an_explicit_release_corpus(tmp_path, monkeypatch):
    monkeypatch.setattr(textdata, "DATA", tmp_path)
    monkeypatch.setattr(textdata, "CACHE", tmp_path)
    turn = [{"role": "user", "content": "Meet at the café."}]
    rows = [
        {"question_id": "q1", "question": "Where?", "answer_session_ids": ["a", "b"],
         "haystack_session_ids": ["a", "b"], "haystack_sessions": [turn, [{"role": "assistant", "content": "At noon."}]]},
        {"question_id": "q2", "question": "With whom?", "answer_session_ids": ["c"],
         "haystack_session_ids": ["a", "c"], "haystack_sessions": [turn, [{"role": "user", "content": "With Lee."}]]},
        {"question_id": "q3_abs", "answer_session_ids": ["d"]},
        {"question_id": "q4", "answer_session_ids": []},
    ]
    raw = tmp_path / "sample.json"
    raw.write_text(json.dumps(rows, ensure_ascii=False), encoding="utf-8")
    monkeypatch.setattr(textdata, "LME_M_SHA256", hashlib.sha256(raw.read_bytes()).hexdigest(), raising=False)
    requests = []

    def fetch(url, dest):
        requests.append((url, dest))
        return raw

    monkeypatch.setattr(textdata, "_fetch", fetch)
    folder = textdata.load("memory-m")
    assert textdata.load("memory-m") == folder
    assert requests == [(textdata.LME_M_URL, tmp_path / "downloads" / "longmemeval_m_cleaned.json")]
    assert all("memory-m" not in suite["text"] for suite in runner.SUITES.values())
    data = json.loads((folder / "input.json").read_text())
    assert [(d["id"], d["text"]) for d in data["documents"]] == [
        ("a", "user: Meet at the café."), ("b", "assistant: At noon."), ("c", "user: With Lee.")]
    assert [q["id"] for q in data["queries"]] == ["q1", "q2"]
    assert json.loads((folder / "qrels.json").read_text()) == {"q1": {"a": 1, "b": 1}, "q2": {"c": 1}}
    meta = json.loads((folder / "meta.json").read_text())
    assert (meta["documents"], meta["queries"], meta["source"]) == (3, 2, textdata.LME_M_URL)


def test_memory_m_counts_speaker_labels_toward_the_session_limit(tmp_path, monkeypatch):
    # Only the order of the final two content words differs between sessions.
    prefix = "pad " * 3998
    row = {"question_id": "q", "question": "Which colour?", "answer_session_ids": ["a", "b"],
           "haystack_session_ids": ["a", "b"],
           "haystack_sessions": [[{"role": "user", "content": prefix + tail}]
                                 for tail in ("cobalt pad", "pad cobalt")]}
    raw = tmp_path / "sample.json"
    raw.write_text(json.dumps([row]))
    monkeypatch.setattr(textdata, "DATA", tmp_path)
    monkeypatch.setattr(textdata, "_fetch", lambda *_: raw)
    monkeypatch.setattr(textdata, "LME_M_SHA256", hashlib.sha256(raw.read_bytes()).hexdigest())

    folder = textdata.load("memory-m")
    docs = json.loads((folder / "input.json").read_text())["documents"]
    assert {d["id"]: d["text"] for d in docs} == {
        "a": "user: " + prefix + "cobalt", "b": "user: " + prefix + "pad"}
    assert json.loads((folder / "qrels.json").read_text()) == {"q": {"a": 1, "b": 1}}


def test_memory_m_refuses_a_changed_download(tmp_path, monkeypatch):
    raw = tmp_path / "incomplete"
    raw.write_text("[]")
    monkeypatch.setattr(textdata, "DATA", tmp_path)
    monkeypatch.setattr(textdata, "_fetch", lambda *_: raw)
    with pytest.raises(ValueError, match="sha256"):
        textdata.load("memory-m")
    assert not list(tmp_path.rglob("input.json"))


def test_question_stream_handles_split_strings_and_separators(tmp_path):
    raw = tmp_path / "questions.json"
    rows = [{"note": "雪 \"], ["}, {"notes": ["\n", {"x": 1}]}]
    raw.write_text(json.dumps(rows, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    for size in (1, 5, 64):
        assert list(textdata._questions(raw, size)) == rows


def test_incomplete_history_never_publishes_the_corpus(tmp_path, monkeypatch):
    raw = tmp_path / "sample.json"
    raw.write_text('[{"question_id":"q","answer_session_ids":[]}, {"question_id":')
    monkeypatch.setattr(textdata, "DATA", tmp_path)
    monkeypatch.setattr(textdata, "_fetch", lambda *_: raw)
    monkeypatch.setattr(textdata, "LME_M_SHA256", hashlib.sha256(raw.read_bytes()).hexdigest())
    with pytest.raises(ValueError, match="question array"):
        textdata.load("memory-m")
    assert not list(tmp_path.rglob("input.json"))
