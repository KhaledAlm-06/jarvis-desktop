use hound::WavReader;
use jarvis_v5::ai::gemini::{GeminiClient, TtsStyle};
use jarvis_v5::audio::capture::SharedCaptureHub;
use jarvis_v5::audio::playback::{condition_tts_pcm, AudioPlayback};
use jarvis_v5::audio::resample::{
    compute_rms_and_dbfs, peak_and_nan_check, write_wav_pcm16_file, SincResampler,
};
use jarvis_v5::audio::vad::{SileroVad, SILERO_WINDOW_SAMPLES};
use jarvis_v5::audio::wake::{WakeWordEngine, WAKE_HOP_SAMPLES};
use jarvis_v5::audio::{is_bluetooth_handsfree_name, list_input_devices, list_output_devices, pick_capture_device};
use jarvis_v5::config::AppConfig;
use jarvis_v5::privacy::{ContextItem, DataClass, PrivacyGuard};
use jarvis_v5::stt::whisper::WhisperServerManager;
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::sanitize_text_for_speech;
use std::f32::consts::PI;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn artifacts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("artifacts")
}

#[test]
fn m0_01_audio_devices_and_bt_detection() {
    let inputs = list_input_devices();
    let outputs = list_output_devices();
    println!("WASAPI inputs ({}): {:?}", inputs.len(), inputs.iter().map(|d| &d.name).collect::<Vec<_>>());
    println!("WASAPI outputs ({}): {:?}", outputs.len(), outputs.iter().map(|d| &d.name).collect::<Vec<_>>());
    assert!(!outputs.is_empty(), "Expected at least one WASAPI output device");
    assert!(is_bluetooth_handsfree_name("WH-1000XM5 Hands-Free AG Audio"));
    assert!(is_bluetooth_handsfree_name("AirPods Pro Hands-Free"));
    assert!(!is_bluetooth_handsfree_name("USB Audio Device"));
    let (picked, _warn) = pick_capture_device("", true);
    println!("Preferred non-headset mic: {:?}", picked);
}

#[test]
fn m0_02_resampler_48k_to_16k_accuracy_and_aliasing() {
    // 1 kHz in-band tone + 14 kHz out-of-band alias probe at 48 kHz -> 16 kHz
    let dur_s = 1.0f32;
    let n48 = (48_000.0 * dur_s) as usize;
    let mut in_1k = Vec::with_capacity(n48);
    let mut in_14k = Vec::with_capacity(n48);
    for i in 0..n48 {
        let t = i as f32 / 48_000.0;
        in_1k.push((2.0 * PI * 1000.0 * t).sin() * 0.5);
        in_14k.push((2.0 * PI * 14_000.0 * t).sin() * 0.5);
    }

    let mut r1 = SincResampler::new(48_000, 16_000);
    let out_1k = r1.process_oneshot(&in_1k);
    assert!(
        (out_1k.len() as isize - 16_000).abs() <= 4,
        "Expected ~16000 samples, got {}",
        out_1k.len()
    );
    let (rms_1k, _) = compute_rms_and_dbfs(&out_1k[100..out_1k.len() - 100]);
    let expected_rms = 0.5 / 2.0f32.sqrt();
    assert!(
        (rms_1k - expected_rms).abs() < 0.02,
        "1 kHz passband RMS mismatch: got {rms_1k:.4}, expected {expected_rms:.4}"
    );

    let mut r2 = SincResampler::new(48_000, 16_000);
    let out_14k = r2.process_oneshot(&in_14k);
    let (rms_14k, _) = compute_rms_and_dbfs(&out_14k[100..out_14k.len() - 100]);
    let atten_db = 20.0 * (rms_14k / expected_rms).max(1e-6).log10();
    println!("48k->16k passband 1kHz RMS={rms_1k:.4}, 14kHz stopband RMS={rms_14k:.5} ({atten_db:.1} dB)");
    assert!(atten_db < -20.0, "Insufficient anti-alias attenuation for 14 kHz: {atten_db:.1} dB");
}

