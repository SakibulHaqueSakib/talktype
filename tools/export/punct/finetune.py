#!/usr/bin/env python3
"""Fine-tune 1-800-BAD-CODE/punct_cap_seg_47_language (Apache-2.0) on open text
only — Wikimedia Wikipedia 20231101 (CC-BY-SA) and Mozilla Common Voice
sentences (CC0) — and export int8 ONNX with post_logits and cap_probs to
models/cache/punct47/model.int8.onnx.

Needs CPU PyTorch and pyarrow installed into ~/.talktype-env/venvs/punct:
    ~/.talktype-env/venvs/punct/bin/pip install --index-url https://download.pytorch.org/whl/cpu torch
    ~/.talktype-env/venvs/punct/bin/pip install pyarrow
    ~/.talktype-env/venvs/punct/bin/python tools/export/punct/finetune.py
"""
import argparse
import csv
import ctypes
import hashlib
import io
import json
import math
import random
import re
import subprocess
import time
import unicodedata
from pathlib import Path

import numpy as np
import onnx
from onnx import numpy_helper
from onnxruntime.quantization import QuantType, quantize_dynamic
import pyarrow.parquet as pq
import sentencepiece as spm
import torch
import torch.nn as nn
import torch.nn.functional as F

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "models/cache/punct47"
UPSTREAM_ONNX = OUT / "upstream/punct_cap_seg_47lang.onnx"
SPM_PATH = OUT / "upstream/spe_unigram_64k_lowercase_47lang.model"
FLEURS_TEXT = ROOT / "models/cache/fleurs-text"
FLEURS_AUDIO = ROOT / "models/cache/fleurs"

WIKI_REV = "b04c8d1ceb2f5cd4588862100d08de323dccfbaa"
CV_REV = "aa8c6fdf223ce38b4c669dd4fef6eb233339ed5f"

POST = ["", ".", ",", "?", "？", "，", "。", "、", "・", "।", "؟", "،", ";", "።", "፣", "፧"]
POST_ID = {p: i for i, p in enumerate(POST)}
END_IDS = {1, 3, 4, 6, 9}
COMMA_IDS = {2, 5, 7}
CASED_LANGS = {"en", "es"}
BOS, EOS, PAD = 1, 2, 0
EN_FUNC = {
    "the", "a", "an", "of", "in", "to", "for", "with", "on", "at", "from", "by",
    "about", "as", "into", "through", "during", "before", "after", "and", "or",
    "but", "is", "are", "was", "were", "be", "been", "that", "this", "which", "who",
}
ES_FUNC = {
    "el", "la", "los", "las", "un", "una", "de", "del", "en", "a", "al", "por",
    "para", "con", "sin", "sobre", "entre", "y", "o", "pero", "que", "es", "son",
    "fue", "fueron", "como", "más", "sus", "su",
}


class BertSelfAttention(nn.Module):
    def __init__(self, hidden=512, heads=8):
        super().__init__()
        self.heads = heads
        self.head_dim = hidden // heads
        self.query = nn.Linear(hidden, hidden)
        self.key = nn.Linear(hidden, hidden)
        self.value = nn.Linear(hidden, hidden)
        self.out = nn.Linear(hidden, hidden)

    def forward(self, x, mask=None):
        B, T, C = x.shape
        q = self.query(x).view(B, T, self.heads, self.head_dim).transpose(1, 2)
        k = self.key(x).view(B, T, self.heads, self.head_dim).transpose(1, 2)
        v = self.value(x).view(B, T, self.heads, self.head_dim).transpose(1, 2)
        scores = torch.matmul(q, k.transpose(-1, -2)) / math.sqrt(self.head_dim)
        if mask is not None:
            scores = scores + mask
        ctx = torch.matmul(F.softmax(scores, dim=-1), v).transpose(1, 2).contiguous().view(B, T, C)
        return self.out(ctx)


class BertLayer(nn.Module):
    def __init__(self, hidden=512, heads=8, ffn=2048):
        super().__init__()
        self.attn = BertSelfAttention(hidden, heads)
        self.ln1 = nn.LayerNorm(hidden, eps=1e-12)
        self.ff1 = nn.Linear(hidden, ffn)
        self.ff2 = nn.Linear(ffn, hidden)
        self.ln2 = nn.LayerNorm(hidden, eps=1e-12)

    def forward(self, x, mask=None):
        x = self.ln1(x + self.attn(x, mask))
        return self.ln2(x + self.ff2(F.gelu(self.ff1(x))))


