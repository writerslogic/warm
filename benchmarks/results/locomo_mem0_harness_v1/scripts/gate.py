import pathlib
import json, os, sys
OUT, P = sys.argv[1], '$WARM_BENCH_DATA/pilot'
H = os.path.expanduser('~')
os.environ['OPENAI_API_KEY'] = pathlib.Path(H + '/.config/warm-bench/lme2-openai.key').read_text().strip()
os.environ['WARM_EMBED_BASE_URL'] = 'https://api.openai.com/v1'
sys.path.insert(0, H + '/.hms-src-locomo/benchmarks/public/locomo')
import mem0_harness_warm as w
data = json.loads(pathlib.Path('$WARM_BENCH_DATA/locomo10.json').read_text())
counts = {}
for l in pathlib.Path(H + '/pilot-out/all-server.log').read_text(errors='replace').splitlines(True):
    if '/memory/remember' not in l: continue
    try: r = json.loads(l)
    except Exception: continue
    if r.get('status') == 200: counts[r['tenant']] = counts.get(r['tenant'], 0) + 1
c = w.WarmClient()
ok = True; lines = []
for i, conv in enumerate(data):
    ck = json.loads(pathlib.Path(f'{OUT}/predicted_all/_ingestion_{i}.json').read_text()); uid = ck['user_id']
    turns = [t for k, v in conv['conversation'].items() if isinstance(v, list) for t in v]
    n, got, proc = len(turns), counts.get(uid, 0), ck['total_chunks_processed']
    t = turns[len(turns) // 2]; text = t['text']
    emb = c._embed([text])[0]
    hits = c._memory(uid, 'recall', {'query': text, 'k': 5, 'embedding': emb})['results']
    spot = any(text in h['text'] for h in hits)
    good = (n == got == proc) and ck['total_chunks_failed'] == 0 and spot
    ok &= good
    lines.append(f'conv {i} tenant {uid} dataset_turns={n} chunks_processed={proc} server_remember_200={got} failed={ck["total_chunks_failed"]} spot_recall({t["dia_id"]})={"PASS" if spot else "FAIL"} -> {"OK" if good else "MISMATCH"}')
lines.append('GATE ' + ('PASSED' if ok else 'FAILED'))
pathlib.Path(P + '/ingest-gate.txt').write_text('\n'.join(lines) + '\n')
sys.exit(0 if ok else 4)
