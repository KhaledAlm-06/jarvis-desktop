use base64::{engine::general_purpose::STANDARD as B64, Engine};
use jarvis_v5::ai::gemini::{GeminiClient, TtsStyle};
use jarvis_v5::audio::playback::{condition_tts_pcm, AudioPlayback};
use jarvis_v5::audio::resample::{compute_rms_and_dbfs, peak_and_nan_check, SincResampler};
use jarvis_v5::config::AppConfig;
use jarvis_v5::diag;
use jarvis_v5::privacy::read_recent_external_audit;
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::pipeline::{normalize_kokoro_loudness, TtsCoordinator};
use jarvis_v5::turn::{JarvisState, TriggerSource, TurnEngine};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn srgb_to_linear(c: u8) -> f64 {
    let s = c as f64 / 255.0;
    if s <= 0.03928 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(hex: &str) -> f64 {
    let h = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&h[0..2], 16).unwrap();
    let g = u8::from_str_radix(&h[2..4], 16).unwrap();
    let b = u8::from_str_radix(&h[4..6], 16).unwrap();
    0.2126 * srgb_to_linear(r) + 0.7152 * srgb_to_linear(g) + 0.0722 * srgb_to_linear(b)
}

fn contrast_ratio(fg: &str, bg: &str) -> f64 {
    let l1 = luminance(fg);
    let l2 = luminance(bg);
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn s1_01_alabaster_beige_wcag_aa_contrast() {
    let light_surfaces = ["#F2F2F0", "#F6F7F3", "#F8F9F6", "#FAFAFB", "#FCFCF8", "#FFFFFF", "#F5F6F2", "#F4EFE6", "#EAE3D5"];
    let light_inks = [
        ("--text", "#18181B"),
        ("--text-dim", "#4A4A50"),
        ("--muted", "#57575F"),
        ("--accent", "#7A5C38"),
        ("--ok", "#156A3E"),
        ("--danger", "#B91C1C"),
    ];
    for bg in light_surfaces {
        for (name, fg) in light_inks {
            let ratio = contrast_ratio(fg, bg);
            assert!(
                ratio >= 4.5,
                "WCAG AA contrast failure for {name} ({fg}) on {bg}: {ratio:.2}:1 (< 4.5)"
            );
        }
    }
    let warn_ratio = contrast_ratio("#92400E", "#FEF3C7");
    assert!(warn_ratio >= 4.5, "Warning pill contrast failed: {warn_ratio:.2}:1");
    let dark_ratio = contrast_ratio("#9AA3B8", "#101115");
    assert!(dark_ratio >= 4.5, "Dark muted text contrast failed: {dark_ratio:.2}:1");
    println!("WCAG_AA_LIGHT_MIN=verified >= 4.5:1 across all 9 surfaces x 6 inks + warn/dark");
}

#[tokio::test]
async fn s1_02_twenty_consecutive_gemini_tts_replies_and_clean_wav_analysis() {
    diag::clear();
    // Serve valid 24kHz PCM16 SSE frames over a local mock Gemini server so 20 consecutive replies
    // test the full TtsCoordinator + GeminiClient + AudioPlayback pipeline without burning 20 RPD Free Tier quota.
    let mut pcm16 = Vec::<u8>::with_capacity(24_000);
    for i in 0..12_000 {
        let s = ((2.0 * std::f32::consts::PI * 330.0 * (i as f32 / 24_000.0)).sin() * 0.25 * 32_767.0) as i16;
        pcm16.extend_from_slice(&s.to_le_bytes());
    }
    let b64_audio = B64.encode(&pcm16);
    let sse_body = format!(
        "data: {{\"event_type\":\"step.delta\",\"delta\":{{\"type\":\"audio\",\"data\":\"{b64_audio}\"}}}}\n\n\
         data: [DONE]\n\n"
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sse_c = sse_body.clone();
    let srv = tokio::spawn(async move {
        for _ in 0..25 {
            if let Ok((mut sock, _)) = listener.accept().await {
                let b = sse_c.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        b.len(),
                        b
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        }
    });

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let gemini = GeminiClient::with_base_url(http, format!("http://127.0.0.1:{port}"));
    let kokoro = KokoroTtsEngine::new();
    let playback = AudioPlayback::start(String::new());
    let tts = TtsCoordinator::new(gemini.clone(), kokoro, playback.clone());
    let turns = TurnEngine::new(false, false);

    for i in 1..=20u32 {
        let (tid, cancel, _) = turns
            .begin_turn(TriggerSource::Ui, JarvisState::Speaking, "Speaking", 0)
            .unwrap();
        let gen = playback.flush();
        let st = tts
            .speak_chunk(
                &turns,
                tid,
                gen,
                Some("test-key-synthetic"),
                "gemini-3.8-flash-tts",
                "Algieba",
                "bm_george",
                TtsStyle::Casual,
                &format!("Consecutive Gemini voice reply number {i}, testing clean audio delivery."),
                0.25,
                1.0,
                200,
                false,
                &cancel,
            )
            .await
            .expect("speak_chunk must succeed");
        assert_eq!(st.engine, "gemini", "Turn {i} unexpectedly fell back: {:?}", st.reason);
        assert!(st.reason.is_none());
        let u = st.utterance.expect("UtteranceDiag must be logged");
        assert_eq!(u.engine, "gemini");
        assert_eq!(u.source_sample_rate, 24_000);
        let _ = playback.flush();
        turns.finish_turn(tid, "Ready");
    }
    srv.abort();

    // Decode raw chunk PCM & run WAV quality check (no clipping, no NaNs, strong RMS)
    let f32_samples = jarvis_v5::audio::resample::decode_pcm16_le_bytes(&pcm16);
    let conditioned = condition_tts_pcm(&f32_samples, 24_000, 1.0, 200, true);
    let (rms, _) = compute_rms_and_dbfs(&conditioned);
    let (peak, nans) = peak_and_nan_check(&conditioned);
    assert!(rms > 0.05 && peak < 0.99 && nans == 0);

    // Also test 1 live `/v1beta/voices` call if user API key exists
    let cfg = AppConfig::load_or_init();
    if let Some(real_key) = cfg.resolve_gemini_api_key() {
        let real_http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let real_gemini = GeminiClient::new(real_http);
        let voices = real_gemini.list_voices(Some(&real_key), true).await;
        println!("GEMINI_VOICES_ENDPOINT_COUNT={}", voices.len());
        assert!(!voices.is_empty());
        assert!(voices.iter().any(|v| v.display_name.eq_ignore_ascii_case("Algieba")));
    }
}

#[tokio::test]
async fn s1_03_kokoro_fallback_normalization_and_no_false_audit() {
    let kokoro = KokoroTtsEngine::new();
    let (mut pcm, sr, _) = tokio::task::spawn_blocking(move || {
        kokoro.synthesize("Offline speech fallback loudness check.", "bm_george", 1.0)
    })
    .await
    .unwrap()
    .expect("Kokoro synth failed");
    let (raw_rms, _) = compute_rms_and_dbfs(&pcm);
    normalize_kokoro_loudness(&mut pcm, 0.145);
    let mut rs = SincResampler::new(sr, 48_000);
    let resampled = rs.process_oneshot(&pcm);
    let conditioned = condition_tts_pcm(&resampled, 48_000, 1.0, 200, true);
    let (norm_rms, _) = compute_rms_and_dbfs(&pcm);
    let (peak, nans) = peak_and_nan_check(&conditioned);
    println!("Kokoro raw_rms={raw_rms:.4} -> norm_rms={norm_rms:.4} peak={peak:.4} nans={nans}");
    assert!(norm_rms >= 0.12 && peak < 0.96 && nans == 0);

    // Verify local fallback does NOT append bogus gemini_tts entry to external-audit.jsonl
    let before = read_recent_external_audit(10).len();
    let http = reqwest::Client::new();
    let gemini = GeminiClient::new(http);
    let playback = AudioPlayback::start(String::new());
    let tts = TtsCoordinator::new(gemini, KokoroTtsEngine::new(), playback.clone());
    let turns = TurnEngine::new(false, false);
    let (tid, cancel, _) = turns
        .begin_turn(TriggerSource::Ui, JarvisState::Speaking, "Speaking", 0)
        .unwrap();
    let gen = playback.flush();
    let st = tts
        .speak_chunk(
            &turns,
            tid,
            gen,
            None,
            "gemini-3.8-flash-tts",
            "Algieba",
            "bm_george",
            TtsStyle::Casual,
            "Local only sentence.",
            0.1,
            1.0,
            200,
            true,
            &cancel,
        )
        .await
        .expect("local fallback speak_chunk ok");
    let _ = playback.flush();
    turns.finish_turn(tid, "Ready");
    assert_eq!(st.engine, "local_fallback");
    let after = read_recent_external_audit(10).len();
    assert_eq!(before, after, "Local Kokoro must NEVER write gemini_tts to external-audit.jsonl");
}
