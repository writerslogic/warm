# Scrivener MCP passage search: edit and reopen on the native WARM engine

How long does a writer wait for a correct answer after editing a document or reopening a project, and how much disk does the index take? The driver is scrivener-mcp's `scripts/benchmark-passage-scale.ts` at writerslogic/scrivener-mcp 4760f685 (origin/main 2026-11-29), unchanged. It uses `--engine native`, which is `warm-memory` 0.7.6 as scrivener-mcp pins it. The runs used 1,000, 10,000 and 50,000 passages, with 5 samples each.

Each sample builds a fresh project of RTF documents (10 passages each). It then runs four phases:
- cold: the first keyword search, which builds the index.
- warm: a repeat search.
- same-size-edit: one document's marker word is replaced with a word of the same length, the file's mtime is restored, and the new word is searched. That search is the first request after the edit.
- reopen: the project is closed and opened again, keeping the SQLite catalog, and the new word is searched.

Every phase's search call includes the index refresh that happens before it answers. The driver checks every returned quote, context, line and revision against the current saved text. After the edit, it asserts that the replaced word returns no hit.

Search call time in ms, median over 5 samples [min, max]:

| passages | cold | warm | first correct result after edit | first answer after reopen |
|---|---|---|---|---|
| 1,000 | 298 [274, 334] | 24 [22, 41] | 110 [94, 113] | 157 [139, 215] |
| 10,000 | 3,571 [3,233, 6,288] | 85 [81, 161] | 1,395 [1,360, 1,811] | 958 [886, 1,305] |
| 50,000 | 25,650 [24,366, 58,572] | 468 [429, 3,164] | 7,940 [7,318, 40,288] | 4,346 [4,110, 17,178] |

Stale quotes: none. All 15 samples completed with no correctness failure. In each one, every citation matched the saved text and revision, and the replaced word returned nothing after the edit.

Footprint after reopen, median:

| passages | WARM store used / allocated | SQLite catalog | whole project directory (includes the RTF fixture) |
|---|---|---|---|
| 1,000 | 0.14 MB / 1.0 MiB | 1.3 MB | 4.8 MB |
| 10,000 | 1.4 MB / 2.0 MiB | 13.0 MB | 41.9 MB |
| 50,000 | 40.3 MB / 64 MiB | 65.3 MB | 243.4 MB |

Measured:
- Waiting after an edit grows with the corpus, not with the change. Each edit changes one document (`changed_documents` is 1), yet the refresh reads every raw document: 102, 1,002 and 5,002 reads at the three sizes. The reopen does the same: 101, 1,001 and 5,001.
- At 50,000 passages, the first correct answer after a one-document edit takes 7.9 s, and the first answer after a reopen takes 4.3 s. A warm search takes 0.47 s.
- The SQLite passage catalog is larger than the WARM store at every size: 65 MB against 40 MB at 50,000 passages.

Inference, not measured: the full source read on every refresh is the main cost after an edit. The read count scales with documents while the change stays at one. Reading only changed revisions (`listRevisions` with a stat-level check) would be the lever to test. These runs do not separate read time from parse and index time.

Budget failures (exit 1 for every cohort; none is a correctness failure):
- Event-loop lag is over 100 ms on the cold phase at every size, and on reopen at 10,000 and 50,000.
- At 50,000, every phase is over its RSS and time budgets.
- Each cohort's `summary.json` entry lists them.

Limits:
- This is direct `PassageSearch`, not the MCP transport. The fixture is synthetic, so it says nothing about ranking quality.
- The host was an Apple M4 (10 cores, macOS 27.0) shared with other jobs: load average 6 to 10 during the runs. The maximums, such as 40 s for one 50,000-passage edit, include that contention. Use the medians and repeat on an idle host before quoting tails.
- `warm-memory` 0.7.6 is the version scrivener-mcp ships. 0.7.7 was not measured here.

Files: `passage-native-{1000,10000,50000}.json` (the driver's full reports, with source manifest and per-sample measurements) and `summary.json` (made by `benchmarks/public/scrivener_edit_reopen_summary.py` from them).

Reproduce from a scrivener-mcp checkout at 4760f685 with `npm ci`:

```sh
node --import tsx scripts/benchmark-passage-scale.ts --passages 50000 --samples 5 --engine native --output passage-native-50000.json
uv run --no-project --script benchmarks/public/scrivener_edit_reopen_summary.py passage-native-*.json --out summary.json
```
