#!/usr/bin/env python3
"""Write Python reference transcripts for the Rust Shruti port's parity test.

The Rust decoder in frontend/src-tauri/src/shruti_engine/model.rs is a port of the `shruti_onnx`
0.2.0 package published in the udgamlabs/Shruti-ONNX repository (packages/shruti_onnx-0.2.0-py3-none-any.whl).
This script runs that package on a set of 16 kHz WAV clips and writes, per clip:
beam (5-beam search), greedy, forced_en (language="en") and lang (detected language).

    pip install onnxruntime numpy soundfile <path or URL to shruti_onnx-0.2.0-py3-none-any.whl>
    python scripts/shruti_reference.py <model dir, e.g. .../ta/onnx-int8> ref.json clips/*.wav

Then run the Rust test against the same files:

    SHRUTI_TEST_MODEL_DIR=<model dir> SHRUTI_TEST_REF=ref.json SHRUTI_TEST_CLIPS=<clips dir> \
        cargo test -p meetily --lib shruti_engine::model::tests::matches_python_reference

Use synthetic or public clips (e.g. FLEURS), never private meeting audio.
"""
import argparse
import json
import os
import sys
import time


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("model_dir", help="folder with frontend.onnx, encoder.onnx, decoder.onnx and shruti.json")
    ap.add_argument("out", help="output JSON path")
    ap.add_argument("clips", nargs="+", help="16 kHz mono WAV files")
    ap.add_argument("--threads", type=int, default=4)
    args = ap.parse_args(argv)

    try:
        from shruti_onnx import Shruti
    except ImportError:
        sys.exit("shruti_onnx is not installed: pip install the wheel from the Shruti-ONNX repository (see --help)")

    asr = Shruti(args.model_dir, threads=args.threads)
    results = {}
    for path in args.clips:
        start = time.time()
        beam = asr.transcribe(path)
        greedy = asr.transcribe(path, beams=1)
        forced_en = asr.transcribe(path, language="en")
        results[os.path.basename(path)] = {
            "beam": beam["text"],
            "lang": beam["language"],
            "greedy": greedy["text"],
            "forced_en": forced_en["text"],
        }
        print(f"{os.path.basename(path)}\t{beam['language']}\t{time.time() - start:.2f}s", flush=True)

    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(results, f, ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
