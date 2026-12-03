# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Offline learned compression and fixed-reader evaluation on saved evidence."""

import argparse
from collections import Counter, defaultdict
from hashlib import file_digest
import json
import os
from pathlib import Path
import re
import resource
import string
from time import perf_counter_ns

import numpy as np
import tiktoken

from retrieve import PRIMARY, paired, percentile

PROMPT = "Answer the question using the sources below. Give a short answer only.\n\n{context}\nQuestion: {question}\nAnswer:"


def normalize(value):
    lowered = value.lower().translate(str.maketrans("", "", string.punctuation))
    return " ".join(re.sub(r"\b(a|an|the)\b", " ", lowered).split())


def grade(prediction, expected):
    p, y = normalize(prediction), normalize(expected)
    if p == y:
        return True, 1.0
    if {p, y} & {"yes", "no", "noanswer"}:
        return False, 0.0
    ps, ys = p.split(), y.split()
    same = sum((Counter(ps) & Counter(ys)).values())
    return False, (2 * same / (len(ps) + len(ys))) if same else 0.0


def model_manifest(directory):
    def sha(path):
        with path.open("rb") as inp:
            return file_digest(inp, "sha256").hexdigest()

    entries = {p.name: {"bytes": p.stat().st_size, "sha256": sha(p)}
               for p in sorted(directory.iterdir()) if p.is_file()}
    return {"bytes": sum(p["bytes"] for p in entries.values()), "files": entries}


def joined(titles, bodies, enc, budget):
    selected = {}
    text = ""
    clipped = False
    for title, body in zip(titles, bodies, strict=True):
        if not body:
            continue
        mark = title + "\n"
        if len(enc.encode_ordinary(text + mark)) >= budget:
            break
        tokens = enc.encode_ordinary(body)
        block = enc.decode(tokens)
        while len(enc.encode_ordinary(text + mark + block + "\n")) > budget:
            clipped = True
            tokens.pop()
            block = enc.decode(tokens)
        if block:
            selected[title] = block
            text += mark + block + "\n"
    return text, selected, clipped


def compact_padding(model):
    import torch

    forward = model.forward

    def cropped(*, input_ids, attention_mask):
        length = int(attention_mask.any(dim=0).nonzero()[-1]) + 1
        output = forward(input_ids=input_ids[:, :length], attention_mask=attention_mask[:, :length])
        output.logits = torch.nn.functional.pad(output.logits, (0, 0, 0, input_ids.shape[1] - length))
        return output

    model.forward = cropped


def compress(rows, path, out, crop=False):
    from llmlingua import PromptCompressor

    enc = tiktoken.get_encoding("o200k_base")
    started = perf_counter_ns()
    compressor = PromptCompressor(model_name=str(path), device_map="cpu", use_llmlingua2=True,
                                  model_config={"local_files_only": True, "trust_remote_code": False})
    if crop:
        compact_padding(compressor.model)
    load_ms = (perf_counter_ns() - started) / 1e6
    costs, n_tokens, complete, clips = [], [], [], 0
    with out.open("w") as stream:
        for row in rows:
            start = perf_counter_ns()
            titles = [source["title"] for source in row["ranked_sources"]]
            bodies = [" ".join(source["s"]) for source in row["ranked_sources"]]
            target = max(1, PRIMARY - sum(len(enc.encode_ordinary(t + "\n")) for t in titles))
            answer = compressor.compress_prompt(bodies, target_token=target, use_context_level_filter=False,
                                                force_reserve_digit=True)
            text, delivered, trimmed = joined(titles, answer["compressed_prompt_list"], enc, PRIMARY)
            costs.append((perf_counter_ns() - start) / 1e6)
            clips += trimmed
            count = len(enc.encode_ordinary(text))
            n_tokens.append(count)
            support = [bool(sentence and " ".join(sentence.split()) in " ".join(delivered.get(title, "").split()))
                       for title, sentence in row["gold"]]
            complete.append(all(support))
            stream.write(json.dumps({"id": row["id"], "context": text, "complete": complete[-1], "tokens": count,
                                     "partial_recall": sum(support) / len(support)}, ensure_ascii=False) + "\n")
    base = [row["complete"]["adaptive"] for row in rows]
    return {
        "cases": len(rows), "complete_exact_string": sum(complete), "mean_tokens": float(np.mean(n_tokens)),
        "model": model_manifest(path), "load_ms": load_ms, "context_cache_bytes": out.stat().st_size,
        "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss, "compression_ms": percentile(costs),
        "trimmed_cases": clips, "paired_adaptive_vs_llmlingua2": paired(base, complete),
        "crop_trailing_padding": crop,
    }


