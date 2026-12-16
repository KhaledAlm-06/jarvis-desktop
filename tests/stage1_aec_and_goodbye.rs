use jarvis_v5::ai::router::is_goodbye_jarvis;
use jarvis_v5::audio::aec::{compute_erle_db, Aec3Processor};
use jarvis_v5::audio::vad::{SileroVad, SILERO_WINDOW_SAMPLES};

fn make_speech_like_signal(len: usize, f0: f32, amp: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let t = i as f32 / 16_000.0;
        let mod_env = if (i / 1600) % 2 == 0 { 1.0 } else { 0.35 };
        let wave = (2.0 * std::f32::consts::PI * f0 * t).sin() * 0.5
            + (2.0 * std::f32::consts::PI * (f0 * 2.0) * t).sin() * 0.3
            + (2.0 * std::f32::consts::PI * (f0 * 3.0) * t).sin() * 0.2;
        out.push(wave * amp * mod_env);
    }
    out
}

fn simulate_delayed_filtered_echo(far_end: &[f32], delay_samples: usize, gain: f32, noise_amp: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; far_end.len()];
    let mut lp = 0.0f32;
    for i in 0..far_end.len() {
        let x = if i >= delay_samples { far_end[i - delay_samples] } else { 0.0 };
        // Simple 1-pole acoustic low-pass + weak noise floor
        lp = 0.72 * lp + 0.28 * x;
        let noise = ((i as f32 * 0.173).sin()) * noise_amp;
        out[i] = lp * gain + noise;
    }
    out
}