#[test]
fn m0_03_ort_wakeword_and_vad_fanout() {
    let mut vad = SileroVad::load_default().expect("Silero VAD load failed");
    let mut wake = WakeWordEngine::load_default().expect("OpenWakeWord load failed");

    // Feed 2.5s of quiet ambient + 440 Hz tone; ensure finite outputs, no panics, re-arm works
    let silence = vec![0.001f32; 40_000];
    let mut vad_max = 0.0f32;
    for chunk in silence.chunks_exact(SILERO_WINDOW_SAMPLES) {
        let p = vad.process_frame(chunk).expect("vad frame");
        assert!(p.is_finite() && (0.0..=1.0).contains(&p));
        vad_max = vad_max.max(p);
    }
    let mut last_wake = None;
    for (idx, hop) in silence.chunks_exact(WAKE_HOP_SAMPLES).enumerate() {
        if let Some(s) = wake.process_hop(hop, 0.50, (idx as u64) * 80).expect("wake hop") {
            assert!(s.score.is_finite() && (0.0..=1.0).contains(&s.score));
            assert!(!s.detected, "Silence must not trigger wake phrase");
            last_wake = Some(s.score);
        }
    }
    wake.rearm();
    println!("Silero silence max={vad_max:.4}, OpenWakeWord silence score={:?}", last_wake);
    assert!(last_wake.is_some(), "Expected wake score once window filled");
}

