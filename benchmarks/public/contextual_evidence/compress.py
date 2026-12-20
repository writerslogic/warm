# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["lz4==4.4.5", "tiktoken==0.14.0", "zstandard==0.25.0"]
# ///
"""Cross-work literal omission, contextual decoding, and exact recovery."""

import argparse
import base64
from collections import Counter, defaultdict
from hashlib import sha256
import json
import math
from pathlib import Path
import re
import resource
from time import perf_counter_ns
import unicodedata
import xml.etree.ElementTree as ET

import lz4.block
import tiktoken
import zstandard as zstd

LATIN = re.compile(r"[A-Za-z]+")
HEBREW = re.compile(r"[א-ת][א-ת\u05b0-\u05bd\u05bf\u05c1\u05c2\u05c7]*")
CANTILLATION = re.compile(r"[\u0591-\u05af\u05bd]")
POINTS = frozenset(chr(n) for n in range(0x05B0, 0x05C8)) - set("־׀׃׆")
VOWELS = frozenset("aeiouAEIOU")
ESCAPE = "\x1f"
EMPTY = "\x1f0"
BREAK = re.compile(r"[.!?⁁\n]")
PACK = zstd.ZstdCompressor(level=6)
UNPACK = zstd.ZstdDecompressor()
ENGLISH = (("austen-emma", "edgeworth-parents", "chesterton-brown"),
           ("melville-moby_dick", "carroll-alice", "bryant-stories", "burgess-busterbrown"))
HEBREW_BOOKS = (("Gen", "Exod", "Lev", "Num", "Deut"), ("Josh", "Judg", "Ruth", "1Sam", "2Sam", "Jonah", "Esth"))


def split(text, pattern):
    tokens, gaps = [], []
    end = 0
    for match in pattern.finditer(text):
        value = match.group()
        if value == ESCAPE + "1":
            continue
        gaps.append(text[end:match.start()].replace(ESCAPE + "1", ESCAPE) if pattern in STUB.values()
                    else text[end:match.start()])
        tokens.append(value)
        end = match.end()
    tail = text[end:]
    gaps.append(tail.replace(ESCAPE + "1", ESCAPE) if pattern in STUB.values() else tail)
    return tokens, gaps


STUB = {
    "en": re.compile(f"{ESCAPE}[01]|[A-Za-z]+"),
    "he": re.compile(f"{ESCAPE}[01]|[א-ת]+"),
}


def join(tokens, gaps):
    return "".join(gap + word for gap, word in zip(gaps[:-1], tokens, strict=True)) + gaps[-1]


def skeleton(word, omitted):
    return "".join(ch for ch in word if ch not in omitted) or EMPTY


def context_keys(stubs, gaps, i):
    for offset in (-2, -1, 1, 2):
        n = i + offset
        if 0 <= n < len(stubs) and not any(BREAK.search(s) for s in gaps[min(i, n) + 1:max(i, n) + 1]):
            yield str(offset) + stubs[n]


def anchors(stubs):
    counts = Counter(stubs)
    return [key for key, n in sorted(counts.items(), key=lambda item: (-item[1], -len(item[0]), item[0]))
            if n >= 2 and len(key) >= 4][:5]


def train(blocks, lang, tier):
    base = defaultdict(Counter)
    local = defaultdict(Counter)
    wide = defaultdict(Counter)
    pattern, omitted = (LATIN, VOWELS) if lang == "en" else (HEBREW, POINTS)
    for text in blocks:
        words, _ = split(text, pattern)
        for word in words:
            base[skeleton(word, omitted)][word] += 1
    if tier:
        for text in blocks:
            words, gaps = split(text, pattern)
            stubs = [skeleton(w, omitted) for w in words]
            topics = anchors(stubs)
            for i, (k, w) in enumerate(zip(stubs, words, strict=True)):
                if len(base[k]) < 2:
                    continue
                for ctx in context_keys(stubs, gaps, i):
                    local[k, ctx][w] += 1
                if tier == 2:
                    for ctx in topics:
                        if ctx != k:
                            wide[k, ctx][w] += 1
    return (
        dict(base), {k: v for k, v in local.items() if sum(v.values()) >= 2},
        {k: v for k, v in wide.items() if sum(v.values()) >= 3},
    )


