# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Agno vector database backed by WARM.

    WARM_API_KEY=demo warm-server --input-dim 64 --dim 1024
    WARM_URL=http://127.0.0.1:8080 WARM_API_KEY=demo python agno_vectordb.py

Offline: no model is called, and HashingEmbedder stands in for the encoder. In an app, pass the
store to `Knowledge(vector_db=...)` and give the agent that knowledge base.
"""

import os

from agno.filters import EQ
from agno.knowledge.document import Document

from writerslogic_warm_integrations.agno import WarmVectorDb
from writerslogic_warm_integrations.core import HashingEmbedder, WarmConfig


def main() -> None:
    warm = WarmConfig(
        url=os.environ.get("WARM_URL", "http://127.0.0.1:8080"),
        api_key=os.environ.get("WARM_API_KEY"),
        tenant_id="agno_demo",
        embedder=HashingEmbedder(64),
    )
    db = WarmVectorDb(warm, name="handbook")
    db.drop()
    db.create()
    db.insert(
        "handbook-v1",
        [
            Document(id="p1", name="travel", content="Book aisle seats and carry-on only", meta_data={"team": "ops"}),
            Document(id="p2", name="expenses", content="Receipts are due within thirty days", meta_data={"team": "finance"}),
        ],
        user_id="ann",
    )
    for doc in db.search("which seats do we book", limit=2, user_id="ann"):
        print(doc.name, round(doc.meta_data["similarity_score"], 3), doc.content)
    print([d.name for d in db.search("deadline", limit=2, filters=[EQ("team", "finance")], user_id="ann")])
    db.delete_by_name("travel")
    db.drop()
    db.close()


main()
