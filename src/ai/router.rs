#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainTarget {
    Gemini,
    Ollama,
}

#[derive(Debug, Clone)]
pub struct RouteDecision {
    pub target: BrainTarget,
    pub reason: &'static str,
}

/// Pre-LLM deterministic detector for "Goodbye Jarvis" and sleep-phrase variants
/// ("goodbye jarvis", "good bye jarvis", "goodbye, jarvis", plus trailing words).
pub fn is_goodbye_jarvis(prompt: &str) -> bool {
    let normalized: String = prompt
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let words: Vec<&str> = normalized.split_whitespace().collect();
    if words.len() < 2 {
        return false;
    }
    // Reject negations / meta-questions like "don't say goodbye jarvis" or "what does goodbye jarvis mean"
    let first = words[0];
    if matches!(first, "dont" | "don" | "not" | "never" | "what" | "why" | "how" | "when") {
        return false;
    }
    if (words[0] == "goodbye" || words[0] == "bye") && words[1] == "jarvis" {
        return true;
    }
    if words.len() >= 3 && words[0] == "good" && words[1] == "bye" && words[2] == "jarvis" {
        return true;
    }
    // Also allow polite prefix like "okay goodbye jarvis ..." / "alright good bye jarvis ..."
    if words.len() >= 3
        && matches!(words[0], "ok" | "okay" | "alright" | "hey" | "well")
        && (words[1] == "goodbye" || words[1] == "bye")
        && words[2] == "jarvis"
    {
        return true;
    }
    if words.len() >= 4
        && matches!(words[0], "ok" | "okay" | "alright" | "hey" | "well")
        && words[1] == "good"
        && words[2] == "bye"
        && words[3] == "jarvis"
    {
        return true;
    }
    false
}

/// Zero-load local deterministic router (< 0.1 ms, no cloud call, never loads the 26B model).
/// - Gemini (default): conversation, banter, Q&A, brainstorming, web search, Calendar, Reminders, Gmail, GitHub, external APIs.
/// - Ollama: file search/read/write, Windows commands, PowerShell, clipboard, opt-in screen vision, or offline/missing-key fallback.
pub fn route_prompt(
    prompt: &str,
    has_gemini_key: bool,
    force_provider: Option<&str>,
) -> RouteDecision {
    match force_provider.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("ollama") | Some("local") => {
            return RouteDecision {
                target: BrainTarget::Ollama,
                reason: "Explicit local provider selected",
            };
        }
        Some("gemini") if has_gemini_key => {
            // Still protect explicit local file/screen/powershell prompts from hitting cloud chat
            if !is_local_device_request(&prompt.to_ascii_lowercase()) {
                return RouteDecision {
                    target: BrainTarget::Gemini,
                    reason: "Explicit Gemini provider",
                };
            }
        }
        _ => {}
    }

    if !has_gemini_key {
        return RouteDecision {
            target: BrainTarget::Ollama,
            reason: "No Gemini API key configured (offline/local fallback)",
        };
    }

    let low = prompt.trim().to_ascii_lowercase();
    if is_local_device_request(&low) {
        return RouteDecision {
            target: BrainTarget::Ollama,
            reason: "Local files, OS/PowerShell command, clipboard, or opt-in screen vision",
        };
    }

    RouteDecision {
        target: BrainTarget::Gemini,
        reason: "Default cloud brain (conversation, Q&A, search, Calendar, Reminders)",
    }
}

