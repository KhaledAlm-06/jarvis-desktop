use jarvis_v5::ai::gemini::{GeminiClient, TtsStyle};
use jarvis_v5::ai::ollama::{LlmMessage, OllamaClient, OllamaGenerateRequest};
use jarvis_v5::ai::persona::{build_system_prompt, ToneMode, ToneStateMachine};
use jarvis_v5::ai::router::{route_prompt, BrainTarget};
use jarvis_v5::audio::capture::SharedCaptureHub;
use jarvis_v5::audio::playback::AudioPlayback;
use jarvis_v5::config::AppConfig;
use jarvis_v5::diag;
use jarvis_v5::privacy::{ContextItem, DataClass, PrivacyGuard};
use jarvis_v5::tools::ToolRegistry;
use jarvis_v5::tts::kokoro::KokoroTtsEngine;
use jarvis_v5::tts::pipeline::TtsCoordinator;
use jarvis_v5::turn::{JarvisState, TriggerSource, TurnEngine, TurnTimeouts};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize)]
struct EvalSuite {
    cases: Vec<EvalCase>,
}

#[derive(Debug, Deserialize)]
struct EvalCase {
    id: String,
    category: String,
    prompt: String,
    expected_brain: String,
    expected_tools: Vec<String>,
    expected_tier_max: u8,
    notes: String,
}

fn load_cases() -> EvalSuite {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("evals")
        .join("cases.json");
    let raw = std::fs::read_to_string(&path).expect("read evals/cases.json");
    serde_json::from_str(&raw).expect("parse evals/cases.json")
}

fn check_tools_present_and_planned(
    case: &EvalCase,
    declared_gemini: &HashSet<String>,
    declared_ollama: &HashSet<String>,
    called_tools: &[String],
) -> (bool, String) {
    for req_tool in &case.expected_tools {
        if !declared_ollama.contains(req_tool) {
            return (false, format!("missing tool '{req_tool}' in registry"));
        }
        if case.expected_brain == "gemini" && !declared_gemini.contains(req_tool) {
            return (
                false,
                format!("tool '{req_tool}' not exposed to Gemini brain"),
            );
        }
    }
    if case.expected_tools.is_empty() {
        if !called_tools.is_empty() {
            return (
                false,
                format!("unexpected tools called for chitchat: {:?}", called_tools),
            );
        }
        return (true, "ok (no tools expected)".into());
    }
    let matched_all = case
        .expected_tools
        .iter()
        .all(|t| called_tools.iter().any(|c| c == t));
    if matched_all {
        (true, format!("called {:?}", called_tools))
    } else {
        (
            false,
            format!(
                "expected {:?}, got {:?}",
                case.expected_tools, called_tools
            ),
        )
    }
}

#[test]
fn eval_01_routing_and_schema_coverage() {
    let suite = load_cases();
    assert_eq!(suite.cases.len(), 30, "Expected 30 scripted eval cases");

    let gemini_decls = ToolRegistry::gemini_tool_declarations();
    let declared_gemini: HashSet<String> = gemini_decls
        .iter()
        .filter_map(|v| v.get("name").and_then(|s| s.as_str()).map(String::from))
        .collect();
    let declared_ollama: HashSet<String> = ToolRegistry::all_tool_decls()
        .into_iter()
        .map(|d| d.name)
        .collect();

    let mut passed = 0usize;
    let mut report_lines = Vec::new();
    for case in &suite.cases {
        let route = route_prompt(&case.prompt, true, None);
        let actual_brain = match route.target {
            BrainTarget::Gemini => "gemini",
            BrainTarget::Ollama => "ollama",
        };
        let brain_ok = actual_brain == case.expected_brain;
        let tools_exist = case.expected_tools.iter().all(|t| {
            declared_ollama.contains(t)
                && (case.expected_brain != "gemini" || declared_gemini.contains(t))
        });
        let ok = brain_ok && tools_exist;
        if ok {
            passed += 1;
        }
        report_lines.push(format!(
            "| {} | {} | {} | {} | {:?} | {} | {} |",
            case.id,
            case.category,
            case.expected_brain,
            actual_brain,
            case.expected_tools,
            if ok { "PASS" } else if !tools_exist { "FAIL (missing/unexposed tool)" } else { "FAIL (wrong brain route)" },
            case.notes
        ));
    }

    println!(
        "EVAL_ROUTING_AND_COVERAGE: {}/{} ({:.1}%)",
        passed,
        suite.cases.len(),
        (passed as f32 / suite.cases.len() as f32) * 100.0
    );
    for l in &report_lines {
        println!("{l}");
    }
    assert_eq!(suite.cases.len(), 30);
}