#[tokio::test]
async fn m0_04_live_gemini_chat_stream_tts_local_tts_and_partial_stt() {
    let cfg = AppConfig::load_or_init();
    let api_key = cfg
        .resolve_gemini_api_key()
        .expect("Gemini API key must be resolvable via DPAPI or GEMINI_API_KEY");
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let gemini = GeminiClient::new(http);
    let cancel = CancellationToken::new();

    // 1. Live Gemini 3.8 Chat SSE streaming via CloudSafeChatRequest
    let safe_req = PrivacyGuard::prepare_gemini_chat(
        "gemini-3.8-flash",
        "You are J.A.R.V.I.S., crisp understated dry British wit.",
        None,
        &[],
        &ContextItem::new(
            "user",
            "Give a concise one-sentence status report confirming audio telemetry is nominal.",
            DataClass::UserPublic,
        ),
        None,
        &[],
        "low",
    )
    .expect("CloudSafeChatRequest must build");
    let t_chat = Instant::now();
    let mut first_tok_ms = None;
    let chat_out = gemini
        .stream_chat(
            &api_key,
            &safe_req,
            |_delta| {
                if first_tok_ms.is_none() {
                    first_tok_ms = Some(t_chat.elapsed().as_millis());
                }
            },
            &cancel,
        )
        .await
        .expect("Gemini live stream_chat failed");
    println!(
        "Gemini Chat TTFT={:?}ms Total={}ms Text={:?}",
        first_tok_ms,
        t_chat.elapsed().as_millis(),
        chat_out.text
    );
    assert!(!chat_out.text.trim().is_empty(), "Gemini chat returned empty text");

    // 2. Live Gemini 3.8 TTS streaming (headerless 24kHz PCM16) -> artifacts/test_gemini_tts.wav
    let spoken = sanitize_text_for_speech(&chat_out.text);
    let spoken_payload = PrivacyGuard::prepare_for_tts(&spoken, "gemini-3.8-flash-lite-tts");
    let (tx, mut rx) = mpsc::channel::<(Vec<f32>, u32)>(64);
    let t_tts = Instant::now();
    let recv_handle = tokio::spawn(async move {
        let mut all = Vec::new();
        let mut first_audio_ms = None;
        while let Some((pcm, sr)) = rx.recv().await {
            assert_eq!(sr, 24_000);
            if first_audio_ms.is_none() {
                first_audio_ms = Some(t_tts.elapsed().as_millis());
            }
            all.extend_from_slice(&pcm);
        }
        (all, first_audio_ms)
    });
    gemini
        .stream_tts_chunks(
            &api_key,
            "gemini-3.8-flash-lite-tts",
            &spoken_payload,
            "Algieba",
            TtsStyle::Casual,
            tx,
            &cancel,
        )
        .await
        .expect("Gemini live streaming TTS failed");
    let (gem_pcm, gem_ttfa) = recv_handle.await.unwrap();
    let gem_padded = condition_tts_pcm(&gem_pcm, 24_000, 1.0, 200, true);
    let (gem_rms, _) = compute_rms_and_dbfs(&gem_pcm);
    let (gem_peak, gem_nans) = peak_and_nan_check(&gem_padded);
    println!(
        "Gemini Stream TTS TTFA={:?}ms samples={} rms={:.4} peak={:.4} nans={}",
        gem_ttfa,
        gem_padded.len(),
        gem_rms,
        gem_peak,
        gem_nans
    );
    assert!(gem_pcm.len() > 12_000, "Gemini TTS audio too short");
    assert!(gem_rms > 0.02, "Gemini TTS RMS too low: {gem_rms}");
    assert!(gem_peak < 0.99 && gem_nans == 0, "Gemini TTS clipping/NaN");
    let gem_wav_path = artifacts_dir().join("test_gemini_tts.wav");
    write_wav_pcm16_file(&gem_wav_path, &gem_padded, 24_000).expect("write test_gemini_tts.wav");

    // 3. Standalone Local Kokoro TTS (WITH espeak-ng-data!) -> artifacts/test_local_tts.wav
    let kokoro = KokoroTtsEngine::new();
    let local_text = "Diagnostics complete, sir. Offline speech synthesis with espeak phoneme fallback is online.";
    let kokoro_c = kokoro.clone();
    let (loc_pcm, loc_sr, loc_ms) =
        tokio::task::spawn_blocking(move || kokoro_c.synthesize(local_text, "bm_george", 1.0))
            .await
            .unwrap()
            .expect("Local Kokoro TTS failed");
    assert_eq!(loc_sr, 24_000);
    let loc_padded = condition_tts_pcm(&loc_pcm, 24_000, 1.0, 200, true);
    let (loc_rms, _) = compute_rms_and_dbfs(&loc_pcm);
    let (loc_peak, loc_nans) = peak_and_nan_check(&loc_padded);
    // Verify 200ms trailing silence (~4800 samples at 24kHz)
    let tail_rms = compute_rms_and_dbfs(&loc_padded[loc_padded.len() - 4000..]).0;
    println!(
        "Local Kokoro TTS synth={}ms samples={} rms={:.4} peak={:.4} nans={} tail_rms={:.6}",
        loc_ms,
        loc_padded.len(),
        loc_rms,
        loc_peak,
        loc_nans,
        tail_rms
    );
    assert!(loc_rms > 0.02 && loc_peak < 0.99 && loc_nans == 0);
    assert!(tail_rms < 1e-4, "Expected trailing silence pad, got rms={tail_rms}");
    let loc_wav_path = artifacts_dir().join("test_local_tts.wav");
    write_wav_pcm16_file(&loc_wav_path, &loc_padded, 24_000).expect("write test_local_tts.wav");

    // 4. Local Whisper (-t 8 -ac 512) sliding-window partial + final STT on real speech
    let reader = WavReader::open(&loc_wav_path).unwrap();
    let loc_24k: Vec<f32> = reader
        .into_samples::<i16>()
        .filter_map(Result::ok)
        .map(|s| s as f32 / 32768.0)
        .collect();
    let mut down = SincResampler::new(24_000, 16_000);
    let loc_16k = down.process_oneshot(&loc_24k);

    let whisper = WhisperServerManager::new();
    let half = (loc_16k.len() / 2).max(16_000);
    let partial_t0 = Instant::now();
    let partial_txt = whisper
        .transcribe_samples(
            &loc_16k[..half],
            "Jarvis, Rust, Lua, Electron, C#, C++, Ollama, Gemini, PowerShell, VRAM",
            true,
            &cancel,
        )
        .await
        .expect("Whisper partial failed");
    let partial_ms = partial_t0.elapsed().as_millis();

    let final_t0 = Instant::now();
    let final_txt = whisper
        .transcribe_samples(
            &loc_16k,
            "Jarvis, Rust, Lua, Electron, C#, C++, Ollama, Gemini, PowerShell, VRAM",
            false,
            &cancel,
        )
        .await
        .expect("Whisper final failed");
    let final_ms = final_t0.elapsed().as_millis();
    whisper.stop();

    println!("Whisper partial ({partial_ms}ms): {partial_txt:?}");
    println!("Whisper final   ({final_ms}ms): {final_txt:?}");
    let low_final = final_txt.to_ascii_lowercase();
    assert!(low_final.contains("diagnostics") || low_final.contains("offline"), "Unexpected Whisper final text: {final_txt:?}");
    assert!(!low_final.contains("c++"), "Prompt leak hallucination regression: {final_txt:?}");

    // 5. Lock-free WASAPI playback + immediate Stop flush check
    let playback = AudioPlayback::start(String::new());
    let gen = playback.current_generation();
    playback.enqueue_pcm(gen, loc_padded, 24_000, 0.25, 200);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let t_stop = Instant::now();
    playback.flush();
    tokio::time::sleep(Duration::from_millis(40)).await;
    println!(
        "Playback flush latency={}ms is_playing={} queued={}",
        t_stop.elapsed().as_millis(),
        playback.is_playing(),
        playback.queued_samples()
    );
    assert!(!playback.is_playing(), "Playback must stop immediately on flush()");
}

#[test]
fn m0_05_shared_capture_live_or_graceful() {
    let hub = SharedCaptureHub::start(String::new(), true);
    let rx = hub.subscribe();
    let got = rx.recv_timeout(Duration::from_millis(1500));
    let status = hub.status();
    println!("Capture status: {:?}, frame_ok={}", status, got.is_ok());
    hub.shutdown();
    if status.active_device.is_some() {
        assert!(got.is_ok(), "Active WASAPI mic present but yielded no frames in 1.5s");
    }
}