def read(rows, path, additional, names):
    import torch
    from transformers import AutoModelForSeq2SeqLM, AutoTokenizer

    start = perf_counter_ns()
    tokenizer = AutoTokenizer.from_pretrained(path, local_files_only=True)
    model = AutoModelForSeq2SeqLM.from_pretrained(path, local_files_only=True).eval()
    loaded = (perf_counter_ns() - start) / 1e6
    extra = {r["id"]: r for r in additional}
    metrics = defaultdict(list)
    with torch.inference_mode():
        warmup = tokenizer("Question: which word is a color? Blue or desk. Answer:", return_tensors="pt")
        model.generate(**warmup, max_new_tokens=8, do_sample=False, num_beams=1)
        for i, row in enumerate(rows):
            if extra:
                arm = extra[row["id"]]
                row["contexts"]["llmlingua2"] = arm["context"]
                row["complete"]["llmlingua2"] = arm["complete"]
                row["context_tokens"]["llmlingua2"] = arm["tokens"]
            order = names[i % len(names):] + names[:i % len(names)]
            for method in order:
                text = row["contexts"][method]
                start = perf_counter_ns()
                model_input = tokenizer(PROMPT.format(context=text, question=row["question"]), return_tensors="pt",
                                        truncation=False, verbose=False)
                generated = model.generate(**model_input, max_new_tokens=32, do_sample=False, num_beams=1)
                prediction = tokenizer.decode(generated[0], skip_special_tokens=True)
                elapsed = (perf_counter_ns() - start) / 1e6
                exact, f1 = grade(prediction, row["answer"])
                metrics[method].append({
                    "em": exact, "f1": f1, "complete": row["complete"][method],
                    "latency_ms": elapsed, "input_tokens": int(model_input["input_ids"].numel()),
                    "output_tokens": int(generated.numel()), "evidence_tokens": row["context_tokens"][method],
                    "category": row["category"],
                })
    report = {"model": model_manifest(path), "load_ms": loaded, "cases": len(rows), "arms": {},
              "prompt": PROMPT, "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss}
    for arm, values in metrics.items():
        by_cat = defaultdict(list)
        for value in values:
            by_cat[value["category"]].append(value)
        eligible = [r for r in values if r["complete"]]
        metrics_for_arm = {
            "exact": sum(v["em"] for v in values), "mean_f1": float(np.mean([v["f1"] for v in values])),
            "by_category": {c: {"n": len(group), "exact": sum(g["em"] for g in group)}
                            for c, group in by_cat.items()},
            "complete_delivery": len(eligible),
            "reader_failures_given_complete": sum(not v["em"] for v in eligible),
            "answer_exact_bits_little_endian": np.packbits([v["em"] for v in values], bitorder="little").tobytes().hex(),
            "reader_latency_ms": percentile([v["latency_ms"] for v in values]),
            **{f"mean_{k}": float(np.mean([v[k] for v in values]))
               for k in ("input_tokens", "output_tokens", "evidence_tokens")},
        }
        if "ranked" in metrics:
            metrics_for_arm["paired_vs_ranked"] = paired([v["em"] for v in values], [v["em"] for v in metrics["ranked"]])
        report["arms"][arm] = metrics_for_arm
    report["case_ids"] = [r["id"] for r in rows]
    return report


def load(path):
    with path.open() as stream:
        return [json.loads(line) for line in stream]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("compress", "read"))
    parser.add_argument("contexts", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("--compressed", type=Path)
    parser.add_argument("--arms", default="ranked,dense,flat,ppr_passages,card_hops,adaptive,ranked512,oracle")
    parser.add_argument("--take", type=int)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--compact-padding", action="store_true")
    args = parser.parse_args()
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TOKENIZERS_PARALLELISM"] = "false"
    import torch

    torch.set_num_threads(args.threads)
    torch.set_num_interop_threads(1)
    rows = load(args.contexts)[:args.take]
    if args.mode == "compress":
        if not args.compressed:
            parser.error("compress requires a --compressed output")
        report = compress(rows, args.model, args.compressed, args.compact_padding)
    else:
        extra = load(args.compressed) if args.compressed else []
        names = args.arms.split(",")
        if extra and "llmlingua2" not in names:
            names.append("llmlingua2")
        report = read(rows, args.model, extra, names)
    args.report.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