class DecoderLayer(nn.Module):
    def __init__(self, hidden=516, heads=4, ffn=2048):
        super().__init__()
        self.heads = heads
        self.head_dim = hidden // heads
        self.query = nn.Linear(hidden, hidden)
        self.key = nn.Linear(hidden, hidden)
        self.value = nn.Linear(hidden, hidden)
        self.out = nn.Linear(hidden, hidden)
        self.ln1 = nn.LayerNorm(hidden, eps=1e-5)
        self.ff1 = nn.Linear(hidden, ffn)
        self.ff2 = nn.Linear(ffn, hidden)
        self.ln2 = nn.LayerNorm(hidden, eps=1e-5)

    def forward(self, x, mask=None):
        B, T, C = x.shape
        scale = self.head_dim ** 0.25
        q = self.query(x).view(B, T, self.heads, self.head_dim).transpose(1, 2) / scale
        k = self.key(x).view(B, T, self.heads, self.head_dim).transpose(1, 2) / scale
        v = self.value(x).view(B, T, self.heads, self.head_dim).transpose(1, 2)
        scores = torch.matmul(q, k.transpose(-1, -2))
        if mask is not None:
            scores = scores + mask
        ctx = torch.matmul(F.softmax(scores, dim=-1), v).transpose(1, 2).contiguous().view(B, T, C)
        x = self.ln1(x + self.out(ctx))
        return self.ln2(x + self.ff2(F.relu(self.ff1(x))))


class Punct47Model(nn.Module):
    def __init__(self):
        super().__init__()
        self.word_embeddings = nn.Embedding(64000, 512)
        self.position_embeddings = nn.Embedding(128, 512)
        self.token_type_embeddings = nn.Embedding(1, 512)
        self.emb_ln = nn.LayerNorm(512, eps=1e-12)
        self.bert_layers = nn.ModuleList([BertLayer() for _ in range(6)])
        self.pre_head = nn.Linear(516, 2)
        self.post_head = nn.Linear(512, 16)
        self.punct_emb = nn.Embedding(16, 4)
        self.dec_layers = nn.ModuleList([DecoderLayer() for _ in range(2)])
        self.seg_head = nn.Linear(516, 2)
        self.cap_fc1 = nn.Linear(517, 128)
        self.cap_fc2 = nn.Linear(128, 16)

    def forward_logits(self, input_ids, attention_mask=None, teacher_post=None, teacher_seg=None):
        B, T = input_ids.shape
        pos = torch.arange(T, device=input_ids.device).unsqueeze(0).expand(B, T)
        x = self.emb_ln(
            self.word_embeddings(input_ids)
            + self.position_embeddings(pos)
            + self.token_type_embeddings(torch.zeros_like(input_ids))
        )
        mask = None
        if attention_mask is not None:
            mask = (1.0 - attention_mask.to(x.dtype))[:, None, None, :] * (-10000.0)
        for layer in self.bert_layers:
            x = layer(x, mask)
        post_logits = self.post_head(x)
        post_idx = teacher_post if teacher_post is not None else post_logits.argmax(dim=-1)
        h = torch.cat([x, self.punct_emb(post_idx)], dim=-1)
        for layer in self.dec_layers:
            h = layer(h, mask)
        pre_logits = self.pre_head(h)
        seg_logits = self.seg_head(h)
        seg_idx = teacher_seg if teacher_seg is not None else seg_logits.argmax(dim=-1)
        seg_one0 = seg_idx.clone()
        seg_one0[:, 0] = 1
        prev_seg = F.pad(seg_one0[:, :-1], (1, 0), value=0).to(h.dtype).unsqueeze(-1)
        cap_logits = self.cap_fc2(F.relu(self.cap_fc1(torch.cat([h, prev_seg], dim=-1))))
        return pre_logits, post_logits, seg_logits, cap_logits

    def forward(self, input_ids):
        pre_logits, post_logits, seg_logits, cap_logits = self.forward_logits(input_ids)
        cap_probs = torch.sigmoid(cap_logits)
        return (
            pre_logits.argmax(dim=-1),
            post_logits.argmax(dim=-1),
            cap_probs > 0.5,
            F.softmax(seg_logits, dim=-1)[..., 1] > 0.5,
            post_logits,
            cap_probs,
        )