pub fn is_local_device_request(low: &str) -> bool {
    let bytes = low.as_bytes();
    // Explicit Windows drive paths (`C:\...` or `C:/...`), UNC/home/env paths
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
        {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if prev_ok {
                return true;
            }
        }
    }
    if low.contains("%appdata%")
        || low.contains("%localappdata%")
        || low.contains("%userprofile%")
        || low.contains("\\\\")
        || low.contains("~/")
        || low.contains("~\\")
    {
        return true;
    }

    // Never hijack cloud email/calendar/tasks/github questions unless an explicit filesystem path is present.
    let has_cloud_service_anchor = low.contains("gmail")
        || low.contains("email")
        || low.contains("inbox")
        || low.contains("calendar")
        || low.contains("google task")
        || low.contains("google drive")
        || low.contains("github");
    if has_cloud_service_anchor && !low.contains("folder") {
        return false;
    }
    if (low.contains("gmail") || low.contains("email") || low.contains("inbox"))
        && low.contains("folder")
    {
        return false;
    }

    let local_cues = [
        "my file",
        "files in",
        "search files",
        "search inside",
        "list the files",
        "find the file",
        "find file",
        "read file",
        "edit file",
        "write file",
        "delete file",
        "rename file",
        "move file",
        "local folder",
        "desktop folder",
        "documents folder",
        "downloads folder",
        "scratch folder",
        "my desktop",
        "on my desktop",
        "my documents",
        "my downloads",
        "in downloads",
        "list directory",
        "open directory",
        "powershell",
        "windows terminal",
        "open terminal",
        "command prompt",
        "run command",
        "run git ",
        "git status",
        "git diff",
        "git log",
        "execute command",
        "execute script",
        "execute powershell",
        "clipboard",
        "paste buffer",
        "copied text",
        "what did i copy",
        "on my screen",
        "look at my screen",
        "read my screen",
        "inspect screen",
        "capture screen",
        "screenshot",
        "open app",
        "open notepad",
        "open discord",
        "open chrome",
        "open spotify",
        "open vs code",
        "open vscode",
        "open explorer",
        "open calculator",
        "open steam",
        "open terminal",
        "launch app",
        "launch notepad",
        "launch discord",
        "launch chrome",
        "launch spotify",
        "launch vs code",
        "close window",
        "minimize ",
        "maximize ",
        "focus window",
        "snap ",
        "force kill",
        ".exe",
        "pause music",
        "pause the music",
        "play music",
        "resume music",
        "stop music",
        "skip track",
        "skip song",
        "skip this song",
        "next song",
        "next track",
        "prev track",
        "previous track",
        "previous song",
        "what song is playing",
        "what track",
        "what's playing",
        "now playing",
        "volume up",
        "volume down",
        "turn up the volume",
        "turn down the volume",
        "set volume",
        "volume to ",
        "spotify volume",
        "mute the system",
        "mute volume",
        "mute audio",
        "unmute audio",
        "audio output",
        "audio input",
        "default audio",
        "to speakers",
        "to headphones",
        "to headset",
        "running process",
        "kill process",
        "how much ram",
        "ram usage",
        "and cpu",
        "vram",
        "cpu usage",
        "gpu usage",
        "memory usage",
        "disk space",
        "system info",
        "brightness",
        "dim monitor",
        "brighten monitor",
        "crash log",
        "pc crash",
        "app crash",
        "bsod",
        "bugcheck",
        "event log",
        "minidump",
        "voice speed",
        "tts voice",
        "dark mode",
        "light mode",
        "change theme",
        "wake sensitivity",
        "sleep timeout",
        "lock my pc",
        "lock screen",
        "put pc to sleep",
        "restart my pc",
        "shut down my pc",
        "openrgb",
        "rgb color",
        "rgb light",
        "case lighting",
        "release gpu",
        "unload gpu",
        "restart jarvis",
        "remember my ",
        "local disk",
        "hard drive",
        "cargo.toml",
        "package.json",
        ".env",
    ];
    if local_cues.iter().any(|cue| low.contains(cue)) {
        return true;
    }

    // Generic verb + local app target when not referring to web/URLs/smalltalk
    let looks_like_url = low.contains("http://") || low.contains("https://") || low.contains("www.") || low.contains(".com");
    if !looks_like_url
        && (low.starts_with("open ") || low.starts_with("launch "))
        && !low.contains("website")
        && !low.contains("webpage")
        && !low.contains("link")
    {
        return true;
    }
    false
}
