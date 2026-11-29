import collections
import json
import statistics
O='/Volumes/C/warm-cleanup/repo2/benchmarks/results/locomo_mem0_harness_v1/mem0_paper_protocol_075/predictions.jsonl'
N='/Volumes/C/warm-cleanup/mem077-out/locomo_out/predictions.jsonl'
def L(p):
    with open(p) as f:
        return {(r['sample_id'],r['qa_index']):r for r in map(json.loads,f)}
o,n=L(O),L(N); assert o.keys()==n.keys()
print(list(next(iter(o.values())).keys()))
F=lambda r:(r['retrieved_a'],r['retrieved_b'],r['prompt_tokens_local'],r['context_tokens'])
diff=[k for k in o if F(o[k])!=F(n[k])]
print('identical',len(o)-len(diff),'different',len(diff),[ (k,o[k]['category']) for k in diff][:10])
res={'questions':len(o),'identical_prompts':len(o)-len(diff),'different_prompts':len(diff),'different_keys':[list(k) for k in diff]}
cats=collections.defaultdict(lambda:[0,0,0.0,0.0,0,0])
for k in o:
    a=sum(o[k]['judge'])/5; b=sum(n[k]['judge'])/5; c=cats[o[k]['category']]
    c[0]+=1;c[2]+=a;c[3]+=b; c[4]+=b>a; c[5]+=b<a
res['paired_by_category']={str(c):{'n':v[0],'J_075':round(100*v[2]/v[0],2),'J_077':round(100*v[3]/v[0],2),'questions_up':v[4],'questions_down':v[5]} for c,v in sorted(cats.items())}
tot=[sum(sum(r['judge']) for r in d.values())/5/len(d) for d in (o,n)]
res['overall_J']=[round(100*t,2) for t in tot]
up=sum(sum(n[k]['judge'])>sum(o[k]['judge']) for k in o); dn=sum(sum(n[k]['judge'])<sum(o[k]['judge']) for k in o)
res['questions_up']=up;res['questions_down']=dn
# same-prompt questions only
same=[k for k in o if k not in set(diff)]
res['same_prompt_J']=[round(100*sum(sum(d[k]['judge']) for k in same)/5/len(same),2) for d in (o,n)]
print(json.dumps(res,indent=0)[:1800])
with open('/Volumes/C/warm-cleanup/mem077-out/locomo_comp.json','w') as f:
    json.dump(res,f,indent=1)
sd=0;od=0;td=0
for k in diff:
    a=o[k];b=n[k]
    sa=set(a['retrieved_a']+a['retrieved_b']);sb=set(b['retrieved_a']+b['retrieved_b'])
    if sa!=sb: sd+=1
    elif a['retrieved_a']+a['retrieved_b']!=b['retrieved_a']+b['retrieved_b']: od+=1
    else: td+=1
print('set differs',sd,'order only',od,'same ids, tokens differ',td)
print('mean overlap', statistics.mean(len(set(o[k]['retrieved_a']+o[k]['retrieved_b'])&set(n[k]['retrieved_a']+n[k]['retrieved_b']))/len(set(o[k]['retrieved_a']+o[k]['retrieved_b'])) for k in diff))
