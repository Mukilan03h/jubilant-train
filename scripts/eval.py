#!/usr/bin/env python3
"""Evaluate transcripts and speaker labels the app produced against hand-made references.

Reads the meetings straight from the app's SQLite database (nothing is re-run here), so it measures
exactly what a user saw. Run it after recording or importing each test meeting in the app.

    python3 scripts/eval.py --db "<app data>/meeting_minutes.sqlite" --manifest eval/manifest.json \
        --out eval/results.md

Manifest (JSON list), paths relative to the manifest file:

    [{"id": "meet01", "meeting_id": "<id from the app>", "language": "ta",
      "ref_text": "meet01.txt", "ref_rttm": "meet01.rttm", "audio_seconds": 1260}]

* ``language``: "ta", "en" or "mixed" (only used to group the table).
* ``ref_text``: corrected transcript, plain text. Optional.
* ``ref_rttm``: reference speaker turns (RTTM ``SPEAKER`` lines). Optional.
* ``audio_seconds``: recording length, for the real-time factor; defaults to the last reference turn.

Metrics:

* WER on words and CER on characters (spaces removed), after Unicode NFC, lower-casing and removing
  punctuation. CER is the main number for Tamil script.
* DER (missed + false alarm + confusion) with a 0.25 s collar, from the transcript segments' times and
  speaker ids, with the optimal one-to-one speaker mapping. Overlapped reference speech counts per speaker.
* Speaker-attributed accuracy: share of transcript words whose segment's speaker maps to the reference
  speaker who talks most during that segment.
* Diarization real-time factor from the ``diarization_runs`` row (wall time / audio length).

Peak RAM is not recorded by the app; measure it with an OS tool while diarization runs.
Requires numpy. Uses scipy (optimal mapping) and rapidfuzz (fast edit distance) when installed.
Use synthetic or consented recordings only, and do not commit private transcripts.
"""

from __future__ import annotations

import argparse
import itertools
import json
import sqlite3
import sys
import unicodedata
from datetime import datetime
from pathlib import Path

import numpy as np

FRAME = 0.01  # seconds


# ---------------------------------------------------------------- text


def normalise(text: str) -> str:
    text = unicodedata.normalize("NFC", text).lower()
    # Drop punctuation and symbols; keep letters, combining marks (Tamil vowel signs) and digits.
    kept = "".join(c if not unicodedata.category(c)[0] in "PS" else " " for c in text)
    return " ".join(kept.split())


def edit_distance(ref: list, hyp: list) -> int:
    try:
        from rapidfuzz.distance import Levenshtein

        return Levenshtein.distance(ref, hyp)
    except ImportError:
        pass
    if len(ref) * len(hyp) > 50_000_000:
        print("  (slow: install rapidfuzz for long transcripts)", file=sys.stderr)
    prev = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        cur = [i] + [0] * len(hyp)
        for j, h in enumerate(hyp, 1):
            cur[j] = min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (r != h))
        prev = cur
    return prev[-1]


def wer_cer(ref_text: str, hyp_text: str) -> tuple[float, float]:
    ref, hyp = normalise(ref_text), normalise(hyp_text)
    rw, hw = ref.split(), hyp.split()
    rc, hc = list(ref.replace(" ", "")), list(hyp.replace(" ", ""))
    wer = edit_distance(rw, hw) / max(len(rw), 1)
    cer = edit_distance(rc, hc) / max(len(rc), 1)
    return wer, cer


# ---------------------------------------------------------------- speakers


def load_rttm(path: Path) -> list[tuple[float, float, str]]:
    turns = []
    for line in path.read_text(encoding="utf-8").splitlines():
        f = line.split()
        if len(f) >= 8 and f[0] == "SPEAKER":
            start, dur = float(f[3]), float(f[4])
            turns.append((start, start + dur, f[7]))
    return turns


def _frames(turns, n, labels):
    m = np.zeros((n, len(labels)), dtype=bool)
    for s, e, k in turns:
        m[int(round(s / FRAME)) : int(round(e / FRAME)), labels.index(k)] = True
    return m


