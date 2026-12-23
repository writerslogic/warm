# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import json
from pathlib import Path

import writerslogic_warm as warm


def test_package_provides_declared_stable_python_operations():
    fixture = Path(__file__).parents[1] / "fixtures" / "native_api_contract_v1.json"
    contract = json.loads(fixture.read_text())
    engine = getattr(warm, contract["constructors"]["python"])
    assert callable(engine)
    for operation in contract["operations"]:
        method = operation["python"]
        if method is None:
            assert operation.get("exception"), operation["operation"]
        else:
            assert callable(getattr(engine, method)), operation["operation"]


def test_packed_recall_matches_the_shared_contract(tmp_path):
    fixtures = Path(__file__).parents[1] / "fixtures"
    fixture = json.loads((fixtures / "memory_packing_v1.json").read_text(encoding="utf-8"))
    store = warm.Warm(256, str(tmp_path))
    try:
        for fact in fixture["facts"]:
            store.remember(fact)
        request = dict(fixture["request"])
        query = request.pop("query")
        reply = store.recall(query, request)
        for pointer, expected in fixture["expect"].items():
            value = reply
            for key in pointer[1:].split("/"):
                value = value[int(key)] if isinstance(value, list) else value[key]
            assert value == expected, pointer
        passage = reply["results"][0]["packed"]["passage"]
        stored = fixture["facts"][0]["text"]
        assert stored[passage["startChar"] : passage["endChar"]] == reply["results"][0]["text"]
    finally:
        store.close()


def test_lineage_aware_forget_matches_the_shared_contract(tmp_path):
    fixtures = Path(__file__).parents[1] / "fixtures"
    fixture = json.loads((fixtures / "memory_lineage_v1.json").read_text(encoding="utf-8"))
    store = warm.Warm(256, str(tmp_path))
    try:
        for fact in fixture["facts"]:
            store.remember(fact)
        assert store.memory_call("get", {"id": "note"})["fact"]["derivedFrom"] == ["new"]
        for case in fixture["forgets"]:
            assert store.forget(case["request"]) == case["report"]
    finally:
        store.close()