def load_from_onnx(onnx_path: Path) -> Punct47Model:
    m = onnx.load(str(onnx_path))
    inits = {i.name: numpy_helper.to_array(i).copy() for i in m.graph.initializer}
    mm = {n.name: inits[n.input[1]] for n in m.graph.node if n.op_type == "MatMul" and len(n.input) == 2 and n.input[1] in inits}

    def set_linear(lin: nn.Linear, matmul_name: str, bias_name: str):
        with torch.no_grad():
            lin.weight.copy_(torch.from_numpy(mm[matmul_name].T))
            lin.bias.copy_(torch.from_numpy(inits[bias_name]))

    def set_ln(ln: nn.LayerNorm, prefix: str):
        with torch.no_grad():
            ln.weight.copy_(torch.from_numpy(inits[prefix + ".weight"]))
            ln.bias.copy_(torch.from_numpy(inits[prefix + ".bias"]))

    model = Punct47Model()
    with torch.no_grad():
        model.word_embeddings.weight.copy_(torch.from_numpy(inits["bert_model.embeddings.word_embeddings.weight"]))
        model.position_embeddings.weight.copy_(torch.from_numpy(inits["bert_model.embeddings.position_embeddings.weight"]))
        model.token_type_embeddings.weight.copy_(torch.from_numpy(inits["bert_model.embeddings.token_type_embeddings.weight"]))
        set_ln(model.emb_ln, "bert_model.embeddings.LayerNorm.mod")
        for i, L in enumerate(model.bert_layers):
            p, bp = f"/bert_model/encoder/layer.{i}", f"bert_model.encoder.layer.{i}"
            set_linear(L.attn.query, f"{p}/attention/self/query/MatMul", f"{bp}.attention.self.query.bias")
            set_linear(L.attn.key, f"{p}/attention/self/key/MatMul", f"{bp}.attention.self.key.bias")
            set_linear(L.attn.value, f"{p}/attention/self/value/MatMul", f"{bp}.attention.self.value.bias")
            set_linear(L.attn.out, f"{p}/attention/output/dense/MatMul", f"{bp}.attention.output.dense.bias")
            set_ln(L.ln1, f"{bp}.attention.output.LayerNorm.mod")
            set_linear(L.ff1, f"{p}/intermediate/dense/MatMul", f"{bp}.intermediate.dense.bias")
            set_linear(L.ff2, f"{p}/output/dense/MatMul", f"{bp}.output.dense.bias")
            set_ln(L.ln2, f"{bp}.output.LayerNorm.mod")
        set_linear(model.pre_head, "/_decoder/_punct_head_pre/_linears.0/MatMul", "_decoder._punct_head_pre._linears.0.bias")
        set_linear(model.post_head, "/_decoder/_punct_head_post/_linears.0/MatMul", "_decoder._punct_head_post._linears.0.bias")
        model.punct_emb.weight.copy_(torch.from_numpy(inits["_decoder._punct_emb.weight"]))
        for i, L in enumerate(model.dec_layers):
            p, bp = f"/_decoder/_cap_seg_encoder/layers.{i}", f"_decoder._cap_seg_encoder.layers.{i}"
            set_linear(L.query, f"{p}/first_sub_layer/query_net/MatMul", f"{bp}.first_sub_layer.query_net.bias")
            set_linear(L.key, f"{p}/first_sub_layer/key_net/MatMul", f"{bp}.first_sub_layer.key_net.bias")
            set_linear(L.value, f"{p}/first_sub_layer/value_net/MatMul", f"{bp}.first_sub_layer.value_net.bias")
            set_linear(L.out, f"{p}/first_sub_layer/out_projection/MatMul", f"{bp}.first_sub_layer.out_projection.bias")
            set_ln(L.ln1, f"{bp}.layer_norm_1.mod")
            set_linear(L.ff1, f"{p}/second_sub_layer/dense_in/MatMul", f"{bp}.second_sub_layer.dense_in.bias")
            set_linear(L.ff2, f"{p}/second_sub_layer/dense_out/MatMul", f"{bp}.second_sub_layer.dense_out.bias")
            set_ln(L.ln2, f"{bp}.layer_norm_2.mod")
        set_linear(model.seg_head, "/_decoder/_seg_head/_linears.0/MatMul", "_decoder._seg_head._linears.0.bias")
        set_linear(model.cap_fc1, "/_decoder/_cap_head/_linears.0/MatMul", "_decoder._cap_head._linears.0.bias")
        set_linear(model.cap_fc2, "/_decoder/_cap_head/_linears.1/MatMul", "_decoder._cap_head._linears.1.bias")
    return model


class OpenCC:
    def __init__(self, config: str):
        self.lib = ctypes.CDLL("libopencc.so.1.1")
        self.lib.opencc_open.argtypes = [ctypes.c_char_p]
        self.lib.opencc_open.restype = ctypes.c_void_p
        self.lib.opencc_convert_utf8.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_size_t]
        self.lib.opencc_convert_utf8.restype = ctypes.c_void_p
        self.lib.opencc_convert_utf8_free.argtypes = [ctypes.c_void_p]
        self.handle = self.lib.opencc_open(config.encode("utf-8"))
        assert self.handle and self.handle != ctypes.c_void_p(-1).value

    def convert(self, text: str) -> str:
        b = text.encode("utf-8")
        ptr = self.lib.opencc_convert_utf8(self.handle, b, len(b))
        try:
            return ctypes.string_at(ptr).decode("utf-8")
        finally:
            self.lib.opencc_convert_utf8_free(ptr)


