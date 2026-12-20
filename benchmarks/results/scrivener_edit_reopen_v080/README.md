# Scrivener edit and reopen with WARM 0.8.0

Three interleaved pairs used the same 10,000-passage synthetic fixture, citation assertions, host, Rust release settings and embedding input. The incumbent is WARM `f1795e61` (0.7.8). The candidate is 0.8.0 before the release lockfile refresh. The Scrivener source was `4b4a28fa` with a local loader allowance for both 0.7 and 0.8. Its production pin remains 0.7.6. [Scrivener benchmark driver](https://github.com/writerslogic/scrivener-mcp/blob/4b4a28fa1c82676a3716d8bf159197f35a39c925/scripts/benchmark-passage-scale.ts).

| Phase | 0.7.8 median [range], ms | 0.8.0 median [range], ms |
|---|---:|---:|
| Cold | 4692 [4622–4921] | 4687 [4627–4798] |
| Warm | 247 [246–247] | 249 [249–253] |
| Same-size edit | 1115 [1105–1269] | 1112 [1107–1125] |
| Reopen | 2129 [2084–2162] | 2122 [2093–2140] |

All 24 search phases verified their citations and the edit/reopen checks completed. Both versions still read 1,002 raw sources to make a one-document edit searchable and 1,001 on reopen. Every sample exceeded the existing cold RSS and cold/reopen event-loop limits. Median cold RSS growth was 486.0 vs 486.6 MiB. The measurements leave the source refresh and responsiveness limits unresolved.

`summary.json` records per-run metrics, the corpus and driver hashes, and the same unchanged budget failures. To reproduce, use the pinned driver with `--passages 10000 --samples 1 --engine native` for each arm and alternate their order as recorded. Install each corresponding WARM binding before its run. The local loader diff allows the 0.8 minor for this benchmark.