def best_mapping(cost: np.ndarray) -> list[tuple[int, int]]:
    """Maximum-weight one-to-one mapping of rows (reference) to columns (hypothesis)."""
    if cost.size == 0:
        return []
    try:
        from scipy.optimize import linear_sum_assignment

        r, c = linear_sum_assignment(-cost)
        return list(zip(r.tolist(), c.tolist()))
    except ImportError:
        pass
    rows, cols = cost.shape
    if min(rows, cols) <= 7:
        best, best_pairs = -1, []
        if rows <= cols:
            for perm in itertools.permutations(range(cols), rows):
                v = sum(cost[i, j] for i, j in enumerate(perm))
                if v > best:
                    best, best_pairs = v, list(enumerate(perm))
        else:
            for perm in itertools.permutations(range(rows), cols):
                v = sum(cost[i, j] for j, i in enumerate(perm))
                if v > best:
                    best, best_pairs = v, [(i, j) for j, i in enumerate(perm)]
        return best_pairs
    print("  (install scipy: greedy speaker mapping used)", file=sys.stderr)
    pairs, used_r, used_c = [], set(), set()
    for i, j in sorted(np.ndindex(*cost.shape), key=lambda ij: -cost[ij]):
        if i not in used_r and j not in used_c:
            pairs.append((i, j))
            used_r.add(i)
            used_c.add(j)
    return pairs


def der(ref, hyp, collar=0.25):
    """Frame-level DER. Returns the metrics and the mapping hypothesis label -> reference label."""
    end = max([e for _, e, _ in ref] + [e for _, e, _ in hyp] + [0.0])
    n = int(end / FRAME) + 2
    rl = sorted({k for *_, k in ref})
    hl = sorted({k for *_, k in hyp})
    R, H = _frames(ref, n, rl), _frames(hyp, n, hl)
    mask = np.ones(n, dtype=bool)
    if collar > 0:
        c = int(round(collar / FRAME))
        for s, e, _ in ref:
            for b in (int(round(s / FRAME)), int(round(e / FRAME))):
                mask[max(0, b - c) : b + c] = False
    R, H = R[mask], H[mask]
    nref, nhyp = R.sum(1), H.sum(1)
    total = max(int(nref.sum()), 1)
    miss = int(np.maximum(nref - nhyp, 0).sum())
    fa = int(np.maximum(nhyp - nref, 0).sum())
    overlap = R.T.astype(np.int64) @ H.astype(np.int64)
    pairs = best_mapping(overlap)
    correct = sum(int(overlap[i, j]) for i, j in pairs)
    conf = int(np.minimum(nref, nhyp).sum()) - correct
    mapping = {hl[j]: rl[i] for i, j in pairs}
    return {
        "der": (miss + fa + conf) / total,
        "miss": miss / total,
        "false_alarm": fa / total,
        "confusion": conf / total,
        "ref_speakers": len(rl),
        "hyp_speakers": len(hl),
    }, mapping


def speaker_attributed_accuracy(segments, ref, mapping) -> float | None:
    """Share of words whose segment's speaker maps to the reference speaker who talks most in it."""
    right = total = 0
    for s in segments:
        if s["start"] is None or s["end"] is None:
            continue
        words = len(normalise(s["text"]).split())
        if not words:
            continue
        talk = {}
        for rs, re_, k in ref:
            o = min(re_, s["end"]) - max(rs, s["start"])
            if o > 0:
                talk[k] = talk.get(k, 0.0) + o
        if not talk:
            continue
        total += words
        if s["speaker"] is not None and mapping.get(s["speaker"]) == max(talk, key=talk.get):
            right += words
    return right / total if total else None


# ---------------------------------------------------------------- database


def load_meeting(db: sqlite3.Connection, meeting_id: str):
    cols = {r[1] for r in db.execute("PRAGMA table_info(transcripts)")}
    speaker = "speaker_id" if "speaker_id" in cols else "NULL"
    engine = "engine" if "engine" in cols else "NULL"
    rows = db.execute(
        f"SELECT transcript, audio_start_time, audio_end_time, {speaker}, {engine} FROM transcripts "
        "WHERE meeting_id = ? ORDER BY audio_start_time, timestamp",
        (meeting_id,),
    ).fetchall()
    segments = [{"text": r[0] or "", "start": r[1], "end": r[2], "speaker": r[3], "engine": r[4]} for r in rows]
    run = None
    if db.execute("SELECT 1 FROM sqlite_master WHERE name = 'diarization_runs'").fetchone():
        run = db.execute(
            "SELECT status, started_at, finished_at FROM diarization_runs WHERE meeting_id = ?", (meeting_id,)
        ).fetchone()
    return segments, run


def seconds_between(a: str, b: str) -> float:
    return (datetime.fromisoformat(b.replace("Z", "+00:00")) - datetime.fromisoformat(a.replace("Z", "+00:00"))).total_seconds()


# ---------------------------------------------------------------- report