def is_han(c: str) -> bool:
    return "\u3400" <= c <= "\u9fff" or "\uf900" <= c <= "\ufaff" or "\U00020000" <= c <= "\U0003ffff"


def spaced(left: str, right: str) -> bool:
    return not (any(is_han(c) for c in left) and bool(right) and is_han(right[0]))


def norm_key(text: str) -> str:
    return "".join(c.lower() for c in text if unicodedata.category(c)[0] in "LN")


def download_open_corpora(work_dir: Path):
    (work_dir / "wiki").mkdir(parents=True, exist_ok=True)
    (work_dir / "cv").mkdir(parents=True, exist_ok=True)
    cv_urls = {
        "en_sentence-collector.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/en/sentence-collector.txt",
        "en_wiki.en.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/en/wiki.en.txt",
        "es_sc.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/es/sentence-collector.txt",
        "es_wiki.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/es/wiki.es.txt",
        "bn_sc.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/bn/sentence-collector.txt",
        "bn_wiki.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/bn/wiki.bn.txt",
        "zh_cn_sc.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/zh-CN/sentence-collector.txt",
        "zh_cn_wiki.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/zh-CN/wiki.zh-cn.txt",
        "zh_hk_sc.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/zh-HK/sentence-collector.txt",
        "yue_sc.txt": f"https://raw.githubusercontent.com/common-voice/common-voice/{CV_REV}/server/data/yue/sentence-collector.txt",
    }
    wiki_urls = {
        "en.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.en/train-00000-of-00041.parquet",
        "es.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.es/train-00000-of-00013.parquet",
        "bn.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.bn/train-00000-of-00002.parquet",
        "bn2.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.bn/train-00001-of-00002.parquet",
        "zh.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.zh/train-00000-of-00006.parquet",
        "yue.parquet": f"https://huggingface.co/datasets/wikimedia/wikipedia/resolve/{WIKI_REV}/20231101.zh-yue/train-00000-of-00001.parquet",
    }
    for sub, urls in (("cv", cv_urls), ("wiki", wiki_urls)):
        for name, url in urls.items():
            dest = work_dir / sub / name
            if not dest.is_file():
                part = dest.with_suffix(".part")
                subprocess.run(["curl", "-fL", "--retry", "3", "-sS", url, "-o", str(part)], check=True)
                part.rename(dest)


def load_fleurs_blocklist() -> set:
    blocked = set()
    for p in FLEURS_TEXT.glob("*.tsv"):
        rows = csv.reader(io.StringIO(p.read_text(encoding="utf-8")), delimiter="\t", quoting=csv.QUOTE_NONE)
        for row in rows:
            if len(row) >= 3 and len(norm_key(row[2])) >= 10:
                blocked.add(norm_key(row[2]))
    for p in FLEURS_AUDIO.glob("*/references.tsv"):
        for line in p.read_text(encoding="utf-8").splitlines():
            parts = line.split("\t", 1)
            if len(parts) == 2 and len(norm_key(parts[1])) >= 10:
                blocked.add(norm_key(parts[1]))
    return blocked


