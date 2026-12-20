# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Run the frozen reader on each distinct input and expand scores to paired arms."""

from collections import defaultdict
from hashlib import sha256
import json
from time import perf_counter_ns

import numpy as np
import torch
from transformers import AutoModelForSeq2SeqLM, AutoTokenizer

from experiment import load_rows, percentile, rss
from readers import PROMPT, grade, model_manifest


def read(paths, out, model_path, arms, threads, batch_size=8):
    torch.set_num_threads(threads)
    rows = load_rows(paths)
    prompts, indices = [], {}
    for row in rows:
        for arm in arms:
            prompt = PROMPT.format(context=row["contexts"][arm], question=row["question"])
            if prompt not in indices:
                indices[prompt] = len(prompts)
                prompts.append(prompt)
    before = perf_counter_ns()
    tokenizer = AutoTokenizer.from_pretrained(model_path, local_files_only=True)
    model = AutoModelForSeq2SeqLM.from_pretrained(model_path, local_files_only=True).eval()
    load_ms = (perf_counter_ns() - before) / 1e6
    measurements = {}
    actual_ms = 0
    batches = 0
    with torch.inference_mode():
        warmup = tokenizer("Question: which word is a color? Blue or desk. Answer:", return_tensors="pt")
        model.generate(**warmup, max_new_tokens=8, do_sample=False, num_beams=1)
        # Equal-length neighboring prompts limit extra padding without changing their token sequence.
        prompts = sorted(prompts, key=lambda text: (len(text), indices[text]))
        for start in range(0, len(prompts), batch_size):
            group = prompts[start:start + batch_size]
            tick = perf_counter_ns()
            model_input = tokenizer(group, return_tensors="pt", padding=True, truncation=False, verbose=False)
            generated = model.generate(**model_input, max_new_tokens=32, do_sample=False, num_beams=1)
            predictions = tokenizer.batch_decode(generated, skip_special_tokens=True)
            ms = (perf_counter_ns() - tick) / 1e6
            active_prompt = model_input["attention_mask"].sum(dim=1).tolist()
            for prompt, prediction, n_tokens, ids in zip(group, predictions, active_prompt, generated.tolist(), strict=True):
                output_len = ids.index(tokenizer.eos_token_id) + 1 if tokenizer.eos_token_id in ids else len(ids)
                measurements[prompt] = prediction, n_tokens, output_len, ms / len(group)
            actual_ms += ms
            batches += 1

    results = {}
    for arm in arms:
        outcomes, f1, costs, input_tokens, output_tokens, context_tokens = [], [], [], [], [], []
        categories = defaultdict(list)
        complete = errors = 0
        for row in rows:
            prompt = PROMPT.format(context=row["contexts"][arm], question=row["question"])
            prediction, ni, no, ms = measurements[prompt]
            exact, token_f1 = grade(prediction, row["answer"])
            outcomes.append(exact)
            f1.append(token_f1)
            costs.append(ms)
            input_tokens.append(ni)
            output_tokens.append(no)
            context_tokens.append(row["context_tokens"][arm])
            categories[row["category"]].append(exact)
            complete += row["complete"][arm]
            errors += row["complete"][arm] and not exact
        results[arm] = {
            "exact": sum(outcomes), "mean_f1": float(np.mean(f1)),
            "answer_exact_bits_little_endian": np.packbits(outcomes, bitorder="little").tobytes().hex(),
            "by_category": {key: {"n": len(values), "exact": sum(values)} for key, values in categories.items()},
            "complete_delivery": complete, "reader_failures_given_complete": errors,
            "reader_batch_wall_ms_per_input": percentile(costs),
            "mean_input_tokens": float(np.mean(input_tokens)), "mean_output_tokens": float(np.mean(output_tokens)),
            "mean_evidence_tokens": float(np.mean(context_tokens)),
        }
    result = {
        "case_ids": [row["id"] for row in rows], "cases": len(rows), "model": model_manifest(model_path),
        "prompt": PROMPT, "decoding": {"do_sample": False, "max_new_tokens": 32, "num_beams": 1},
        "device": "cpu", "threads": threads, "batch_size": batch_size, "batches": batches,
        "logical_queries": len(rows) * len(arms), "distinct_inputs": len(measurements),
        "elapsed_inference_ms": actual_ms, "load_ms": load_ms, "peak_rss_kib": rss()["VmHWM_kib"],
        "input_set_sha256": sha256("\0".join(sorted(prompts)).encode()).hexdigest(), "arms": results,
    }
    out.write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
    return result