def evaluate(db_path: Path, manifest_path: Path, collar: float) -> list[dict]:
    items = json.loads(manifest_path.read_text(encoding="utf-8"))
    base = manifest_path.parent
    db = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    results = []
    for item in items:
        segments, run = load_meeting(db, item["meeting_id"])
        row = {"id": item["id"], "language": item.get("language", ""), "segments": len(segments)}
        engines = sorted({s["engine"] for s in segments if s["engine"]})
        row["engine"] = "+".join(engines) or "?"
        if not segments:
            row["error"] = "meeting not found or empty"
            results.append(row)
            continue
        if item.get("ref_text"):
            hyp = " ".join(s["text"] for s in segments)
            row["wer"], row["cer"] = wer_cer((base / item["ref_text"]).read_text(encoding="utf-8"), hyp)
        ref = load_rttm(base / item["ref_rttm"]) if item.get("ref_rttm") else None
        hyp_turns = [(s["start"], s["end"], s["speaker"]) for s in segments if s["speaker"] and s["start"] is not None and s["end"] is not None]
        if ref and hyp_turns:
            metrics, mapping = der(ref, hyp_turns, collar)
            row.update(metrics)
            row["speaker_accuracy"] = speaker_attributed_accuracy(segments, ref, mapping)
        elif ref:
            row["note"] = "no speaker labels"
        audio = item.get("audio_seconds") or (max(e for _, e, _ in ref) if ref else None)
        if run and run[0] == "completed" and run[2] and audio:
            row["diarization_rtf"] = seconds_between(run[1], run[2]) / audio
        results.append(row)
    return results


def pct(v):
    return "" if v is None else f"{100 * v:.1f} %"


def to_markdown(results: list[dict], collar: float) -> str:
    head = "| Meeting | Lang | Engine | WER | CER | DER | Miss | FA | Confusion | Speakers (hyp/ref) | Speaker-attributed acc. | Diarization RTF |"
    lines = [
        "# Evaluation results",
        "",
        f"DER collar {collar} s. Generated by `scripts/eval.py` from the app database.",
        "",
        head,
        "|" + " --- |" * (head.count("|") - 1),
    ]
    for r in results:
        if "error" in r:
            lines.append(f"| {r['id']} | {r['language']} | | {r['error']} |" + " |" * 8)
            continue
        spk = f"{r['hyp_speakers']}/{r['ref_speakers']}" if "hyp_speakers" in r else r.get("note", "")
        rtf = f"{r['diarization_rtf']:.3f}" if "diarization_rtf" in r else ""
        lines.append(
            f"| {r['id']} | {r['language']} | {r['engine']} | {pct(r.get('wer'))} | {pct(r.get('cer'))} | "
            f"{pct(r.get('der'))} | {pct(r.get('miss'))} | {pct(r.get('false_alarm'))} | {pct(r.get('confusion'))} | "
            f"{spk} | {pct(r.get('speaker_accuracy'))} | {rtf} |"
        )
    lines += ["", "Peak RAM is not recorded by the app; measure it separately.", ""]
    return "\n".join(lines)


def self_test() -> None:
    assert normalise("Hello, World!  ") == "hello world"
    assert normalise("வணக்கம்.") == "வணக்கம்"  # vowel signs and virama are kept
    assert wer_cer("a b c d", "a x c") == (0.5, 0.5)
    ref = [(0.0, 10.0, "A"), (10.0, 20.0, "B")]
    m, mapping = der(ref, [(0.0, 10.0, "S2"), (10.0, 20.0, "S1")], collar=0)
    assert m["der"] == 0 and mapping == {"S2": "A", "S1": "B"}, (m, mapping)
    m, _ = der(ref, [(0.0, 20.0, "S1")], collar=0)
    assert abs(m["confusion"] - 0.5) < 1e-6 and m["miss"] == 0, m
    segs = [{"text": "one two", "start": 1.0, "end": 3.0, "speaker": "S2"}, {"text": "three", "start": 12.0, "end": 13.0, "speaker": "S2"}]
    assert abs(speaker_attributed_accuracy(segs, ref, {"S2": "A"}) - 2 / 3) < 1e-9
    print("self-test passed")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--db", type=Path)
    ap.add_argument("--manifest", type=Path)
    ap.add_argument("--out", type=Path, help="write a Markdown table here (and JSON next to it)")
    ap.add_argument("--collar", type=float, default=0.25)
    ap.add_argument("--self-test", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return
    if not a.db or not a.manifest:
        ap.error("--db and --manifest are required")
    results = evaluate(a.db, a.manifest, a.collar)
    md = to_markdown(results, a.collar)
    if a.out:
        a.out.parent.mkdir(parents=True, exist_ok=True)
        a.out.write_text(md, encoding="utf-8")
        a.out.with_suffix(".json").write_text(json.dumps(results, indent=1, ensure_ascii=False), encoding="utf-8")
    print(md)


if __name__ == "__main__":
    main()