def parse_passage(text: str, lang: str):
    text = text.replace("’", "'").replace("‘", "'").replace("“", '"').replace("”", '"')
    if any(tok in text for tok in ("http", "www.", "{{", "[[", "==")):
        return None
    if any(ch in text for ch in "[]{}<>|=*_\\/@#$%^&~"):
        return None
    out, word, pending_pre = [], "", 0

    def map_post(c: str) -> int:
        if lang in ("zh", "yue"):
            return POST_ID["。"] if c in ".。！!" else POST_ID["？"] if c in "?？" else POST_ID["，"] if c in ",，;；" else POST_ID["、"] if c == "、" else 0
        if lang == "bn":
            return POST_ID["।"] if c in "।॥!." else POST_ID["?"] if c == "?" else POST_ID[","] if c in ",;" else 0
        return POST_ID["."] if c in ".!" else POST_ID["?"] if c == "?" else POST_ID[","] if c == "," else POST_ID[";"] if c == ";" else 0

    def flush():
        nonlocal word, pending_pre
        if word:
            out.append([word, pending_pre, 0])
            word, pending_pre = "", 0

    for i, c in enumerate(text):
        before, after = text[i - 1:i], text[i + 1:i + 2]
        if c == "¿" and lang == "es":
            flush()
            pending_pre = 1
        elif c == "." and before.isascii() and before.isalpha() and after.isascii() and after.isalpha():
            word += c
        elif is_han(c):
            flush()
            out.append([c, 0, 0])
        elif (
            unicodedata.category(c)[0] in "LMN"
            or c in "\u200c\u200d"
            or (c == "'" and word and after.isalpha())
            or (c in ".," and before.isdigit() and after.isdigit())
        ):
            word += c
        else:
            flush()
            if out and out[-1][2] == 0:
                out[-1][2] = map_post(c)
    flush()
    if not out or out[-1][2] not in END_IDS:
        return None
    n = len(out)
    if lang in ("zh", "yue"):
        if not (12 <= n <= 90) or sum(1 for w, _, _ in out if is_han(w[0])) / n < 0.78:
            return None
    elif lang == "bn":
        if not (10 <= n <= 65) or sum(1 for w, _, _ in out if any("\u0980" <= ch <= "\u09ff" for ch in w)) / n < 0.85:
            return None
    else:
        if not (8 <= n <= 65):
            return None
        non_first = [w for idx, (w, _, _) in enumerate(out) if idx > 0 and out[idx - 1][2] not in END_IDS]
        funcs = EN_FUNC if lang == "en" else ES_FUNC
        if sum(1 for w in non_first if w[0].isupper() and w.lower() in funcs) >= 2:
            return None
        if non_first and sum(1 for w in non_first if w[0].isupper()) / len(non_first) > (0.35 if lang == "en" else 0.30):
            return None
        alpha = [ch for w, _, _ in out for ch in w if ch.isalpha()]
        if not alpha or sum(1 for ch in alpha if ch.isupper()) / len(alpha) > 0.22:
            return None
        if out[0][0][0].isalpha() and not out[0][0][0].isupper():
            return None
    items = []
    for w, pre, post in out:
        wl = w.lower()
        if len(wl) != len(w):
            return None
        items.append((wl, pre, post, [1 if (c != cl and c.isupper()) else 0 for c, cl in zip(w, wl)]))
    return items


def encode_example(sp, items, lang: str):
    chars, owner, char_caps, joined = [], [], [], ""
    for wi, (w, _, _, caps) in enumerate(items):
        if wi == 0 or spaced(items[wi - 1][0], w):
            chars.append("▁")
            owner.append(wi)
            char_caps.append(0)
            if wi > 0:
                joined += " "
        joined += w
        for ch, cf in zip(w, caps):
            chars.append(ch)
            owner.append(wi)
            char_caps.append(cf)
    proto = sp.encode(joined, out_type="proto")
    tok_ids, pre_l, post_l, seg_l, cap_l, cap_m, wend = [], [], [], [], [], [], {}
    pos, seen_w = 0, set()
    for p in proto.pieces:
        if p.id == 0:
            return None
        plen = len(p.piece)
        if pos + plen > len(chars) or "".join(chars[pos:pos + plen]) != p.piece:
            return None
        ti = len(tok_ids)
        tok_ids.append(p.id)
        tp = tpo = ts = cb = mb = 0
        for k in range(plen):
            at = pos + k
            if chars[at] == "▁":
                continue
            wi = owner[at]
            if wi not in seen_w:
                seen_w.add(wi)
                tp = items[wi][1]
            if lang in CASED_LANGS and k < 16:
                mb |= 1 << k
                if char_caps[at]:
                    cb |= 1 << k
            if k == plen - 1 and not (at + 1 < len(owner) and owner[at + 1] == wi):
                tpo = items[wi][2]
                ts = 1 if tpo in END_IDS else 0
                wend[wi] = ti
        pre_l.append(tp)
        post_l.append(tpo)
        seg_l.append(ts)
        cap_l.append(cb)
        cap_m.append(mb)
        pos += plen
    if pos != len(chars) or not (6 <= len(tok_ids) <= 120):
        return None
    return {
        "lang": lang, "ids": tok_ids, "pre": pre_l, "post": post_l,
        "seg": seg_l, "cap": cap_l, "cm": cap_m,
        "wends": [wend[i] for i in range(len(items)) if i in wend],
    }