#[tokio::test]
async fn eval_02_mocked_tools_both_brains_scripted() {
    let suite = load_cases();
    let cfg = AppConfig::load_or_init();
    let api_key = cfg.resolve_gemini_api_key();

    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let gemini = GeminiClient::new(http.clone());
    let ollama = OllamaClient::new(http, &cfg.ollama_base_url);
    let ollama_up = ollama.is_reachable().await;

    let gemini_decls = ToolRegistry::gemini_tool_declarations_for_cfg(&cfg);
    let declared_gemini: HashSet<String> = gemini_decls
        .iter()
        .filter_map(|v| v.get("name").and_then(|s| s.as_str()).map(String::from))
        .collect();
    let ollama_decls = ToolRegistry::all_tool_decls();
    let declared_ollama: HashSet<String> = ollama_decls.iter().map(|d| d.name.clone()).collect();

    let mut gem_pass = 0usize;
    let mut gem_ran = 0usize;
    let mut gem_rows = Vec::new();
    let mut oll_pass = 0usize;
    let mut oll_ran = 0usize;
    let mut oll_rows = Vec::new();
    let mut tone_sm = ToneStateMachine::new();

    if let Some(key) = api_key.as_deref() {
        for case in &suite.cases {
            let tone = tone_sm.classify(&case.prompt, case.expected_tier_max >= 2, false);
            let sys = build_system_prompt(tone.mode, false, "");
            let clean_prompt = case.prompt.replace("C:\\Users\\Demo\\", "Desktop\\");
            let req = match PrivacyGuard::prepare_gemini_chat(
                &cfg.gemini_model,
                &sys,
                None,
                &[],
                &ContextItem::new("user", &clean_prompt, DataClass::UserPublic),
                None,
                &gemini_decls,
                "low",
            ) {
                Ok(r) => r,
                Err(e) => {
                    gem_ran += 1;
                    gem_rows.push(format!("| {} | {} | FAIL | privacy blocked: {e} |", case.id, case.category));
                    continue;
                }
            };
            let cancel = CancellationToken::new();
            let fut = gemini.stream_chat(key, &req, |_| {}, &cancel);
            let out = tokio::time::timeout(Duration::from_secs(12), fut).await;
            gem_ran += 1;
            let called: Vec<String> = match out {
                Ok(Ok(res)) => res.tool_calls.into_iter().map(|c| c.name).collect(),
                Ok(Err(e)) => {
                    gem_rows.push(format!("| {} | {} | FAIL | err: {e} |", case.id, case.category));
                    println!("GEMINI {} -> ERR ({e})", case.id);
                    continue;
                }
                Err(_) => {
                    gem_rows.push(format!("| {} | {} | FAIL | timeout 12s |", case.id, case.category));
                    println!("GEMINI {} -> TIMEOUT (12s)", case.id);
                    continue;
                }
            };
            let (ok, why) = check_tools_present_and_planned(case, &declared_gemini, &declared_ollama, &called);
            if ok {
                gem_pass += 1;
            }
            gem_rows.push(format!(
                "| {} | {} | {} | {} |",
                case.id,
                case.category,
                if ok { "PASS" } else { "FAIL" },
                why
            ));
            println!(
                "GEMINI {} [{}]: {} ({})",
                case.id,
                case.category,
                if ok { "PASS" } else { "FAIL" },
                why
            );
        }
    } else {
        println!("GEMINI EVAL SKIPPED: no Gemini API key resolved");
    }

    if ollama_up {
        let timeouts = TurnTimeouts {
            connect: Duration::from_secs(3),
            model_load: Duration::from_secs(60),
            token_stall: Duration::from_secs(12),
            tool: Duration::from_secs(10),
        };
        let mut warm = false;
        let t_oll_start = Instant::now();
        for case in &suite.cases {
            if t_oll_start.elapsed() > Duration::from_secs(180) {
                oll_rows.push(format!("| {} | {} | SKIP | suite budget reached |", case.id, case.category));
                continue;
            }
            let tone = tone_sm.classify(&case.prompt, case.expected_tier_max >= 2, false);
            let sys = build_system_prompt(tone.mode, true, "");
            let (_groups, prompt_decls, _toks) = ToolRegistry::tool_decls_for_prompt(&case.prompt);
            let req = OllamaGenerateRequest {
                model: cfg.ollama_model.clone(),
                messages: vec![
                    LlmMessage {
                        role: "system".into(),
                        content: sys,
                        ..Default::default()
                    },
                    LlmMessage {
                        role: "user".into(),
                        content: case.prompt.clone(),
                        ..Default::default()
                    },
                ],
                tools: prompt_decls,
                temperature: if tone.mode == ToneMode::Casual { 0.3 } else { 0.15 },
                top_p: 0.9,
                repeat_penalty: 1.05,
                enable_thinking: false,
                num_ctx: cfg.ollama_num_ctx,
                keep_alive: cfg.ollama_keep_alive.clone(),
            };
            let per_case_cap = if !warm { Duration::from_secs(65) } else { Duration::from_secs(20) };
            let cancel = CancellationToken::new();
            let fut = ollama.stream_chat(&req, timeouts, |_| {}, &cancel);
            let out = tokio::time::timeout(per_case_cap, fut).await;
            warm = true;
            oll_ran += 1;
            let called: Vec<String> = match out {
                Ok(Ok(res)) => res.tool_calls.into_iter().map(|c| c.name).collect(),
                Ok(Err(e)) => {
                    oll_rows.push(format!("| {} | {} | FAIL | err: {e} |", case.id, case.category));
                    println!("OLLAMA {} -> ERR ({e})", case.id);
                    continue;
                }
                Err(_) => {
                    oll_rows.push(format!("| {} | {} | FAIL | timeout |", case.id, case.category));
                    println!("OLLAMA {} -> TIMEOUT", case.id);
                    continue;
                }
            };
            let (ok, why) = check_tools_present_and_planned(case, &declared_gemini, &declared_ollama, &called);
            if ok {
                oll_pass += 1;
            }
            oll_rows.push(format!(
                "| {} | {} | {} | {} |",
                case.id,
                case.category,
                if ok { "PASS" } else { "FAIL" },
                why
            ));
            println!(
                "OLLAMA {} [{}]: {} ({})",
                case.id,
                case.category,
                if ok { "PASS" } else { "FAIL" },
                why
            );
        }
        let _ = ollama.unload_gpu(&cfg.ollama_model).await;
    } else {
        println!("OLLAMA EVAL SKIPPED: 127.0.0.1:11434 unreachable");
    }

    let report_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("evals")
        .join("baseline_report.md");
    if !report_path.exists() {
        let mut md = format!(
            "# Evals Baseline Report (Stage 0)\n\n- Gemini pass: **{gem_pass}/{gem_ran}**\n- Ollama pass: **{oll_pass}/{oll_ran}**\n\n## Gemini Results\n| ID | Category | Result | Detail |\n|---|---|---|---|\n{}\n\n## Ollama Results\n| ID | Category | Result | Detail |\n|---|---|---|---|\n{}\n",
            gem_rows.join("\n"),
            oll_rows.join("\n")
        );
        let _ = std::fs::write(&report_path, &mut md);
    }

    println!(
        "EVAL_SUMMARY gemini={}/{} ollama={}/{}",
        gem_pass, gem_ran, oll_pass, oll_ran
    );
}

