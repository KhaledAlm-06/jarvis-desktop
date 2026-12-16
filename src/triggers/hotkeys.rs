use crate::diag;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    VK_BACK, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, TranslateMessage, MSG,
    PM_NOREMOVE, WM_HOTKEY, WM_USER,
};

const WM_JARVIS_RECONFIGURE: u32 = WM_USER + 41;
const WM_JARVIS_SHUTDOWN: u32 = WM_USER + 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleHud,
    VoiceCommand,
    KillSwitch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub normalized: String,
    pub modifiers: u32,
    pub vk: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyBindings {
    pub enabled: bool,
    pub toggle: String,
    pub voice: String,
    pub kill: String,
}

/// Parses and validates a shortcut string like `"Control+Shift+Space"` or `"Alt+Space"`.
/// Rejects bare keys (missing modifiers) and OS-reserved combinations.
pub fn parse_hotkey_spec(raw: &str) -> Result<ParsedHotkey, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty hotkey".into());
    }
    let parts: Vec<&str> = trimmed
        .split('+')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return Err(format!(
            "Hotkey '{raw}' must include at least one modifier key (Ctrl, Alt, Shift, or Win)"
        ));
    }

    let mut modifiers = 0u32;
    for &m in &parts[..parts.len() - 1] {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" | "option" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" | "meta" | "command" => modifiers |= MOD_WIN,
            other => return Err(format!("Unknown modifier '{other}' in '{raw}'")),
        }
    }

    if modifiers == 0 {
        return Err(format!("Hotkey '{raw}' requires a modifier key"));
    }

    let mut norm_mods = Vec::new();
    if (modifiers & MOD_CONTROL) != 0 {
        norm_mods.push("Control");
    }
    if (modifiers & MOD_ALT) != 0 {
        norm_mods.push("Alt");
    }
    if (modifiers & MOD_SHIFT) != 0 {
        norm_mods.push("Shift");
    }
    if (modifiers & MOD_WIN) != 0 {
        norm_mods.push("Win");
    }

    let key_part = parts[parts.len() - 1];
    let (vk, norm_key) = parse_vk(key_part)?;
    let normalized = format!("{}+{norm_key}", norm_mods.join("+"));

    // Reject Windows-reserved combos
    if (modifiers == (MOD_CONTROL | MOD_ALT) && vk == VK_DELETE as u32)
        || (modifiers == MOD_WIN && vk == b'L' as u32)
        || (modifiers == MOD_ALT && vk == VK_TAB as u32)
    {
        return Err(format!("Hotkey '{normalized}' is reserved by Windows"));
    }

    Ok(ParsedHotkey {
        normalized,
        modifiers: modifiers | MOD_NOREPEAT,
        vk,
    })
}

fn parse_vk(key: &str) -> Result<(u32, String), String> {
    let low = key.trim().to_ascii_lowercase();
    let res = match low.as_str() {
        "space" | " " => (VK_SPACE as u32, "Space".into()),
        "enter" | "return" => (VK_RETURN as u32, "Enter".into()),
        "tab" => (VK_TAB as u32, "Tab".into()),
        "esc" | "escape" => (VK_ESCAPE as u32, "Esc".into()),
        "backspace" => (VK_BACK as u32, "Backspace".into()),
        "delete" | "del" => (VK_DELETE as u32, "Delete".into()),
        "insert" | "ins" => (VK_INSERT as u32, "Insert".into()),
        "home" => (VK_HOME as u32, "Home".into()),
        "end" => (VK_END as u32, "End".into()),
        "pageup" | "pgup" => (VK_PRIOR as u32, "PageUp".into()),
        "pagedown" | "pgdn" => (VK_NEXT as u32, "PageDown".into()),
        "up" | "arrowup" => (VK_UP as u32, "Up".into()),
        "down" | "arrowdown" => (VK_DOWN as u32, "Down".into()),
        "left" | "arrowleft" => (VK_LEFT as u32, "Left".into()),
        "right" | "arrowright" => (VK_RIGHT as u32, "Right".into()),
        s if s.starts_with('f') && s.len() >= 2 => {
            let num: u32 = s[1..]
                .parse()
                .map_err(|_| format!("Invalid function key '{key}'"))?;
            if !(1..=24).contains(&num) {
                return Err(format!("Unsupported function key '{key}'"));
            }
            (0x70 + (num - 1), format!("F{num}"))
        }
        s if s.len() == 1 => {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphanumeric() {
                let up = (b as char).to_ascii_uppercase();
                (up as u32, up.to_string())
            } else {
                return Err(format!("Unsupported key '{key}'"));
            }
        }
        _ => return Err(format!("Unsupported key '{key}'")),
    };
    Ok(res)
}