def split_wiki(text: str, lang: str, rng: random.Random):
    out = []
    for para in text.split("\n"):
        para = para.strip()
        if len(para) < 35 or para.startswith("==") or ":" in para[:30]:
            continue
        para = re.sub(r"\([^()]{1,120}\)", "", para)
        para = re.sub(r"（[^（）]{1,80}）", "", para)
        para = re.sub(r"\s+", " ", para).strip()
        if not para:
            continue
        pat = r"(?<=[。？！])" if lang in ("zh", "yue") else r"(?<=[।?!])\s+" if lang == "bn" else r"(?<=[.?!])\s+(?=[A-ZÁÉÍÓÚÑ¿])"
        sents = [s.strip() for s in re.split(pat, para) if len(s.strip()) >= 20]
        i = 0
        while i < len(sents):
            if i + 1 < len(sents) and len(sents[i]) + len(sents[i + 1]) < 320 and rng.random() < 0.50:
                out.append(sents[i] + ("" if lang in ("zh", "yue") else " ") + sents[i + 1])
                i += 2
            else:
                out.append(sents[i])
                i += 1
    return out


def build_corpora(work_dir: Path, sp):
    blocked = load_fleurs_blocklist()
    t2s, s2hk = OpenCC("t2s.json"), OpenCC("s2hk.json")
    cv_map = {
        "en": ["en_sentence-collector.txt", "en_wiki.en.txt"],
        "es": ["es_sc.txt", "es_wiki.txt"],
        "bn": ["bn_wiki.txt", "bn_sc.txt"],
        "zh": ["zh_cn_sc.txt", "zh_cn_wiki.txt"],
        "yue": ["zh_hk_sc.txt", "yue_sc.txt"],
    }
    plan = [
        ("en", 36000, 24000, None),
        ("es", 30000, 20000, None),
        ("bn", 48000, 12000, None),
        ("zh", 20000, 5000, t2s),
        ("yue", 21000, 1000, None),
    ]
    train_all, dev_all = [], []
    for lang, nw, ncv, conv in plan:
        rng = random.Random(303 + sum(ord(c) for c in lang))
        seen = set()

        def try_add(raw: str, limit: int, bucket: list) -> bool:
            if len(bucket) >= limit:
                return False
            if conv is not None:
                raw = conv.convert(raw)
            k = norm_key(raw)
            if len(k) < 10 or k in blocked or k in seen:
                return False
            items = parse_passage(raw, lang)
            if items is None:
                return False
            if lang == "bn" and not any(p in COMMA_IDS for _, _, p, _ in items) and rng.random() < 0.45:
                return False
            ex = encode_example(sp, items, lang)
            if ex is None:
                return False
            seen.add(k)
            bucket.append(ex)
            return True

        cv_b, wiki_b = [], []
        lines = []
        for fn in cv_map[lang]:
            p = work_dir / "cv" / fn
            if p.is_file():
                ls = p.read_text(encoding="utf-8", errors="ignore").splitlines()
                if len(ls) > 150000:
                    rng.shuffle(ls)
                    ls = ls[:150000]
                lines.extend(ls)
        rng.shuffle(lines)
        i = 0
        while i < len(lines) and len(cv_b) < ncv:
            if i + 1 < len(lines) and rng.random() < 0.35:
                s = lines[i].strip() + ("" if lang in ("zh", "yue") else " ") + lines[i + 1].strip()
                i += 2
            else:
                s = lines[i].strip()
                i += 1
            try_add(s, ncv, cv_b)

        shards = ["bn.parquet", "bn2.parquet"] if lang == "bn" else ["yue.parquet", "zh.parquet"] if lang == "yue" else [f"{lang}.parquet"]
        for sh in shards:
            tbl = pq.read_table(work_dir / "wiki" / sh, columns=["text"])
            idxs = list(range(len(tbl)))
            rng.shuffle(idxs)
            limit = int(nw * 0.20) if (lang == "yue" and sh == "yue.parquet") else nw
            for idx in idxs:
                if len(wiki_b) >= limit:
                    break
                txt = tbl["text"][idx].as_py() or ""
                src_lang = "zh" if (lang == "yue" and sh == "zh.parquet") else lang
                for p in split_wiki(txt, src_lang, rng)[:8]:
                    if len(wiki_b) >= limit:
                        break
                    if lang == "yue" and sh == "zh.parquet":
                        p = s2hk.convert(p)
                    try_add(p, limit, wiki_b)

        exs = cv_b + wiki_b
        rng.shuffle(exs)
        dev_all.extend(exs[:500])
        train_all.extend(exs[500:])
        print(f"  {lang}: {len(exs)} examples (cv={len(cv_b)}, wiki={len(wiki_b)})", flush=True)
    random.Random(789).shuffle(train_all)
    return train_all, dev_all


def unpack_bits(bitmasks):
    arr = np.zeros((len(bitmasks), 16), dtype=np.float32)
    for i, bm in enumerate(bitmasks):
        if bm:
            for k in range(16):
                if bm & (1 << k):
                    arr[i, k] = 1.0
    return arr