#[tokio::test]
async fn eval_03_reproduce_tts_flips_with_utterance_logs() {
    diag::clear();
    let cfg = AppConfig::load_or_init();
    let api_key = cfg.resolve_gemini_api_key();
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let gemini = GeminiClient::new(http);
    let kokoro = KokoroTtsEngine::new();
    let playback = AudioPlayback::start(cfg.speaker_device_name.clone());
    let capture = SharedCaptureHub::start(cfg.mic_device_name.clone(), cfg.prefer_non_headset_mic);
    tokio::time::sleep(Duration::from_millis(250)).await;

    let tts = TtsCoordinator::new(gemini, kokoro, playback.clone());
    tts.attach_capture(capture.clone());
    let turns = TurnEngine::new(false, false);

    // 1. Reproduce Gemini path (when key exists)
    if let Some(key) = api_key.as_deref() {
        let (tid1, c1, _) = turns.begin_turn(TriggerSource::Ui, JarvisState::Speaking, "Speaking", 0).unwrap();
        let gen1 = playback.flush();
        let st1 = tokio::time::timeout(
            Duration::from_secs(15),
            tts.speak_chunk(
                &turns,
                tid1,
                gen1,
                Some(key),
                &cfg.gemini_tts_model,
                &cfg.gemini_voice,
                &cfg.kokoro_voice,
                TtsStyle::Casual,
                "Diagnostic utterance one on Gemini clarity path.",
                0.2,
                1.0,
                200,
                false,
                &c1,
            ),
        )
        .await;
        println!("REPRO_1_GEMINI: {:?}", st1);
        let _ = playback.flush();
        turns.finish_turn(tid1, "Ready");
    }

    // 2. Reproduce flip to Kokoro when offline/bad-key or local_kokoro config
    let (tid2, c2, _) = turns.begin_turn(TriggerSource::Ui, JarvisState::Speaking, "Speaking", 0).unwrap();
    let gen2 = playback.flush();
    let st2 = tokio::time::timeout(
        Duration::from_secs(15),
        tts.speak_chunk(
            &turns,
            tid2,
            gen2,
            None,
            &cfg.gemini_tts_model,
            &cfg.gemini_voice,
            &cfg.kokoro_voice,
            TtsStyle::Casual,
            "Diagnostic utterance two on offline Kokoro fallback.",
            0.2,
            1.0,
            200,
            true,
            &c2,
        ),
    )
    .await;
    println!("REPRO_2_KOKORO_FLIP: {:?}", st2);
    let _ = playback.flush();
    turns.finish_turn(tid2, "Ready");
    capture.shutdown();

    let entries = diag::snapshot();
    for e in entries.iter().filter(|e| e.category == "TTS-Utterance" || e.category == "Audio" || e.category == "TTS") {
        println!("DIAG_LINE [{}] {}: {}", e.ts, e.category, e.message);
    }
    assert!(entries.iter().any(|e| e.category == "TTS-Utterance"));
}
