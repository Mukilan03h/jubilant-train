#!/usr/bin/env python3
"""Generate frontend/src-tauri/resources/shruti_models.json from the Shruti-ONNX MANIFEST.json.

The app downloads Shruti models only from the pinned revision in that catalog and checks every file's
size and SHA-256 against it. To add a language or move to a new revision:

    python scripts/gen_shruti_catalog.py --revision <commit sha> --languages ta [hi ...]

MANIFEST.json is fetched from the pinned revision (or read with --manifest <path>). This script makes
network calls; the app itself never does except when the user clicks Download.
"""
import argparse
import json
import os
import urllib.request

REPO = "udgamlabs/Shruti-ONNX"
VARIANTS = {"4bit": ("onnx", 1000), "int8": ("onnx-int8", 120)}  # dir, approximate RAM in MB while loaded
FILES = ("frontend.onnx", "encoder.onnx", "decoder.onnx", "shruti.json")
NAMES = {"as": "Assamese", "bn": "Bengali", "gu": "Gujarati", "hi": "Hindi", "kn": "Kannada", "ml": "Malayalam",
         "mr": "Marathi", "or": "Odia", "pa": "Punjabi", "ta": "Tamil", "te": "Telugu", "ur": "Urdu"}
OUT = os.path.join(os.path.dirname(__file__), "..", "frontend", "src-tauri", "resources", "shruti_models.json")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--revision", required=True, help="full commit sha of the Hugging Face repository")
    ap.add_argument("--languages", nargs="+", default=["ta"])
    ap.add_argument("--manifest", help="local MANIFEST.json instead of downloading it")
    ap.add_argument("--out", default=OUT)
    args = ap.parse_args(argv)

    base = f"https://huggingface.co/{REPO}/resolve/{args.revision}"
    if args.manifest:
        with open(args.manifest, encoding="utf-8") as f:
            manifest = json.load(f)
    else:
        with urllib.request.urlopen(f"{base}/MANIFEST.json", timeout=60) as r:
            manifest = json.load(r)

    languages = []
    for code in args.languages:
        variants = {}
        for variant, (folder, ram) in VARIANTS.items():
            files = []
            for name in FILES:
                key = f"{code}/{folder}/{name}"
                if key not in manifest:
                    raise SystemExit(f"{key} is not in MANIFEST.json at {args.revision}")
                files.append({"path": name, "bytes": manifest[key]["bytes"], "sha256": manifest[key]["sha256"]})
            variants[variant] = {"dir": f"{code}/{folder}", "approxRamMb": ram, "files": files}
        name = NAMES.get(code, code)
        languages.append({"code": code, "name": name, "displayName": f"Shruti ({name} + English)", "variants": variants})

    catalog = {
        "schema": 1,
        "repository": REPO,
        "revision": args.revision,
        "baseUrl": base,
        "license": "Apache-2.0 (Udgam Labs, based on Cactus Whistle). Keep the NOTICE file.",
        "languages": languages,
    }
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(catalog, f, indent=2)
        f.write("\n")
    print(f"wrote {os.path.normpath(args.out)}")


if __name__ == "__main__":
    main()