def collate(batch, rng: random.Random, augment: bool):
    seqs = []
    for ex in batch:
        s_tok, e_tok = 0, len(ex["ids"])
        if augment and len(ex["wends"]) >= 6:
            p = rng.random()
            if 0.58 <= p < 0.88:
                e_tok = ex["wends"][rng.randint(3, len(ex["wends"]) - 2)] + 1
            elif p >= 0.88:
                s_tok = ex["wends"][rng.randint(1, max(1, len(ex["wends"]) // 2)) - 1] + 1
                if e_tok - s_tok < 4:
                    s_tok = 0
        seqs.append((ex["ids"][s_tok:e_tok], ex["pre"][s_tok:e_tok], ex["post"][s_tok:e_tok], ex["seg"][s_tok:e_tok], ex["cap"][s_tok:e_tok], ex["cm"][s_tok:e_tok]))
    max_len = max(len(s[0]) for s in seqs) + 2
    B = len(seqs)
    input_ids = torch.full((B, max_len), PAD, dtype=torch.long)
    attn_mask = torch.zeros((B, max_len), dtype=torch.long)
    pre_y = torch.full((B, max_len), -100, dtype=torch.long)
    post_y = torch.full((B, max_len), -100, dtype=torch.long)
    seg_y = torch.full((B, max_len), -100, dtype=torch.long)
    cap_y = torch.zeros((B, max_len, 16), dtype=torch.float32)
    cap_m = torch.zeros((B, max_len, 16), dtype=torch.float32)
    t_post = torch.zeros((B, max_len), dtype=torch.long)
    t_seg = torch.zeros((B, max_len), dtype=torch.long)
    for i, (ids, pre, post, seg, cap, cm) in enumerate(seqs):
        L = len(ids)
        input_ids[i, 0], input_ids[i, 1:1 + L], input_ids[i, 1 + L] = BOS, torch.tensor(ids), EOS
        attn_mask[i, :L + 2] = 1
        pre_y[i, 1:1 + L] = torch.tensor(pre)
        post_y[i, 1:1 + L] = torch.tensor(post)
        seg_y[i, 1:1 + L] = torch.tensor(seg)
        t_post[i, 1:1 + L] = torch.tensor(post)
        t_seg[i, 1:1 + L] = torch.tensor(seg)
        cap_y[i, 1:1 + L] = torch.from_numpy(unpack_bits(cap))
        cap_m[i, 1:1 + L] = torch.from_numpy(unpack_bits(cm))
    return input_ids, attn_mask, pre_y, post_y, seg_y, cap_y, cap_m, t_post, t_seg


@torch.no_grad()
def evaluate_dev(model, dev_by_lang):
    model.eval()
    rng, scores = random.Random(0), []
    for lang, exs in dev_by_lang.items():
        c_end, c_com, c_cap = [0, 0, 0], [0, 0, 0], [0, 0, 0]
        for s in range(0, len(exs), 64):
            ids, mask, _, py, _, cy, cm, _, _ = collate(exs[s:s + 64], rng, False)
            with torch.amp.autocast("cpu", dtype=torch.bfloat16):
                _, pl, _, cl = model.forward_logits(ids, mask)
            pp, pg = pl.argmax(-1).numpy(), py.numpy()
            cp, cg, cmk = (torch.sigmoid(cl.float()) > 0.5).numpy(), (cy > 0.5).numpy(), (cm > 0.5).numpy()
            for b in range(pg.shape[0]):
                for t in range(pg.shape[1]):
                    if pg[b, t] == -100:
                        continue
                    we, ge = pg[b, t] in END_IDS, pp[b, t] in END_IDS
                    if we or ge:
                        c_end[0 if we and ge else 1 if ge else 2] += 1
                    wc, gc = pg[b, t] in COMMA_IDS, pp[b, t] in COMMA_IDS
                    if wc or gc:
                        c_com[0 if wc and gc else 1 if gc else 2] += 1
                    if lang in CASED_LANGS and cmk[b, t].any():
                        wcap, gcap = bool((cg[b, t] & cmk[b, t]).any()), bool((cp[b, t] & cmk[b, t]).any())
                        if wcap or gcap:
                            c_cap[0 if wcap and gcap else 1 if gcap else 2] += 1
        f1 = lambda c: 2 * c[0] / max(2 * c[0] + c[1] + c[2], 1)
        scores.extend([f1(c_end), f1(c_com)] + ([f1(c_cap)] if lang in CASED_LANGS else []))
    model.train()
    return sum(scores) / len(scores)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--work-dir", type=Path, default=OUT / "ft-work")
    ap.add_argument("--steps", type=int, default=4500)
    ap.add_argument("--threads", type=int, default=24)
    args = ap.parse_args()

    torch.set_num_threads(args.threads)
    args.work_dir.mkdir(parents=True, exist_ok=True)
    download_open_corpora(args.work_dir)
    sp = spm.SentencePieceProcessor(model_file=str(SPM_PATH))
    train_data, dev_data = build_corpora(args.work_dir, sp)
    dev_by_lang = {}
    for ex in dev_data:
        dev_by_lang.setdefault(ex["lang"], []).append(ex)

    model = load_from_onnx(UPSTREAM_ONNX)
    emb = list(model.word_embeddings.parameters())
    enc = [p for n, p in model.named_parameters() if not n.startswith("word_embeddings") and n.startswith(("bert_layers", "position_embeddings", "emb_ln", "token_type"))]
    dec = [p for n, p in model.named_parameters() if not n.startswith("word_embeddings") and not n.startswith(("bert_layers", "position_embeddings", "emb_ln", "token_type"))]
    opt = torch.optim.AdamW([
        {"params": emb, "lr": 1.5e-5, "weight_decay": 0.01},
        {"params": enc, "lr": 3.5e-5, "weight_decay": 0.01},
        {"params": dec, "lr": 1.0e-4, "weight_decay": 0.01},
    ])
    sched = torch.optim.lr_scheduler.LambdaLR(
        opt,
        lambda st: (st + 1) / 250 if st < 250 else 0.05 + 0.95 * 0.5 * (1.0 + math.cos(math.pi * (st - 250) / max(1, args.steps - 250))),
    )
    best_score, best_pt = evaluate_dev(model, dev_by_lang), args.work_dir / "best.pt"
    torch.save(model.state_dict(), best_pt)
    rng, idxs, cur, t0 = random.Random(2028), list(range(len(train_data))), 0, time.perf_counter()
    rng.shuffle(idxs)
    for step in range(1, args.steps + 1):
        if cur + 32 > len(idxs):
            rng.shuffle(idxs)
            cur = 0
        batch = [train_data[i] for i in idxs[cur:cur + 32]]
        cur += 32
        ids, mask, pre_y, post_y, seg_y, cap_y, cap_m, t_post, t_seg = collate(batch, rng, True)
        tf = (step <= args.steps // 2) or (rng.random() < 0.25)
        opt.zero_grad(set_to_none=True)
        with torch.amp.autocast("cpu", dtype=torch.bfloat16):
            pl_pre, pl_post, pl_seg, pl_cap = model.forward_logits(ids, mask, t_post if tf else None, t_seg if tf else None)
            loss = (
                F.cross_entropy(pl_post.reshape(-1, 16), post_y.reshape(-1), ignore_index=-100)
                + 0.5 * F.cross_entropy(pl_seg.reshape(-1, 2), seg_y.reshape(-1), ignore_index=-100)
                + 0.5 * F.cross_entropy(pl_pre.reshape(-1, 2), pre_y.reshape(-1), ignore_index=-100)
                + 3.5 * (F.binary_cross_entropy_with_logits(pl_cap, cap_y, reduction="none") * cap_m).sum() / cap_m.sum().clamp_min(1.0)
            )
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        opt.step()
        sched.step()
        if step % 500 == 0 or step == args.steps:
            sc = evaluate_dev(model, dev_by_lang)
            print(f"step {step}/{args.steps} ({(time.perf_counter() - t0)/60:.1f}m) dev_mean={sc:.4f}", flush=True)
            if sc > best_score:
                best_score = sc
                torch.save(model.state_dict(), best_pt)

    model.load_state_dict(torch.load(best_pt, map_location="cpu", weights_only=True))
    model.eval()
    fp32 = args.work_dir / "model.fp32.onnx"
    torch.onnx.export(
        model, (torch.tensor([[1, 10, 20, 30, 2]], dtype=torch.long),), str(fp32),
        input_names=["input_ids"],
        output_names=["pre_preds", "post_preds", "cap_preds", "seg_preds", "post_logits", "cap_probs"],
        dynamic_axes={k: {0: "B", 1: "T"} for k in ("input_ids", "pre_preds", "post_preds", "cap_preds", "seg_preds", "post_logits", "cap_probs")},
        opset_version=17, dynamo=False,
    )
    out_int8 = OUT / "model.int8.onnx"
    quantize_dynamic(fp32, out_int8, weight_type=QuantType.QInt8)
    with open(out_int8, "rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    print(f"{digest}  {out_int8.stat().st_size:>11}  {out_int8}")


if __name__ == "__main__":
    main()
