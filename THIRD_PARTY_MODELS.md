# Third-party models

This fork downloads the following models only when the user clicks **Download** in Settings.
They are stored in the app data folder and run locally; no audio leaves the device.

| Model | Used for | Licence | Source |
| --- | --- | --- | --- |
| Shruti (Tamil + English), 4-bit and int8 ONNX | Speech-to-text for Tamil, English and Tamil-English (FR-1) | Apache-2.0. Copyright 2026 Udgam Labs; a modified version of Cactus Whistle, copyright Cactus Compute | [udgamlabs/Shruti-ONNX](https://huggingface.co/udgamlabs/Shruti-ONNX), pinned revision in `frontend/src-tauri/resources/shruti_models.json` |
| pyannote segmentation-3.0 | Speaker turn detection (FR-5) | MIT | [pyannote/segmentation-3.0](https://huggingface.co/pyannote/segmentation-3.0); ONNX export from [csukuangfj/sherpa-onnx-pyannote-segmentation-3-0](https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0), pinned revision and SHA-256 in `frontend/src-tauri/src/diarization/models.rs` |
| 3D-Speaker CAM++ (VoxCeleb) | Speaker embeddings (FR-5, FR-7) | Apache-2.0 | [modelscope 3D-Speaker](https://github.com/modelscope/3D-Speaker); ONNX export from [csukuangfj/speaker-embedding-models](https://huggingface.co/csukuangfj/speaker-embedding-models), pinned revision and SHA-256 in `frontend/src-tauri/src/diarization/models.rs` |

When a Shruti model is downloaded, the app writes the upstream `NOTICE` text next to it as `NOTICE.txt`,
as the Apache-2.0 licence requires. The Shruti NOTICE also credits its training data (AI4Bharat IndicVoices,
Shrutilipi, NPTEL, Kathbath, ARTPARK-IISc Vaani, Mozilla Common Voice, LibriSpeech, Google FLEURS and others,
CC-BY-4.0 / CC0-1.0).

The diarization download also writes a `NOTICE.txt` crediting both models next to them.