#[test]
fn s1_04_aec3_echo_suppression_and_doubletalk_barge_in() {
    // Use 3.0 seconds of synthetic 16 kHz speech-like far-end reference
    let total = 16_000 * 3;
    let far_end = make_speech_like_signal(total, 185.0, 0.35);
    let echo_only = simulate_delayed_filtered_echo(&far_end, 640, 0.55, 0.0015); // 40ms delayed speaker->mic echo

    let mut aec = Aec3Processor::new(240, 0.012);
    let mut vad = SileroVad::load_default().expect("Silero VAD load failed");

    let chunk_len = 320; // 20ms steps
    let mut post_echo_tail = Vec::new();
    let mut echo_vad_buf = Vec::new();
    let mut false_barge_ins = 0usize;

    for (idx, (ren, cap)) in far_end.chunks_exact(chunk_len).zip(echo_only.chunks_exact(chunk_len)).enumerate() {
        aec.push_render_16k(ren);
        let cleaned = aec.process_capture_16k(cap);
        if idx >= 40 {
            post_echo_tail.extend_from_slice(&cleaned);
        }
        // Only evaluate VAD false barge-ins AFTER initial 1.0s AEC convergence window
        if idx >= 50 {
            echo_vad_buf.extend_from_slice(&cleaned);
            while echo_vad_buf.len() >= SILERO_WINDOW_SAMPLES {
                let win: Vec<f32> = echo_vad_buf.drain(..SILERO_WINDOW_SAMPLES).collect();
                if let Ok(prob) = vad.process_frame(&win) {
                    if aec.check_sustained_barge_in(&win, prob, 0.55) {
                        false_barge_ins += 1;
                    }
                }
            }
        }
    }

    let raw_tail = &echo_only[40 * chunk_len..40 * chunk_len + post_echo_tail.len()];
    let erle = compute_erle_db(raw_tail, &post_echo_tail);
    println!("AEC3 echo-only ERLE={erle:.2} dB (WebRTC metric={:.2} dB), false_barge_ins={false_barge_ins}", aec.metrics_erle_db());
    assert!(erle >= 8.0, "Expected AEC3 echo attenuation >= 8.0 dB, got {erle:.2} dB");
    assert_eq!(false_barge_ins, 0, "Echo-only must produce ZERO false barge-ins");

    // Double-talk: mix real user speech (normalized to ~0.16 RMS, typical close-mic voice) on top of speaker echo
    let total_dt = 16_000 * 4;
    let far_dt = make_speech_like_signal(total_dt, 185.0, 0.30);
    let mut double_talk = simulate_delayed_filtered_echo(&far_dt, 640, 0.45, 0.0015);
    let wav_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("artifacts")
        .join("test_local_tts.wav");
    let mut near_speech_16k: Vec<f32> = if wav_path.is_file() {
        let reader = hound::WavReader::open(&wav_path).unwrap();
        let pcm24: Vec<f32> = reader
            .into_samples::<i16>()
            .filter_map(Result::ok)
            .map(|s| s as f32 / 32_768.0)
            .collect();
        let mut rs = jarvis_v5::audio::resample::SincResampler::new(24_000, 16_000);
        rs.process_oneshot(&pcm24)
    } else {
        make_speech_like_signal(16_000 * 2, 140.0, 0.25)
    };
    // Trim leading silence & normalize active speech RMS to ~0.16 (standard near-mic speech)
    if let Some(first_active) = near_speech_16k.iter().position(|&x| x.abs() > 0.03) {
        near_speech_16k = near_speech_16k.split_off(first_active);
    }
    near_speech_16k.truncate(16_000 * 2);
    let near_rms = (near_speech_16k.iter().map(|s| s * s).sum::<f32>()
        / near_speech_16k.len().max(1) as f32)
    .sqrt()
    .max(1e-4);
    let gain = (0.16 / near_rms).clamp(0.5, 4.0);
    for s in &mut near_speech_16k {
        *s = (*s * gain).clamp(-0.92, 0.92);
    }

    // Inject user speech starting at 1.2s (after AEC converged on echo)
    let inject_start = 16_000 + 3200;
    let inject_end = (inject_start + near_speech_16k.len()).min(double_talk.len());
    for (j, &s) in near_speech_16k.iter().enumerate() {
        let dst = inject_start + j;
        if dst < double_talk.len() {
            double_talk[dst] = (double_talk[dst] + s).clamp(-0.98, 0.98);
        }
    }

    aec.reset();
    vad.reset();
    let mut survived_energy = 0.0f64;
    let mut survived_n = 0usize;
    let mut max_vad_dt = 0.0f32;
    let mut dt_vad_buf = Vec::new();
    let mut detected_barge_in = false;
    for (idx, (ren, cap)) in far_dt.chunks_exact(chunk_len).zip(double_talk.chunks_exact(chunk_len)).enumerate() {
        aec.push_render_16k(ren);
        let cleaned = aec.process_capture_16k(cap);
        let pos = idx * chunk_len;
        if pos >= inject_start && pos < inject_end {
            for &v in &cleaned {
                survived_energy += (v as f64) * (v as f64);
                survived_n += 1;
            }
            dt_vad_buf.extend_from_slice(&cleaned);
            while dt_vad_buf.len() >= SILERO_WINDOW_SAMPLES {
                let win: Vec<f32> = dt_vad_buf.drain(..SILERO_WINDOW_SAMPLES).collect();
                if let Ok(prob) = vad.process_frame(&win) {
                    max_vad_dt = max_vad_dt.max(prob);
                    if aec.check_sustained_barge_in(&win, prob, 0.45) {
                        detected_barge_in = true;
                    }
                }
            }
        }
    }
    let survived_rms = (survived_energy / survived_n.max(1) as f64).sqrt();
    println!("AEC3 double-talk survived_rms={survived_rms:.4} max_vad={max_vad_dt:.3} barge_in={detected_barge_in}");
    assert!(survived_rms > 0.02, "Near-end user speech was wiped out by AEC (survived_rms={survived_rms:.4})");
    assert!(detected_barge_in, "Near-end sustained user speech must trigger barge-in");
}

#[test]
fn s1_05_goodbye_jarvis_variants() {
    for yes in [
        "Goodbye Jarvis",
        "goodbye, jarvis",
        "Good bye Jarvis",
        "good bye, Jarvis.",
        "Bye Jarvis",
        "goodbye jarvis, have a good night",
        "Okay, goodbye Jarvis see you tomorrow!",
        "Alright good bye jarvis.",
    ] {
        assert!(is_goodbye_jarvis(yes), "Expected goodbye match for: {yes}");
    }
    for no in [
        "Don't say goodbye Jarvis",
        "What does goodbye Jarvis mean?",
        "Why did the movie end with goodbye?",
        "Open Discord",
        "Thanks",
    ] {
        assert!(!is_goodbye_jarvis(no), "Unexpected goodbye false positive on: {no}");
    }
}
