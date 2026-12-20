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
