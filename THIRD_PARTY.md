# Third-Party Notices & Model Licenses (`THIRD_PARTY.md`)

All third-party binaries and ML model weights are downloaded at setup time via `scripts/setup.ps1` with pinned SHA-256 checksums and are **not redistributed** inside this Git repository.

## Pre-Trained Models & Runtime Binaries (Downloaded on Setup)

| Component | Upstream Project | License | Redistribution Rule | Notes |
|---|---|---|---|---|
| **openWakeWord models** (`melspectrogram.onnx`, `embedding_model.onnx`, `hey_jarvis_v0.1.onnx`) | `dscripka/openWakeWord` | **CC BY-NC-SA 4.0** (pre-trained wake weights) / Apache-2.0 (framework) | **Downloaded on setup — NOT redistributed in repo** (non-commercial restriction on pre-trained speech models) | CPU-only wake-word detection |
| **Silero VAD v5** (`silero_vad.onnx`) | `snakers4/silero-vad` | MIT | Downloaded on setup | CPU-only voice activity detection |
| **whisper.cpp** (`whisper-server.exe`, `whisper.dll`, `ggml*.dll`, `ggml-small.en-q5_1.bin`) | `ggerganov/whisper.cpp` | MIT | Downloaded on setup | Local CPU speech-to-text |
| **Kokoro v1.0** (`model.onnx`, `voices.bin`, `tokens.txt`, `lexicon-*.txt`) & **sherpa-onnx** | `hexgrad/Kokoro-82M` / `k2-fsa/sherpa-onnx` | Apache-2.0 | Downloaded on setup | Offline CPU TTS fallback |
| **ONNX Runtime** (`onnxruntime.dll`) | `microsoft/onnxruntime` | MIT | Downloaded on setup | CPU execution provider |
| **Everything CLI** (`es.exe`, optional) | voidtools | Freeware | Optional host tool | Fallback to parallel native Rust walker when absent |

## Core Rust Crate Dependencies (`Cargo.toml`)
- `tauri` v2 (MIT / Apache-2.0) — Windows WebView2 HUD + Tray
- `tokio` / `tokio-util` / `reqwest` / `serde` / `serde_json` (MIT / Apache-2.0)
- `cpal` / `ringbuf` / `hound` (Apache-2.0 / MIT) — WASAPI audio + lock-free ring buffer + WAV
- `sonora-aec3` (BSD-3-Clause) — pure-Rust WebRTC AEC3 acoustic echo canceller
- `ort` v2.0.0-rc.15 (MIT / Apache-2.0) — dynamic ONNX Runtime bindings
- `rusqlite` bundled SQLite (MIT + Public Domain SQLite)
- `windows-sys` / `chrono` / `uuid` / `base64` / `libloading` / `sha2` (MIT / Apache-2.0)
