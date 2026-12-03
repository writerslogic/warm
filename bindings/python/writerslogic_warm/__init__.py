# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

from importlib import import_module

from . import writerslogic_warm
from .writerslogic_warm import *

__doc__ = writerslogic_warm.__doc__
_EVIDENCE = ("Evidence", "EvidenceCandidates", "EvidenceSpan", "ObservationConflict",
             "acquire_evidence_candidates", "search_evidence", "select_evidence")
__all__ = [*writerslogic_warm.__all__, *_EVIDENCE]


def __getattr__(name):
    if name in _EVIDENCE:
        return getattr(import_module(".evidence", __name__), name)
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
