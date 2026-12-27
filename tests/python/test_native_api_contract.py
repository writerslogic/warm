# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import json
import subprocess
import sys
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


def test_the_package_outlives_the_thread_that_imported_it():
    script = """
import threading

engine = []
imported = threading.Event()

def load():
    import writerslogic_warm
    engine.append(writerslogic_warm)

def use():
    imported.wait()
    print(len(engine[0].PhaseHVec.random(4096, 64, seed=1).phases()))

started_before_the_import = threading.Thread(target=use)
started_before_the_import.start()
loader = threading.Thread(target=load)
loader.start()
loader.join()
started_after_it_ended = threading.Thread(target=use)
imported.set()
started_after_it_ended.start()
started_before_the_import.join()
started_after_it_ended.join()
"""
    result = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True, timeout=60)
    assert (result.returncode, result.stdout.split()) == (0, ["4096", "4096"]), result.stderr
