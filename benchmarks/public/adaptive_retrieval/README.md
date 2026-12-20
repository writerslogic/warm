# Budgeted evidence from a WARM snapshot

`search_evidence` runs the confirmed planner over `Warm.get_document` and `Warm.search_documents`. It returns reader context, exact UTF-8 source ranges with document versions, and the reads, bytes, searches and embedding calls charged to the request. The context limit is enforced on the joined text. Failed exact fetches and repeated search hits consume the read budget.

Run the planner against a prepared store with the same local Granite pack used at ingest.

```sh
uv run --no-project -- "$python" benchmarks/public/adaptive_retrieval/api.py \
  "$work/hotpot" "$pack" "For which band, was the female member of Fitz and The Tantrums, the front woman for ten years ?" \
  --max-source-reads 12 --max-context-tokens 256
```

For application use, put this directory on the Python import path. Pass a dedicated `Warm.open_read_only` snapshot, a `Titles` map from normalized title strings to document IDs, and the query embedder used by the store. Open a new snapshot together with its title directory when titles or their document IDs change.

```python
from api import search_evidence
from routes import Titles

aliases = Titles({"summer crossing": ["the-film"], "jordan lee": ["the-director", "the-editor"]})
evidence = search_evidence(snapshot, aliases, question, embedder.embed_query)
for span in evidence.spans:
    print(span.document_id, span.version, span.start_byte, span.end_byte, span.text)
```

Ingest each prepared source as one retained WARM chunk beginning at byte zero. Use the title, a newline, and space-joined verbatim sentences as its text. Set metadata to `{"title": title, "lengths": [len(s.encode("utf-8")) for s in sentences]}` and supply a source version. The range in each citation addresses that stored text. Keep the snapshot fixed while a request runs. The planner can reopen an ambiguous intermediate binding and retrieve a competing observation, and the caller still evaluates whether the returned evidence resolves the question.

The recipe is opt-in and uses the same planning and packing code as the confirmation run. For the confirmed scope, corpus setup and the platform checks, see the [benchmark results](../../results/adaptive_retrieval_20261201/README.md).