def serialize(model):
    base, local, wide = model
    data = [base, [[*key, values] for key, values in sorted(local.items())],
            [[*key, values] for key, values in sorted(wide.items())]]
    return PACK.compress(json.dumps(data, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode())


def deserialize(image):
    base, local, wide = json.loads(UNPACK.decompress(image))
    return base, {(k, h): v for k, h, v in local}, {(k, h): v for k, h, v in wide}


def predict(stubs, gaps, model, glossary):
    base, local, wide = model
    topics = anchors(stubs) if wide else ()
    result = []
    for i, key in enumerate(stubs):
        if key in glossary:
            result.append((glossary[key], 1.0))
            continue
        candidates = base.get(key, {})
        if len(candidates) < 2:
            result.append((next(iter(candidates), "" if key == EMPTY else key), float(bool(candidates))))
            continue
        features = [local[key, c] for c in context_keys(stubs, gaps, i) if (key, c) in local]
        paragraph = [wide[key, c] for c in topics if (key, c) in wide]
        scores = []
        total = sum(candidates.values()) + len(candidates)
        for candidate, n in candidates.items():
            prior = (n + 1) / total
            score = math.log(prior)
            for weight, active in ((0.70, features), (0.35, paragraph)):
                for counts in active:
                    posterior = (counts.get(candidate, 0) + 2 * prior) / (sum(counts.values()) + 2)
                    score += weight * math.log(posterior / prior)
            scores.append((score, candidate))
        value, best = max(scores)
        result.append((best, 1 / sum(math.exp(s - value) for s, _ in scores)))
    return result


def varint(n):
    out = bytearray()
    while n >= 128:
        out.append((n & 127) | 128)
        n >>= 7
    out.append(n)
    return out


class Bytes:
    def __init__(self, data):
        self.data = data
        self.offset = 0

    def integer(self):
        result = 0
        for shift in range(0, 35, 7):
            if self.offset >= len(self.data):
                raise ValueError("truncated length")
            n = self.data[self.offset]
            self.offset += 1
            result |= (n & 127) << shift
            if n < 128:
                return result
        raise ValueError("invalid length")

    def part(self):
        n = self.integer()
        end = self.offset + n
        if end > len(self.data):
            raise ValueError("truncated part")
        section = self.data[self.offset:end]
        self.offset = end
        return section

    def done(self):
        return self.offset == len(self.data)


def part(raw):
    return varint(len(raw)) + raw


def vowel_runs(word, omitted):
    removed = bytearray()
    before = 0
    for index, ch in enumerate(word):
        if ch in omitted:
            removed.extend(varint(index - before))
            removed.extend(part(ch.encode()))
            before = index
    return removed


def insert(stub, data):
    characters = list("" if stub == EMPTY else stub)
    field = Bytes(data)
    pos = 0
    while not field.done():
        pos += field.integer()
        ch = field.part().decode()
        if not 0 <= pos <= len(characters) or len(ch) != 1:
            raise ValueError("invalid insertion")
        characters.insert(pos, ch)
    return "".join(characters)


def protect(words, predictions, flags, omitted, codebook=None, selective=False):
    residual = bytearray()
    prev = 0
    for i, (word, (guess, confidence)) in enumerate(zip(words, predictions, strict=True)):
        if word == guess and (not selective or (confidence >= 0.76 and i not in flags)):
            continue
        residual.extend(varint(i - prev))
        prev = i
        if codebook is None:
            residual.extend(part(word.encode()))
        else:
            code = codebook.get(word)
            runs = vowel_runs(word, omitted)
            pattern = varint(0) + part(runs)
            known = varint(code) if code is not None else pattern
            residual.extend(known if len(known) <= len(pattern) else pattern)
    return residual


def restore(frame, lang, model, glossary, codebook=None):
    contents = Bytes(UNPACK.decompress(frame))
    stub = contents.part().decode()
    residual = Bytes(contents.part())
    if not contents.done():
        raise ValueError("unexpected data after residual")
    ws, gaps = split(stub, STUB[lang])
    guesses = [w for w, _ in predict(ws, gaps, model, glossary)]
    cursor = 0
    while not residual.done():
        cursor += residual.integer()
        if cursor >= len(ws):
            raise ValueError("invalid residual word")
        if codebook is None:
            guesses[cursor] = residual.part().decode()
        else:
            code = residual.integer()
            if code > len(codebook):
                raise ValueError("invalid codebook index")
            guesses[cursor] = codebook[code - 1] if code else insert(ws[cursor], residual.part())
    return guesses, join(guesses, gaps)


def novel(path):
    text = path.read_text(encoding="utf-8-sig")
    text = re.sub(r"\A\s*\[[^\n]+\]\s*\n", "", text, count=1)
    return [re.sub(r"\s+", " ", p).strip() for p in re.split(r"\n\s*\n", text)
            if 100 <= len(p) <= 2400]


def pointed(path):
    tree = ET.parse(path)
    ns = "{http://www.bibletechnologies.net/2003/OSIS/namespace}"
    blocks = []
    for chapter in tree.iter(ns + "chapter"):
        verses = []
        for verse in chapter.iter(ns + "verse"):
            words = [CANTILLATION.sub("", (w.text or "").replace("/", "")) for w in verse.findall(ns + "w")]
            verses.append(unicodedata.normalize("NFC", " ".join(words)))
        blocks.extend("\n".join(verses[i:i + 6]) for i in range(0, len(verses), 6))
    if not blocks:
        raise ValueError(f"no verses in {path.name}")
    return blocks


def fixture():
    # Each work contributes its own authoritative glossary. Labels match byte-for-byte fields.
    names = ("Sael", "Seil", "Siel", "Soal", "Anuvir", "Enavir", "Onaver", "Anevor")
    coinages = ("Thrazeon", "Threazion", "Throzane", "Thrazaun", "Zenevra", "Zanivro", "Zunivre", "Zonaver")
    rows = []
    for i, (name, term) in enumerate(zip(names, coinages, strict=True)):
        for j in range(8):
            date = f"20{40 + i}-0{j + 1}-17"
            amount = f"{41 + i * 10 + j}.07"
            labels = {"rare_name": name, "invented_term": term, "event": "eclipse auction",
                      "date": date, "number": amount, "negation": "did not",
                      "modality": "might", "attribution": "reported by the deputy",
                      "correction": "Correction"}
            row = (f"At the eclipse auction, {name} did not release the {term} seed bank. "
                   f"The previous notice, reported by the deputy, said it might release {amount} grams on {date}. "
                   f"Correction: {name} withdrew that authorization for the {term} event.")
            rows.append((row, labels, {"work": i, "terms": [name, term]}))
    return rows


def sample_dictionary(data):
    stream = b"".join(data)
    if len(stream) < 16 * 1024:
        return b""
    pieces = min(len(stream) // 8, 65536) // 512
    stride = len(stream) // pieces
    return b"".join(stream[i * stride:i * stride + 512] for i in range(pieces))


def experiment(training, samples, lang, enc):
    omitted, pattern = (VOWELS, LATIN) if lang == "en" else (POINTS, HEBREW)
    tiers = {}
    for level, name in enumerate(("isolated", "sentence", "paragraph")):
        start = perf_counter_ns()
        image = serialize(train(training, lang, level))
        build = perf_counter_ns() - start
        start = perf_counter_ns()
        records = deserialize(image)
        deltas = perf_counter_ns() - start, build
        tiers[name] = (records, image, deltas)
    model, image, _ = tiers["paragraph"]
    frequencies = Counter()
    for candidates in model[0].values():
        frequencies.update(candidates)
    book = [w for w, n in sorted(frequencies.items(), key=lambda item: (-item[1], item[0])) if n >= 4]
    book_bytes = PACK.compress(json.dumps(book, ensure_ascii=False, separators=(",", ":")).encode())
    book = json.loads(UNPACK.decompress(book_bytes))
    codes = {w: i + 1 for i, w in enumerate(book)}
    variants = defaultdict(Counter)
    stats = defaultdict(list)
    dict_images = {}
    originals = [p.encode() for p, _, _ in samples]
    dictionary = sample_dictionary(originals)
    baseline = Counter(raw_bytes=sum(map(len, originals)), dictionary_bytes=len(dictionary),
                       block_table_bytes=8 * (len(samples) + 1))
    for original, (text, labels, supplied) in zip(originals, samples, strict=True):
        ws, gaps = split(text, pattern)
        flags = set()
        for value in labels.values():
            start = text.index(value)
            at = 0
            for i, (word, gap) in enumerate(zip(ws, gaps)):
                at += len(gap)
                if start < at + len(word) and at < start + len(value):
                    flags.add(i)
                at += len(word)
        glossary = {}
        if supplied:
            glossary = {skeleton(term, omitted): term for term in supplied["terms"]}
            dict_images[supplied["work"]] = PACK.compress(
                json.dumps(glossary, ensure_ascii=False, sort_keys=True).encode())
        stubs = [skeleton(word, omitted) for word in ws]
        literal = join(stubs, [gap.replace(ESCAPE, ESCAPE + "1") for gap in gaps])
        view, view_gaps = split(literal, STUB[lang])
        assert view == stubs and view_gaps == gaps
        literal_image = PACK.compress(literal.encode())
        raw_zstd = PACK.compress(original)
        start = perf_counter_ns()
        assert UNPACK.decompress(raw_zstd) == original
        baseline["zstd_decode_ns"] += perf_counter_ns() - start
        baseline["zstd_block_bytes"] += min(len(raw_zstd), len(original))
        lz = lz4.block.compress(original, store_size=False, dict=dictionary)
        if len(lz) < len(original):
            start = perf_counter_ns()
            assert lz4.block.decompress(lz, uncompressed_size=len(original), dict=dictionary) == original
            baseline["lz4_decode_ns"] += perf_counter_ns() - start
        baseline["lz4_block_bytes"] += min(len(lz), len(original))
        baseline["raw_tokens"] += len(enc.encode_ordinary(text))
        baseline["omitted_tokens"] += len(enc.encode_ordinary(literal))
        baseline["literal_bytes"] += len(literal.encode())
        baseline["literal_zstd_bytes"] += len(literal_image)
        for name in ("isolated", "sentence", "paragraph", "glossary"):
            tier = "paragraph" if name == "glossary" else name
            start = perf_counter_ns()
            decoded_words, decoded_gaps = split(UNPACK.decompress(literal_image).decode(), STUB[lang])
            guesses = predict(decoded_words, decoded_gaps, tiers[tier][0], glossary if name == "glossary" else {})
            stats[name].append((perf_counter_ns() - start) / 1e6)
            score(variants[name], ws, gaps, [g for g, _ in guesses], text, labels)
        for name, cb, selective in (("residual", None, False), ("selective", None, True), ("compositional", codes, False)):
            start = perf_counter_ns()
            patches = protect(ws, guesses, flags, omitted, cb, selective)
            frame = PACK.compress(part(literal.encode()) + part(patches))
            variants[name]["encode_ns"] += perf_counter_ns() - start
            start = perf_counter_ns()
            recovered, rebuilt = restore(frame, lang, model, glossary, book if cb is not None else None)
            stats[name].append((perf_counter_ns() - start) / 1e6)
            if rebuilt != text:
                raise AssertionError(f"{name} did not round trip")
            variants[name]["frame_bytes"] += len(frame)
            variants[name]["residual_uncompressed_bytes"] += len(patches)
            score(variants[name], ws, gaps, recovered, text, labels)
            if cb is not None:
                variants[name]["ascii_wire_tokens"] += len(enc.encode_ordinary(base64.b64encode(frame).decode()))
                glyphs = "".join("αβγδεζηθικλμνξοπ"[int(n, 16)] for n in frame.hex())
                variants[name]["glyph_tokens"] += len(enc.encode_ordinary(glyphs))
                variants[name]["glyph_utf8_bytes"] += len(glyphs.encode())
        fetch = bool(patches)
        start = perf_counter_ns()
        if fetch:
            exact = UNPACK.decompress(raw_zstd).decode()
            variants["source_fallback"]["source_reads"] += 1
            variants["source_fallback"]["decoded_bytes"] += len(original)
        else:
            decoded_words, decoded_gaps = split(UNPACK.decompress(literal_image).decode(), STUB[lang])
            exact = join([g for g, _ in predict(decoded_words, decoded_gaps, model, glossary)], decoded_gaps)
        stats["source_fallback"].append((perf_counter_ns() - start) / 1e6)
        assert exact == text
    glossary_bytes = sum(len(frame) + 36 for frame in dict_images.values())
    for name, counters in variants.items():
        model_name = name if name in tiers else "paragraph"
        model_bytes = len(tiers[model_name][1])
        extra = glossary_bytes if model_name != name else 0
        if name == "compositional":
            extra += len(book_bytes)
        frames = counters.get("frame_bytes", baseline["literal_zstd_bytes"])
        sources = (baseline["zstd_block_bytes"] + baseline["block_table_bytes"] + (len(samples) + 7) // 8
                   if name == "source_fallback" else 0)
        counters["total_persistent_bytes"] = frames + model_bytes + extra + sources + baseline["block_table_bytes"] + 36
        counters["model_and_glossary_bytes"] = model_bytes + extra
        counters["decode_p50_ms"] = quantile(stats[name], 0.50)
        counters["decode_p95_ms"] = quantile(stats[name], 0.95)
    baseline["lz4_total_bytes"] = baseline["lz4_block_bytes"] + len(dictionary) + baseline["block_table_bytes"] + 36
    baseline["zstd_block_total_bytes"] = baseline["zstd_block_bytes"] + baseline["block_table_bytes"] + 36
    baseline["zstd_whole_bytes"] = len(PACK.compress(b"\n\n".join(originals)))
    return {
        "blocks": len(samples), "training_blocks": len(training), "baseline": baseline,
        "model": {name: {"bytes": len(img), "sha256": sha256(img).hexdigest(),
                         "load_s": load / 1e9, "build_s": build / 1e9}
                  for name, (_, img, (load, build)) in tiers.items()},
        "variants": variants, "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
    }


def score(stats, words, gaps, guesses, text, labels):
    stats["exact_words"] += sum(a == b for a, b in zip(words, guesses, strict=True))
    stats["words"] += len(words)
    rebuilt = join(guesses, gaps)
    stats["exact_blocks"] += rebuilt == text
    if labels:
        for name, value in labels.items():
            stats[f"{name}_total"] += 1
            lo = text.index(value)
            hi = lo + len(value)
            cursor = 0
            intact = True
            for word, guess, gap in zip(words, guesses, gaps):
                cursor += len(gap)
                if lo < cursor + len(word) and cursor < hi and word != guess:
                    intact = False
                cursor += len(word)
            stats[f"{name}_exact"] += intact


def quantile(values, q):
    return sorted(values)[round(q * (len(values) - 1))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lang", choices=("en", "he", "stress"))
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    load, books, extension = (pointed, HEBREW_BOOKS, ".xml") if args.lang == "he" else (novel, ENGLISH, ".txt")
    paths = [args.data / (b + extension) for group in books for b in group]
    # Fixed evenly spaced work samples keep peak vocabulary and auxiliary storage bounded.
    training = [p for path in paths[:len(books[0])] for p in load(path)[::3][:600]]
    if args.lang == "stress":
        samples = fixture()
        paths = paths[:len(books[0])]
    else:
        samples = [(p, {}, None) for path in paths[len(books[0]):] for p in load(path)[::3][:200]]
    report = experiment(training, samples, "he" if args.lang == "he" else "en", tiktoken.get_encoding("o200k_base"))
    report["input_sha256"] = {p.name: sha256(p.read_bytes()).hexdigest() for p in paths}
    report["language"] = args.lang
    args.out.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
