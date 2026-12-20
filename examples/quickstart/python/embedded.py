# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""In-process quickstart: store a document with warm-python and find it again.

No server, model or network: the engine runs inside this process and the store is ./memory.

    uv pip install warm-python
    python embedded.py
"""

# --8<-- [start:ingest]
from writerslogic_warm import Warm

# 4,096-dimension store in ./memory; nothing leaves this machine.
warm = Warm(4096, "./memory")
warm.memorize_document({"id": "backups",
                        "text": "Restore deleted documents from verified backups.",
                        "sourceUri": "operations.md", "version": "1",
                        "metadata": {"project": "alpha"}})
# --8<-- [end:ingest]

# --8<-- [start:hit]
hit = warm.search_documents("restore backups")[0]
print(hit["documentId"], hit["sourceUri"])
# --8<-- [end:hit]