/// Validates a group of configured hotkeys (allowing empty/cleared slots, rejecting bare keys and duplicates).
pub fn validate_hotkey_bindings(bindings: &HotkeyBindings) -> Result<(), String> {
    let mut seen: HashSet<(u32, u32)> = HashSet::new();
    for (label, raw) in [
        ("Toggle HUD", &bindings.toggle),
        ("Voice Command", &bindings.voice),
        ("Kill Switch", &bindings.kill),
    ] {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let parsed = parse_hotkey_spec(t).map_err(|e| format!("{label}: {e}"))?;
        if !seen.insert((parsed.modifiers, parsed.vk)) {
            return Err(format!(
                "Duplicate hotkey conflict on '{}'",
                parsed.normalized
            ));
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct GlobalHotkeyManager {
    bindings: Arc<Mutex<HotkeyBindings>>,
    suspended: Arc<AtomicBool>,
    thread_id: Arc<AtomicU32>,
    pending_reply: Arc<Mutex<Option<std::sync::mpsc::Sender<Vec<String>>>>>,
}

impl GlobalHotkeyManager {
    pub fn start<F>(initial: HotkeyBindings, on_action: F) -> Self
    where
        F: Fn(HotkeyAction) + Send + Sync + 'static,
    {
        let bindings = Arc::new(Mutex::new(initial));
        let suspended = Arc::new(AtomicBool::new(false));
        let thread_id = Arc::new(AtomicU32::new(0));
        let pending_reply: Arc<Mutex<Option<std::sync::mpsc::Sender<Vec<String>>>>> =
            Arc::new(Mutex::new(None));

        let b_c = Arc::clone(&bindings);
        let s_c = Arc::clone(&suspended);
        let tid_c = Arc::clone(&thread_id);
        let rep_c = Arc::clone(&pending_reply);
        let on_action_arc = Arc::new(on_action);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);

        std::thread::Builder::new()
            .name("jarvis-win32-hotkeys".into())
            .spawn(move || unsafe {
                let cur_tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
                let mut init_msg: MSG = std::mem::zeroed();
                PeekMessageW(&mut init_msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                tid_c.store(cur_tid, Ordering::Release);
                let _ = ready_tx.send(());

                let register_all = |b: &HotkeyBindings, is_suspended: bool| -> Vec<String> {
                    let mut errs = Vec::new();
                    for id in 1..=3 {
                        UnregisterHotKey(std::ptr::null_mut(), id);
                    }
                    if is_suspended || !b.enabled {
                        return errs;
                    }
                    for (id, label, spec) in [
                        (1i32, "Toggle HUD", &b.toggle),
                        (2, "Voice Command", &b.voice),
                        (3, "Kill Switch", &b.kill),
                    ] {
                        if spec.trim().is_empty() {
                            continue;
                        }
                        if let Ok(parsed) = parse_hotkey_spec(spec) {
                            let ok = RegisterHotKey(
                                std::ptr::null_mut() as HWND,
                                id,
                                parsed.modifiers,
                                parsed.vk,
                            );
                            if ok == 0 {
                                let msg = format!(
                                    "Failed to register {label} hotkey '{}' (likely in use by another app)",
                                    parsed.normalized
                                );
                                diag::warn("Hotkeys", msg.clone());
                                errs.push(msg);
                            } else {
                                diag::debug("Hotkeys", format!("Registered '{}'", parsed.normalized));
                            }
                        }
                    }
                    errs
                };

                let _ = register_all(
                    &b_c.lock().unwrap_or_else(|e| e.into_inner()),
                    s_c.load(Ordering::Acquire),
                );

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    match msg.message {
                        WM_HOTKEY => {
                            let act = match msg.wParam as i32 {
                                1 => Some(HotkeyAction::ToggleHud),
                                2 => Some(HotkeyAction::VoiceCommand),
                                3 => Some(HotkeyAction::KillSwitch),
                                _ => None,
                            };
                            if let Some(a) = act {
                                let cb = Arc::clone(&on_action_arc);
                                std::thread::spawn(move || cb(a));
                            }
                        }
                        WM_JARVIS_RECONFIGURE => {
                            let b = b_c.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            let errs = register_all(&b, s_c.load(Ordering::Acquire));
                            if let Some(tx) = rep_c.lock().unwrap_or_else(|e| e.into_inner()).take() {
                                let _ = tx.send(errs);
                            }
                        }
                        WM_JARVIS_SHUTDOWN => break,
                        _ => {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }
                for id in 1..=3 {
                    UnregisterHotKey(std::ptr::null_mut(), id);
                }
            })
            .expect("spawn hotkey thread");

        let _ = ready_rx.recv_timeout(std::time::Duration::from_millis(500));

        Self {
            bindings,
            suspended,
            thread_id,
            pending_reply,
        }
    }

    pub fn suspend(&self) {
        self.suspended.store(true, Ordering::Release);
        self.post(WM_JARVIS_RECONFIGURE);
    }

    pub fn resume(&self) {
        self.suspended.store(false, Ordering::Release);
        self.post(WM_JARVIS_RECONFIGURE);
    }

    pub fn update_bindings(&self, next: HotkeyBindings) -> Result<(), String> {
        validate_hotkey_bindings(&next)?;
        *self.bindings.lock().unwrap_or_else(|e| e.into_inner()) = next;
        let (tx, rx) = std::sync::mpsc::channel();
        *self.pending_reply.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        self.post(WM_JARVIS_RECONFIGURE);
        if let Ok(errs) = rx.recv_timeout(std::time::Duration::from_millis(600)) {
            if !errs.is_empty() {
                return Err(errs.join("; "));
            }
        }
        Ok(())
    }

    pub fn shutdown(&self) {
        self.post(WM_JARVIS_SHUTDOWN);
    }

    fn post(&self, msg: u32) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, msg, 0, 0);
            }
        }
    }
}
