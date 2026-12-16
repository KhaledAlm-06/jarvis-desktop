(() => {
  const invoke = window.__TAURI__?.core?.invoke;
  const listen = window.__TAURI__?.event?.listen;

  const orbWrap = document.getElementById("orb-wrap");
  const promptInput = document.getElementById("prompt-input");
  const btnMic = document.getElementById("btn-mic");
  const btnStop = document.getElementById("btn-stop");
  const btnSettings = document.getElementById("btn-settings");
  const btnMore = document.getElementById("btn-more");
  const overflowMenu = document.getElementById("overflow-menu");

  const stateBadge = document.getElementById("state-badge");
  const brainBadge = document.getElementById("brain-badge");
  const ttsBadge = document.getElementById("tts-badge");
  const btBadge = document.getElementById("bt-badge");
  const toneBadge = document.getElementById("tone-badge");
  const partialStrip = document.getElementById("partial-strip");

  const confirmCard = document.getElementById("confirm-card");
  const confirmTitle = document.getElementById("confirm-title");
  const confirmTarget = document.getElementById("confirm-target");
  const confirmRisks = document.getElementById("confirm-risks");
  const btnApprove = document.getElementById("btn-approve");
  const btnReject = document.getElementById("btn-reject");

  const chatView = document.getElementById("chat-view");
  const chatScroll = document.getElementById("chat-scroll");
  const settingsView = document.getElementById("settings-view");
  const settingsSearch = document.getElementById("settings-search");
  const settingsToast = document.getElementById("settings-toast");

  let activeConfirmId = null;
  let currentConfig = {};
  let turns = new Map();
  let diagEntries = [];
  let diagPaused = false;
  let wakeTestActive = false;
  let wakePeak = 0;
  let activeTurnId = 0;
  let stoppedTurnIds = new Set();
  let lastStateSeq = -1;
  let prevState = "sleeping";

  function applyDerivedState(p) {
    if (!p) return;
    if (typeof p.stateSeq === "number") {
      if (p.stateSeq < lastStateSeq) return;
      lastStateSeq = p.stateSeq;
    }
    if (typeof p.turnId === "number" && p.turnId >= activeTurnId) {
      activeTurnId = p.turnId;
    }
    if (p.state === "idle" || p.state === "sleeping" || p.state === "error") {
      toneBadge.classList.add("hidden");
    }
    if (
      typeof p.turnId === "number" &&
      (p.state === "sleeping" ||
        p.state === "error" ||
        /^(Stopped|Tray Stop|Kill Switch)/i.test(p.detail || ""))
    ) {
      stoppedTurnIds.add(p.turnId);
    }
    if (p.state !== "awaiting_confirmation" && activeConfirmId) {
      activeConfirmId = null;
      confirmCard.classList.add("hidden");
    }
    if (p.label) {
      stateBadge.textContent =
        p.state === "error" && p.detail ? `${p.label}: ${p.detail}` : p.label;
      stateBadge.title = p.detail || "";
    }
    if (p.orbColor) document.documentElement.style.setProperty("--orb-color", p.orbColor);
    orbWrap.classList.toggle("working", !!p.isWorking);
    btnStop.classList.toggle("hidden", !p.showStop);
    if (p.state !== "listening" && p.state !== "transcribing") {
      partialStrip.classList.add("hidden");
    }
    if (typeof p.micMuted === "boolean") {
      btnMic.classList.toggle("muted", p.micMuted);
      btnMic.textContent = p.micMuted ? "Mic Muted" : "Mic";
    }
    if (prevState === "sleeping" && p.state !== "sleeping" && settingsView.classList.contains("hidden")) {
      setTimeout(() => promptInput?.focus(), 20);
    }
    prevState = p.state || prevState;
  }

  function escapeHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }

  function renderMarkdownSafe(text) {
    const parts = String(text || "").split(/```([a-zA-Z0-9_-]*)\n?([\s\S]*?)```/g);
    let html = "";
    for (let i = 0; i < parts.length; i += 3) {
      const prose = parts[i] || "";
      let pHtml = escapeHtml(prose)
        .replace(/`([^`]+)`/g, "<code>$1</code>")
        .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
        .replace(/([A-Z]:\\[^\s<>"'`,;:)]+[^\s<>"'`,.;:!?)])/g, '<span class="file-pill" data-path="$1">$1</span>')
        .replace(/\n/g, "<br>");
      html += pHtml;
      if (i + 2 < parts.length) {
        const lang = escapeHtml(parts[i + 1] || "code");
        const code = parts[i + 2] || "";
        const id = "code-" + Math.random().toString(36).slice(2, 9);
        html += `<div class="code-card"><div class="code-card-head"><span>${lang}</span><button class="copy-btn" data-copy-id="${id}">Copy</button></div><pre id="${id}">${escapeHtml(code)}</pre></div>`;
      }
    }
    return html;
  }

  function ensureAssistantTurn(turnId, provider) {
    if (turns.has(turnId)) return turns.get(turnId);
    const el = document.createElement("div");
    el.className = "msg assistant";
    el.innerHTML = `<div class="msg-meta"><span>J.A.R.V.I.S.</span><span>${escapeHtml(provider || "")}</span></div><details class="tool-chips hidden"><summary>Tool calls</summary><div class="chip-list"></div></details><div class="msg-body"></div>`;
    chatScroll.appendChild(el);
    const entry = {
      el,
      body: el.querySelector(".msg-body"),
      details: el.querySelector(".tool-chips"),
      chips: el.querySelector(".chip-list"),
      text: "",
    };
    turns.set(turnId, entry);
    chatScroll.scrollTop = chatScroll.scrollHeight;
    return entry;
  }

  function appendUserBubble(text) {
    const el = document.createElement("div");
    el.className = "msg user";
    el.textContent = text;
    chatScroll.appendChild(el);
    chatScroll.scrollTop = chatScroll.scrollHeight;
  }

  chatScroll.addEventListener("click", (e) => {
    const btn = e.target.closest(".copy-btn");
    if (btn) {
      const target = document.getElementById(btn.dataset.copyId);
      if (target) {
        navigator.clipboard?.writeText(target.textContent || "");
        btn.textContent = "Copied";
        setTimeout(() => (btn.textContent = "Copy"), 1200);
      }
    }
    const fp = e.target.closest(".file-pill");
    if (fp && fp.dataset.path) {
      navigator.clipboard?.writeText(fp.dataset.path);
      const orig = fp.dataset.path;
      fp.textContent = "Copied path";
      setTimeout(() => (fp.textContent = orig), 1100);
    }
  });

  async function sendPrompt(text) {
    const q = text.trim();
    if (!q || !invoke) return;
    if (!settingsView.classList.contains("hidden")) {
      openSettings(false);
    }
    promptInput.value = "";
    appendUserBubble(q);
    try {
      await invoke("ask_prompt", { prompt: q });
    } catch (err) {
      const t = ensureAssistantTurn("err-" + Date.now(), "System");
      t.body.innerHTML = renderMarkdownSafe(`Error: ${err}`);
    }
  }

  promptInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      sendPrompt(promptInput.value);
    }
  });

  window.addEventListener("keydown", (e) => {
    if (activeConfirmId && e.ctrlKey && (e.key === "y" || e.key === "Y")) {
      e.preventDefault();
      resolveConfirm(true, "keyboard");
    } else if (activeConfirmId && e.ctrlKey && (e.key === "n" || e.key === "N")) {
      e.preventDefault();
      resolveConfirm(false, "keyboard");
    } else if (e.key === "Escape" && !document.activeElement?.classList?.contains("hotkey-input")) {
      e.preventDefault();
      if (!overflowMenu.classList.contains("hidden")) {
        overflowMenu.classList.add("hidden");
      } else if (!settingsView.classList.contains("hidden")) {
        openSettings(false);
      } else {
        invoke?.("hide_to_sleep");
      }
    }
  });

  async function resolveConfirm(approved, source) {
    if (!activeConfirmId || !invoke) return;
    const reqId = activeConfirmId;
    activeConfirmId = null;
    confirmCard.classList.add("hidden");
    try {
      await invoke("resolve_confirmation", { requestId: reqId, approved, source });
    } catch (err) {
      stateBadge.textContent = "Confirm Error: " + err;
    }
  }

  btnApprove.onclick = () => resolveConfirm(true, "click");
  btnReject.onclick = () => resolveConfirm(false, "click");
  btnStop.onclick = () => invoke?.("stop_turn");
  btnMic.onclick = () => {
    if (btnMic.classList.contains("muted")) {
      invoke?.("toggle_mic_mute");
    } else {
      invoke?.("start_voice_command");
    }
  };
  btnMic.oncontextmenu = (e) => {
    e.preventDefault();
    invoke?.("toggle_mic_mute");
  };

  btnMore.onclick = () => overflowMenu.classList.toggle("hidden");
  document.addEventListener("click", (e) => {
    if (!overflowMenu.contains(e.target) && e.target !== btnMore) {
      overflowMenu.classList.add("hidden");
    }
  });
  document.getElementById("menu-screen").onclick = () => {
    overflowMenu.classList.add("hidden");
    openSettings(false);
    sendPrompt("Look at my screen and summarize what you see.");
  };
  document.getElementById("menu-new-chat").onclick = async () => {
    overflowMenu.classList.add("hidden");
    turns.clear();
    chatScroll.innerHTML = "";
    try {
      await invoke?.("clear_chat_history");
    } catch {}
  };
  document.getElementById("menu-sleep-gpu").onclick = async () => {
    overflowMenu.classList.add("hidden");
    try {
      await invoke?.("sleep_gpu_now");
    } catch (e) {
      stateBadge.textContent = "Unload GPU error: " + e;
    }
  };
  document.getElementById("menu-sleep").onclick = () => {
    overflowMenu.classList.add("hidden");
    invoke?.("hide_to_sleep");
  };
  document.getElementById("menu-restart").onclick = () => {
    overflowMenu.classList.add("hidden");
    invoke?.("restart_app");
  };
  document.getElementById("menu-quit").onclick = () => {
    overflowMenu.classList.add("hidden");
    invoke?.("quit_app");
  };

  function syncDiagnosticsStreamingState() {
    if (settingsView.classList.contains("hidden")) {
      invoke?.("set_diagnostics_open", { open: false });
      return;
    }
    const activeTab = document.querySelector(".nav-tab.active")?.dataset.tab;
    const diagPane = document.querySelector('.tab-pane[data-tab="diagnostics"]');
    const diagVisible =
      activeTab === "diagnostics" ||
      (diagPane && !diagPane.classList.contains("hidden"));
    invoke?.("set_diagnostics_open", { open: !!diagVisible });
    if (diagVisible) refreshDiagnostics();
  }

  // Settings Navigation & Live Search
  function openSettings(open) {
    chatView.classList.toggle("hidden", open);
    settingsView.classList.toggle("hidden", !open);
    wakeTestActive = false;
    wakePeak = 0;
    const twBtn = document.getElementById("btn-test-wake");
    if (twBtn) twBtn.textContent = "Test Wake Phrase: Off";
    invoke?.("set_wake_test_mode", { enabled: false });
    if (open) {
      loadSettingsData();
      syncDiagnosticsStreamingState();
    } else {
      invoke?.("set_diagnostics_open", { open: false });
      invoke?.("suspend_hotkeys", { suspend: false });
      setTimeout(() => promptInput?.focus(), 20);
    }
  }

  btnSettings.onclick = () => openSettings(settingsView.classList.contains("hidden"));
  document.getElementById("btn-close-settings").onclick = () => openSettings(false);

  document.querySelectorAll(".nav-tab").forEach((btn) => {
    btn.onclick = () => {
      const tab = btn.dataset.tab;
      document.querySelectorAll(".nav-tab").forEach((b) => b.classList.toggle("active", b === btn));
      document.querySelectorAll(".tab-pane").forEach((p) => p.classList.toggle("hidden", p.dataset.tab !== tab));
      syncDiagnosticsStreamingState();
      if (tab === "safety") refreshAudits();
      if (tab === "advanced") refreshStorage();
    };
  });

  settingsSearch.addEventListener("input", () => {
    const q = settingsSearch.value.trim().toLowerCase();
    document.querySelectorAll(".tab-pane").forEach((pane) => {
      let anyCardMatch = false;
      pane.querySelectorAll(".setting-card").forEach((card) => {
        const hay = ((card.dataset.keywords || "") + " " + card.textContent).toLowerCase();
        const match = !q || hay.includes(q);
        card.classList.toggle("hidden", q && !match);
        if (match) anyCardMatch = true;
      });
      if (q) {
        pane.classList.toggle("hidden", !anyCardMatch);
      } else {
        const activeTab = document.querySelector(".nav-tab.active")?.dataset.tab;
        pane.classList.toggle("hidden", pane.dataset.tab !== activeTab);
      }
    });
    syncDiagnosticsStreamingState();
  });

  function numVal(id, fallback) {
    const raw = document.getElementById(id).value;
    if (raw === "") return fallback;
    const n = Number(raw);
    return Number.isFinite(n) ? n : NaN;
  }

  function applyTheme(theme) {
    document.documentElement.dataset.theme = theme === "dark" ? "dark" : "light";
  }

  function applyConfigBadges(cfg) {
    if (!cfg) return;
    applyTheme(cfg.theme);
    brainBadge.textContent = cfg.llmProvider === "ollama" ? "Ollama" : "Gemini";
    if (cfg.voiceReplyMode === "local_kokoro") {
      ttsBadge.textContent = "Kokoro Fallback";
      ttsBadge.classList.add("fallback");
    } else if (cfg.voiceReplyMode === "off") {
      ttsBadge.textContent = "Voice Muted";
      ttsBadge.classList.remove("fallback");
    } else {
      ttsBadge.textContent = "Gemini Voice";
      ttsBadge.classList.remove("fallback");
    }
  }

  async function populateVoicesDropdown(forceRefresh = false) {
    const sel = document.getElementById("cfg-ttsVoiceUnified");
    if (!sel || !invoke) return;
    try {
      const data = await invoke("list_tts_voices", { forceRefresh });
      sel.innerHTML = "";

      const gGroup = document.createElement("optgroup");
      gGroup.label = "Gemini Voices (Natural Studio)";
      const curG = document.getElementById("cfg-geminiVoice").value || currentConfig.geminiVoice || "Algieba";
      let matchedG = false;
      (data?.gemini || []).forEach((v) => {
        const opt = document.createElement("option");
        opt.value = `gemini:${v.displayName}`;
        opt.textContent = v.toneShort ? `${v.displayName} — ${v.toneShort}` : v.displayName;
        if (v.displayName.toLowerCase() === curG.toLowerCase() || v.id.toLowerCase() === curG.toLowerCase()) {
          if (currentConfig.voiceReplyMode !== "local_kokoro") opt.selected = true;
          matchedG = true;
        }
        gGroup.appendChild(opt);
      });
      if (!matchedG && curG) {
        const opt = document.createElement("option");
        opt.value = `gemini:${curG}`;
        opt.textContent = `${curG} (Custom)`;
        if (currentConfig.voiceReplyMode !== "local_kokoro") opt.selected = true;
        gGroup.appendChild(opt);
      }
      sel.appendChild(gGroup);

      const kGroup = document.createElement("optgroup");
      kGroup.label = "Offline Fallback (Kokoro)";
      const curK = document.getElementById("cfg-kokoroVoice").value || currentConfig.kokoroVoice || "bm_george";
      (data?.kokoro || []).forEach((v) => {
        const opt = document.createElement("option");
        opt.value = `kokoro:${v.id}`;
        opt.textContent = `${v.displayName} — ${v.toneShort}`;
        if (currentConfig.voiceReplyMode === "local_kokoro" && v.id === curK) opt.selected = true;
        kGroup.appendChild(opt);
      });
      sel.appendChild(kGroup);
    } catch {}
  }

  document.getElementById("cfg-ttsVoiceUnified")?.addEventListener("change", (e) => {
    const val = e.target.value || "";
    if (val.startsWith("gemini:")) {
      document.getElementById("cfg-geminiVoice").value = val.slice(7);
    } else if (val.startsWith("kokoro:")) {
      document.getElementById("cfg-kokoroVoice").value = val.slice(7);
    }
  });
  document.getElementById("btn-refresh-voices")?.addEventListener("click", () => populateVoicesDropdown(true));
  document.getElementById("btn-preview-voice")?.addEventListener("click", async () => {
    const btn = document.getElementById("btn-preview-voice");
    const st = document.getElementById("voice-preview-status");
    const selVal = document.getElementById("cfg-ttsVoiceUnified")?.value || `gemini:${document.getElementById("cfg-geminiVoice").value || "Algieba"}`;
    const isKokoro = selVal.startsWith("kokoro:");
    const engine = isKokoro ? "kokoro" : "gemini";
    const voiceId = isKokoro ? selVal.slice(7) : (selVal.startsWith("gemini:") ? selVal.slice(7) : selVal);
    btn.disabled = true;
    st.textContent = `Previewing ${voiceId}...`;
    try {
      const msg = await invoke?.("preview_tts_voice", { engine, voiceId });
      st.textContent = msg || `Played preview for ${voiceId}`;
    } catch (e) {
      st.textContent = `Preview error: ${e}`;
    } finally {
      btn.disabled = false;
    }
  });

  async function loadSettingsData() {
    if (!invoke) return;
    const boot = await invoke("get_bootstrap");
    currentConfig = boot.config || {};
    applyDerivedState(boot.state);
    applyConfigBadges(currentConfig);
    const sWarn = document.getElementById("settings-bt-warn");
    if (boot.btWarning) {
      btBadge.textContent = boot.btWarning;
      btBadge.classList.remove("hidden");
      sWarn.textContent = boot.btWarning;
      sWarn.classList.remove("hidden");
    } else {
      btBadge.textContent = "";
      btBadge.classList.add("hidden");
      sWarn.textContent = "";
      sWarn.classList.add("hidden");
    }

    const devs = await invoke("list_audio_devices");
    const populateSel = (selId, list, current) => {
      const sel = document.getElementById(selId);
      sel.innerHTML = '<option value="">System Default</option>';
      (list || []).forEach((d) => {
        const opt = document.createElement("option");
        opt.value = d.name;
        opt.textContent = d.isBluetoothHandsfree ? `${d.name} [BT HFP]` : d.name;
        if (d.name === current) opt.selected = true;
        sel.appendChild(opt);
      });
    };
    populateSel("cfg-micDeviceName", devs.inputs, currentConfig.micDeviceName);
    populateSel("cfg-trigMicSync", devs.inputs, currentConfig.micDeviceName);
    populateSel("cfg-speakerDeviceName", devs.outputs, currentConfig.speakerDeviceName);

    const setBool = (id, v) => { document.getElementById(id).checked = !!v; };
    const setVal = (id, v) => { document.getElementById(id).value = v ?? ""; };

    setBool("cfg-launchAtLogin", currentConfig.launchAtLogin);
    setBool("cfg-startMinimized", currentConfig.startMinimized);
    setVal("cfg-theme", currentConfig.theme || "light");
    setBool("cfg-goodbyeSignoffEnabled", currentConfig.goodbyeSignoffEnabled ?? true);
    setVal("cfg-responseSyncMode", currentConfig.responseSyncMode);
    setVal("cfg-customInstructions", currentConfig.customInstructions);
    setVal("cfg-llmProvider", currentConfig.llmProvider);
    setVal("cfg-geminiModel", currentConfig.geminiModel);
    setVal("cfg-ollamaBaseUrl", currentConfig.ollamaBaseUrl);
    setVal("cfg-ollamaModel", currentConfig.ollamaModel);
    setVal("cfg-ollamaNumCtx", currentConfig.ollamaNumCtx);
    setVal("cfg-ollamaKeepAlive", currentConfig.ollamaKeepAlive);
    setVal("cfg-sleepGpuGraceMinutes", currentConfig.sleepGpuGraceMinutes);
    setVal("cfg-thinkingMode", currentConfig.thinkingMode);
    setBool("cfg-preferNonHeadsetMic", currentConfig.preferNonHeadsetMic);
    setBool("cfg-headsetBargeIn", currentConfig.headsetBargeIn);
    setVal("cfg-voiceReplyMode", currentConfig.voiceReplyMode);
    setVal("cfg-geminiTtsModel", currentConfig.geminiTtsModel);
    setVal("cfg-geminiVoice", currentConfig.geminiVoice);
    setVal("cfg-kokoroVoice", currentConfig.kokoroVoice);
    setVal("cfg-ttsVolume", currentConfig.ttsVolume);
    setVal("cfg-ttsSpeed", currentConfig.ttsSpeed);
    setVal("cfg-trailingSilenceMs", currentConfig.trailingSilenceMs);
    setVal("cfg-discussionFollowupSec", currentConfig.discussionFollowupSec);
    setVal("cfg-sttVocabularyHints", currentConfig.sttVocabularyHints);
    setBool("cfg-wakeWordEnabled", currentConfig.wakeWordEnabled);
    setBool("cfg-micMuted", currentConfig.micMuted);
    setBool("cfg-wakeChime", currentConfig.wakeChime);
    setVal("cfg-wakeSensitivity", currentConfig.wakeSensitivity);
    setBool("cfg-hotkeyEnabled", currentConfig.hotkeyEnabled);
    setVal("cfg-toggleShortcut", currentConfig.toggleShortcut);
    setVal("cfg-voiceShortcut", currentConfig.voiceShortcut);
    setVal("cfg-killSwitchShortcut", currentConfig.killSwitchShortcut);
    setBool("cfg-streamDeckEnabled", currentConfig.streamDeckEnabled);
    setVal("cfg-streamDeckPort", currentConfig.streamDeckPort);
    setBool("cfg-relaxedTier1", currentConfig.relaxedTier1);
    setBool("cfg-releaseWebviewOnSleep", currentConfig.releaseWebviewOnSleep);
    setBool("cfg-googleEnableCalendar", currentConfig.googleEnableCalendar ?? true);
    setBool("cfg-googleEnableTasks", currentConfig.googleEnableTasks ?? true);
    setBool("cfg-googleEnableGmail", currentConfig.googleEnableGmail ?? true);
    setBool("cfg-googleEnableContacts", currentConfig.googleEnableContacts ?? true);
    setBool("cfg-googleEnableDrive", currentConfig.googleEnableDrive ?? false);
    setBool("cfg-googleGeminiAllowGmail", currentConfig.googleGeminiAllowGmail ?? false);
    setBool("cfg-googleGeminiAllowDrive", currentConfig.googleGeminiAllowDrive ?? false);
    updateGoogleAccountBanner(currentConfig);

    populateVoicesDropdown(false);
    refreshMemories();
  }

  document.getElementById("cfg-trigMicSync").onchange = (e) => {
    document.getElementById("cfg-micDeviceName").value = e.target.value;
  };
  document.getElementById("cfg-micDeviceName").onchange = (e) => {
    document.getElementById("cfg-trigMicSync").value = e.target.value;
  };

  // Interactive Hotkey Recorders (suspends OS hotkeys while recording)
  document.querySelectorAll(".hotkey-input").forEach((inp) => {
    let beforeVal = "";
    inp.addEventListener("focus", () => {
      beforeVal = inp.value;
      inp.classList.add("recording");
      invoke?.("suspend_hotkeys", { suspend: true });
    });
    inp.addEventListener("blur", () => {
      inp.classList.remove("recording");
      invoke?.("suspend_hotkeys", { suspend: false });
    });
    inp.addEventListener("keydown", (e) => {
      e.preventDefault();
      if (e.key === "Escape" && !e.ctrlKey && !e.altKey && !e.shiftKey) {
        inp.value = beforeVal;
        inp.blur();
        return;
      }
      if (e.key === "Enter" && !e.ctrlKey && !e.altKey && !e.shiftKey) {
        beforeVal = inp.value;
        inp.blur();
        return;
      }
      if (["Control", "Alt", "Shift", "Meta"].includes(e.key)) return;
      const mods = [];
      if (e.ctrlKey) mods.push("Control");
      if (e.altKey) mods.push("Alt");
      if (e.shiftKey) mods.push("Shift");
      if (mods.length === 0) {
        document.getElementById("hotkey-status-msg").textContent = "Bare keys blocked — include Ctrl, Alt, or Shift.";
        return;
      }
      let keyName = null;
      if (e.code && e.code.startsWith("Key") && e.code.length === 4) {
        keyName = e.code.slice(3);
      } else if (e.code && e.code.startsWith("Digit") && e.code.length === 6) {
        keyName = e.code.slice(5);
      } else if (e.code === "Space" || e.key === " ") {
        keyName = "Space";
      } else if (/^F([1-9]|1[0-2])$/.test(e.key)) {
        keyName = e.key;
      } else if (e.key.length === 1) {
        keyName = e.key.toUpperCase();
      } else {
        keyName = e.key;
      }
      inp.value = `${mods.join("+")}+${keyName}`;
      document.getElementById("hotkey-status-msg").textContent = `Recorded ${inp.value} — press Enter to confirm or Esc to cancel.`;
    });
  });

  document.querySelectorAll(".clr-hk").forEach((btn) => {
    btn.onclick = () => {
      document.getElementById(btn.dataset.target).value = "";
    };
  });

  document.getElementById("btn-save-settings").onclick = async () => {
    if (!invoke) return;
    const ollamaNumCtx = numVal("cfg-ollamaNumCtx", 8192);
    const sleepGpuGraceMinutes = numVal("cfg-sleepGpuGraceMinutes", 5);
    const ttsVolume = numVal("cfg-ttsVolume", 1.0);
    const ttsSpeed = numVal("cfg-ttsSpeed", 1.02);
    const trailingSilenceMs = numVal("cfg-trailingSilenceMs", 200);
    const discussionFollowupSec = numVal("cfg-discussionFollowupSec", 8);
    const wakeSensitivity = numVal("cfg-wakeSensitivity", 0.5);
    const streamDeckPort = numVal("cfg-streamDeckPort", 47621);
    const numericPairs = [
      ["ollamaNumCtx", ollamaNumCtx],
      ["sleepGpuGraceMinutes", sleepGpuGraceMinutes],
      ["ttsVolume", ttsVolume],
      ["ttsSpeed", ttsSpeed],
      ["trailingSilenceMs", trailingSilenceMs],
      ["discussionFollowupSec", discussionFollowupSec],
      ["wakeSensitivity", wakeSensitivity],
      ["streamDeckPort", streamDeckPort],
    ];
    for (const [label, val] of numericPairs) {
      if (!Number.isFinite(val)) {
        settingsToast.style.color = "var(--danger)";
        settingsToast.textContent = `Invalid numeric value for ${label}.`;
        return;
      }
    }
    const patch = {
      launchAtLogin: document.getElementById("cfg-launchAtLogin").checked,
      startMinimized: document.getElementById("cfg-startMinimized").checked,
      theme: document.getElementById("cfg-theme").value,
      goodbyeSignoffEnabled: document.getElementById("cfg-goodbyeSignoffEnabled").checked,
      responseSyncMode: document.getElementById("cfg-responseSyncMode").value,
      customInstructions: document.getElementById("cfg-customInstructions").value,
      llmProvider: document.getElementById("cfg-llmProvider").value,
      geminiModel: document.getElementById("cfg-geminiModel").value,
      apiKeyPlain: document.getElementById("cfg-apiKey").value || null,
      ollamaBaseUrl: document.getElementById("cfg-ollamaBaseUrl").value,
      ollamaModel: document.getElementById("cfg-ollamaModel").value,
      ollamaNumCtx,
      ollamaKeepAlive: document.getElementById("cfg-ollamaKeepAlive").value,
      sleepGpuGraceMinutes,
      thinkingMode: document.getElementById("cfg-thinkingMode").value,
      micDeviceName: document.getElementById("cfg-micDeviceName").value,
      preferNonHeadsetMic: document.getElementById("cfg-preferNonHeadsetMic").checked,
      headsetBargeIn: document.getElementById("cfg-headsetBargeIn").checked,
      speakerDeviceName: document.getElementById("cfg-speakerDeviceName").value,
      voiceReplyMode: document.getElementById("cfg-voiceReplyMode").value,
      geminiTtsModel: document.getElementById("cfg-geminiTtsModel").value,
      geminiVoice: document.getElementById("cfg-geminiVoice").value,
      kokoroVoice: document.getElementById("cfg-kokoroVoice").value,
      ttsVolume,
      ttsSpeed,
      trailingSilenceMs,
      discussionFollowupSec,
      sttVocabularyHints: document.getElementById("cfg-sttVocabularyHints").value,
      wakeWordEnabled: document.getElementById("cfg-wakeWordEnabled").checked,
      micMuted: document.getElementById("cfg-micMuted").checked,
      wakeChime: document.getElementById("cfg-wakeChime").checked,
      wakeSensitivity,
      hotkeyEnabled: document.getElementById("cfg-hotkeyEnabled").checked,
      toggleShortcut: document.getElementById("cfg-toggleShortcut").value,
      voiceShortcut: document.getElementById("cfg-voiceShortcut").value,
      killSwitchShortcut: document.getElementById("cfg-killSwitchShortcut").value,
      streamDeckEnabled: document.getElementById("cfg-streamDeckEnabled").checked,
      streamDeckPort,
      relaxedTier1: document.getElementById("cfg-relaxedTier1").checked,
      googleClientIdPlain: document.getElementById("cfg-googleClientId").value || null,
      googleClientSecretPlain: document.getElementById("cfg-googleClientSecret").value || null,
      googleEnableCalendar: document.getElementById("cfg-googleEnableCalendar").checked,
      googleEnableTasks: document.getElementById("cfg-googleEnableTasks").checked,
      googleEnableGmail: document.getElementById("cfg-googleEnableGmail").checked,
      googleEnableContacts: document.getElementById("cfg-googleEnableContacts").checked,
      googleEnableDrive: document.getElementById("cfg-googleEnableDrive").checked,
      googleGeminiAllowGmail: document.getElementById("cfg-googleGeminiAllowGmail").checked,
      googleGeminiAllowDrive: document.getElementById("cfg-googleGeminiAllowDrive").checked,
      githubTokenPlain: document.getElementById("cfg-githubToken").value || null,
      releaseWebviewOnSleep: document.getElementById("cfg-releaseWebviewOnSleep").checked,
    };
    try {
      const updated = await invoke("save_config", { patch });
      currentConfig = updated || currentConfig;
      applyConfigBadges(currentConfig);
      document.getElementById("cfg-apiKey").value = "";
      document.getElementById("cfg-googleClientSecret").value = "";
      document.getElementById("cfg-githubToken").value = "";
      settingsToast.style.color = "var(--ok)";
      settingsToast.textContent = "Saved & applied live.";
      setTimeout(() => (settingsToast.textContent = ""), 2500);
    } catch (err) {
      settingsToast.style.color = "var(--danger)";
      settingsToast.textContent = String(err);
    }
  };

  // Raw 3s Mic Loopback Test
  document.getElementById("btn-loopback-3s").onclick = async () => {
    const btn = document.getElementById("btn-loopback-3s");
    const st = document.getElementById("loopback-status");
    btn.disabled = true;
    st.textContent = "Recording 3 seconds...";
    try {
      const res = await invoke("run_mic_loopback_3s");
      const info = `Captured ${(res.durationMs / 1000).toFixed(1)}s on ${res.deviceName} · RMS ${res.rmsDbfs.toFixed(1)} dBFS`;
      st.textContent = `${info} · Playing back...`;
      const ctx = new AudioContext({ sampleRate: res.sampleRate });
      const buf = ctx.createBuffer(1, res.samples.length, res.sampleRate);
      buf.getChannelData(0).set(res.samples);
      const src = ctx.createBufferSource();
      src.buffer = buf;
      src.connect(ctx.destination);
      src.onended = () => {
        ctx.close().catch(() => {});
        st.textContent = `${info} · Playback complete.`;
        btn.disabled = false;
      };
      src.start();
    } catch (e) {
      st.textContent = "Loopback failed: " + e;
      btn.disabled = false;
    }
  };

  document.getElementById("btn-test-wake").onclick = async () => {
    wakeTestActive = !wakeTestActive;
    wakePeak = 0;
    document.getElementById("btn-test-wake").textContent = wakeTestActive ? "Test Wake Phrase: ON (Listening)" : "Test Wake Phrase: Off";
    await invoke?.("set_wake_test_mode", { enabled: wakeTestActive });
  };

  document.getElementById("btn-copy-sd-token").onclick = async () => {
    try {
      const tok = await invoke?.("get_stream_deck_token");
      if (tok) {
        await navigator.clipboard?.writeText(tok);
        document.getElementById("sd-status-msg").textContent = "Auth token copied to clipboard.";
      }
    } catch (e) {
      document.getElementById("sd-status-msg").textContent = "Copy failed: " + e;
    }
  };
  document.getElementById("btn-test-sd").onclick = async () => {
    try {
      const res = await invoke?.("test_stream_deck_bridge");
      document.getElementById("sd-status-msg").textContent = res || "Bridge reachable.";
    } catch (e) {
      document.getElementById("sd-status-msg").textContent = "Bridge error: " + e;
    }
  };

  document.getElementById("btn-cfg-sleep-gpu").onclick = async () => {
    try {
      await invoke?.("sleep_gpu_now");
      settingsToast.style.color = "var(--ok)";
      settingsToast.textContent = "GPU VRAM unload requested.";
      setTimeout(() => (settingsToast.textContent = ""), 2000);
    } catch (e) {
      settingsToast.style.color = "var(--danger)";
      settingsToast.textContent = String(e);
    }
  };
  document.getElementById("btn-cfg-restart").onclick = () => invoke?.("restart_app");
  document.getElementById("btn-cfg-quit").onclick = () => invoke?.("quit_app");

  function updateGoogleAccountBanner(cfg) {
    const statusEl = document.getElementById("google-status-text");
    const banEl = document.getElementById("google-expiry-banner");
    if (!statusEl || !cfg) return;
    if (cfg.googleTokenExpired) {
      statusEl.textContent = "Sign-in expired (reconnect required)";
      statusEl.style.color = "var(--danger)";
      banEl?.classList.remove("hidden");
    } else if (cfg.googleConnected) {
      statusEl.textContent = cfg.googleConnectedEmail ? `Connected (${cfg.googleConnectedEmail})` : "Connected";
      statusEl.style.color = "var(--ok)";
      banEl?.classList.add("hidden");
    } else {
      statusEl.textContent = cfg.hasGoogleCredentials ? "Ready to connect" : "Missing credentials.json / Client ID";
      statusEl.style.color = "var(--text-dim)";
      banEl?.classList.add("hidden");
    }
  }

  document.getElementById("btn-google-import")?.addEventListener("click", () => {
    document.getElementById("google-creds-file")?.click();
  });
  document.getElementById("google-creds-file")?.addEventListener("change", async (e) => {
    const file = e.target?.files?.[0];
    if (!file) return;
    const txt = await file.text();
    try {
      const updated = await invoke("google_import_credentials", { jsonText: txt });
      currentConfig = updated;
      updateGoogleAccountBanner(updated);
      settingsToast.style.color = "var(--ok)";
      settingsToast.textContent = "Imported Google OAuth credentials (DPAPI encrypted).";
    } catch (err) {
      settingsToast.style.color = "var(--danger)";
      settingsToast.textContent = String(err);
    }
  });
  document.getElementById("btn-google-connect")?.addEventListener("click", async () => {
    try {
      settingsToast.style.color = "var(--accent)";
      settingsToast.textContent = "Opening browser for Google PKCE sign-in…";
      const updated = await invoke("google_connect");
      currentConfig = updated;
      updateGoogleAccountBanner(updated);
      settingsToast.style.color = "var(--ok)";
      settingsToast.textContent = "Google Account connected.";
    } catch (err) {
      settingsToast.style.color = "var(--danger)";
      settingsToast.textContent = String(err);
    }
  });
  document.getElementById("btn-google-disconnect")?.addEventListener("click", async () => {
    try {
      const updated = await invoke("google_disconnect");
      currentConfig = updated;
      updateGoogleAccountBanner(updated);
      settingsToast.style.color = "var(--ok)";
      settingsToast.textContent = "Google Account disconnected.";
    } catch (err) {
      settingsToast.style.color = "var(--danger)";
      settingsToast.textContent = String(err);
    }
  });

  async function refreshMemories() {
    const query = (document.getElementById("mem-search-input")?.value || "").trim();
    const tier = document.getElementById("mem-tier-filter")?.value || "";
    const list = await invoke?.("list_memories_filtered", { query, tier: tier || null });
    const wrap = document.getElementById("memories-list");
    if (!wrap) return;
    wrap.innerHTML = "";
    if (!list || !list.length) {
      wrap.innerHTML = `<span class="hint">No saved memories match this filter.</span>`;
      return;
    }
    list.forEach((m) => {
      const row = document.createElement("div");
      row.className = "setting-row";
      row.style.cssText = "flex-direction:column;align-items:stretch;gap:6px;padding:8px;border:1px solid var(--border);border-radius:8px;background:var(--surface-alt, transparent);";

      const top = document.createElement("div");
      top.style.cssText = "display:flex;justify-content:space-between;align-items:center;gap:8px;flex-wrap:wrap;";
      const meta = document.createElement("div");
      meta.innerHTML = `<strong>${escapeHtml(m.key)}</strong> <span class="badge">${escapeHtml(m.tier || "cloud_safe")}</span> <span class="badge">src:${escapeHtml(m.source || "user_direct")}</span>`;
      const actions = document.createElement("div");
      actions.style.cssText = "display:flex;gap:6px;";

      const textDiv = document.createElement("div");
      textDiv.textContent = m.content;
      textDiv.style.cssText = "color:var(--ink-secondary);word-break:break-word;";

      const editBtn = document.createElement("button");
      editBtn.className = "pill-btn";
      editBtn.type = "button";
      editBtn.textContent = "Edit";
      editBtn.onclick = () => {
        textDiv.innerHTML = "";
        const inp = document.createElement("input");
        inp.type = "text";
        inp.value = m.content;
        inp.style.cssText = "width:100%;margin-bottom:4px;";
        const tierSel = document.createElement("select");
        ["cloud_safe", "sanitized_summary", "local_private"].forEach((t) => {
          const opt = document.createElement("option");
          opt.value = t;
          opt.textContent = t;
          if ((m.tier || "cloud_safe") === t) opt.selected = true;
          tierSel.appendChild(opt);
        });
        const saveBtn = document.createElement("button");
        saveBtn.className = "pill-btn";
        saveBtn.type = "button";
        saveBtn.textContent = "Save";
        saveBtn.onclick = async () => {
          await invoke("update_memory", {
            id: m.id,
            category: m.category || "fact",
            content: inp.value,
            tier: tierSel.value,
          });
          refreshMemories();
        };
        const bar = document.createElement("div");
        bar.style.cssText = "display:flex;gap:6px;align-items:center;";
        bar.appendChild(tierSel);
        bar.appendChild(saveBtn);
        textDiv.appendChild(inp);
        textDiv.appendChild(bar);
      };

      const delBtn = document.createElement("button");
      delBtn.className = "pill-btn";
      delBtn.type = "button";
      delBtn.textContent = "Forget";
      delBtn.onclick = async () => {
        await invoke("forget_memory", { keyOrId: m.id });
        refreshMemories();
      };

      actions.appendChild(editBtn);
      actions.appendChild(delBtn);
      top.appendChild(meta);
      top.appendChild(actions);
      row.appendChild(top);
      row.appendChild(textDiv);
      wrap.appendChild(row);
    });
  }

  document.getElementById("mem-search-input")?.addEventListener("input", () => refreshMemories());
  document.getElementById("mem-tier-filter")?.addEventListener("change", () => refreshMemories());
  document.getElementById("btn-mem-export")?.addEventListener("click", async () => {
    const jsonText = await invoke?.("export_memories_json");
    if (!jsonText) return;
    const blob = new Blob([jsonText], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "jarvis-memories-export.json";
    a.click();
    URL.revokeObjectURL(url);
  });

  async function refreshAudits() {
    const logs = await invoke?.("get_audit_logs");
    const extEl = document.getElementById("external-audit-list");
    extEl.textContent = (logs?.external || [])
      .map((e) => `[${e.ts}] ${e.decision.toUpperCase()} ${e.destination} (${e.dataClass}): ${e.reason}`)
      .join("\n") || "No outbound requests recorded.";

    const toolEl = document.getElementById("tool-audit-list");
    toolEl.innerHTML = "";
    (logs?.tools || []).forEach((t) => {
      const row = document.createElement("div");
      row.className = "setting-row";
      row.innerHTML = `<span>[${escapeHtml(t.status)}] <strong>${escapeHtml(t.tool)}</strong> · ${escapeHtml(t.target || t.summary)}</span>`;
      if (t.backupId) {
        const b = document.createElement("button");
        b.className = "pill-btn";
        b.textContent = "Restore Backup";
        b.onclick = async () => {
          try {
            await invoke("restore_backup", { backupId: t.backupId });
            b.textContent = "Restored";
          } catch (e) {
            b.textContent = "Restore Failed";
            b.title = String(e);
          }
        };
        row.appendChild(b);
      }
      toolEl.appendChild(row);
    });
  }
  document.getElementById("btn-refresh-audit").onclick = refreshAudits;

  async function refreshStorage() {
    const s = await invoke?.("get_storage_usage");
    if (!s) return;
    document.getElementById("storage-breakdown").textContent =
      `Models: ${s.modelsMb} MB · Runtime: ${s.runtimeMb} MB · WebView2 Cache: ${s.webviewCacheMb} MB · Logs & DB: ${s.logsAndDbMb} MB · Backups: ${s.backupsMb} MB · TOTAL: ${s.totalMb} MB`;
  }
  document.getElementById("btn-refresh-storage").onclick = refreshStorage;
  document.getElementById("btn-clean-storage").onclick = async () => {
    await invoke?.("clean_storage_now");
    refreshStorage();
  };
  document.getElementById("btn-export-config").onclick = async () => {
    const json = await invoke?.("export_config_safe");
    if (json) await navigator.clipboard?.writeText(json);
    settingsToast.textContent = "Safe config (no secrets) copied.";
  };

  function renderDiagnostics() {
    if (diagPaused) return;
    const minLevel = document.getElementById("diag-level-filter").value;
    const rank = { debug: 0, info: 1, warn: 2, error: 3 };
    const want = minLevel === "all" ? 0 : rank[minLevel] || 0;
    const el = document.getElementById("diag-log");
    el.textContent = diagEntries
      .filter((e) => (rank[e.level] ?? 1) >= want)
      .map((e) => `${e.ts} [${e.level.toUpperCase()}][${e.category}] ${e.message}`)
      .join("\n");
    el.scrollTop = el.scrollHeight;
  }

  async function refreshDiagnostics() {
    diagEntries = (await invoke?.("get_diagnostics_snapshot")) || [];
    renderDiagnostics();
  }
  document.getElementById("diag-level-filter").onchange = renderDiagnostics;
  document.getElementById("btn-diag-pause").onclick = (e) => {
    diagPaused = !diagPaused;
    e.target.textContent = diagPaused ? "Resume" : "Pause";
    if (!diagPaused) renderDiagnostics();
  };
  document.getElementById("btn-diag-copy").onclick = () => {
    navigator.clipboard?.writeText(document.getElementById("diag-log").textContent || "");
  };
  document.getElementById("btn-diag-clear").onclick = async () => {
    diagEntries = [];
    await invoke?.("clear_diagnostics");
    renderDiagnostics();
  };

  // Tauri Event Listeners
  if (listen) {
    listen("jarvis:state", (ev) => applyDerivedState(ev.payload));
    listen("jarvis:config-updated", (ev) => {
      if (ev.payload) {
        currentConfig = ev.payload;
        applyConfigBadges(ev.payload);
      }
    });
    listen("jarvis:hud-shown", () => {
      if (settingsView.classList.contains("hidden")) {
        setTimeout(() => promptInput?.focus(), 20);
      }
    });
    listen("jarvis:user-turn", (ev) => {
      if (ev.payload?.text && !ev.payload?.fromUi) appendUserBubble(ev.payload.text);
    });
    listen("jarvis:turn-start", (ev) => {
      const p = ev.payload || {};
      if (typeof p.turnId === "number") {
        if (p.turnId < activeTurnId) return;
        activeTurnId = p.turnId;
      }
      ensureAssistantTurn(p.turnId, p.provider);
      brainBadge.textContent = p.provider || "Gemini";
    });
    listen("jarvis:tone-mode", (ev) => {
      const mode = ev.payload?.mode || "normal";
      toneBadge.textContent = "Serious Mode";
      toneBadge.classList.toggle("hidden", mode !== "serious");
    });
    listen("jarvis:timer-fired", (ev) => {
      const label = ev.payload?.label || "Timer completed";
      const t = ensureAssistantTurn("timer-" + Date.now(), "Timer");
      t.text = `Timer fired: **${label}**`;
      t.body.innerHTML = renderMarkdownSafe(t.text);
      chatScroll.scrollTop = chatScroll.scrollHeight;
    });
    listen("jarvis:text-delta", (ev) => {
      const p = ev.payload || {};
      if (typeof p.turnId === "number" && (p.turnId < activeTurnId || stoppedTurnIds.has(p.turnId))) {
        return;
      }
      const t = ensureAssistantTurn(p.turnId, p.provider);
      t.text += p.delta || "";
      t.body.innerHTML = renderMarkdownSafe(t.text);
      chatScroll.scrollTop = chatScroll.scrollHeight;
    });
    listen("jarvis:turn-final", (ev) => {
      const p = ev.payload || {};
      if (typeof p.turnId === "number" && (p.turnId < activeTurnId || stoppedTurnIds.has(p.turnId))) {
        return;
      }
      if (!p.text) return;
      const t = ensureAssistantTurn(p.turnId, p.provider);
      t.text = p.text;
      t.body.innerHTML = renderMarkdownSafe(t.text);
      chatScroll.scrollTop = chatScroll.scrollHeight;
    });
    listen("jarvis:tool-chip", (ev) => {
      const p = ev.payload || {};
      if (typeof p.turnId === "number" && (p.turnId < activeTurnId || stoppedTurnIds.has(p.turnId))) {
        return;
      }
      const t = ensureAssistantTurn(p.turnId, p.provider);
      t.details.classList.remove("hidden");
      const chip = document.createElement("span");
      chip.className = "tool-chip" + (p.ok ? "" : " fail");
      chip.textContent = p.summary;
      t.chips.appendChild(chip);
    });
    listen("jarvis:partial-stt", (ev) => {
      const txt = ev.payload?.partial || "";
      if (txt) {
        partialStrip.textContent = "Listening: " + txt;
        partialStrip.classList.remove("hidden");
      }
    });
    listen("jarvis:tts-status", (ev) => {
      const p = ev.payload || {};
      if (p.engine === "local_fallback") {
        ttsBadge.textContent = p.reason ? `Kokoro Fallback` : "Kokoro Fallback";
        ttsBadge.title = p.reason || "Gemini TTS unavailable";
        ttsBadge.classList.add("fallback");
      } else if (p.engine === "off") {
        ttsBadge.textContent = "Voice Muted";
        ttsBadge.title = p.reason || "Voice replies muted";
        ttsBadge.classList.remove("fallback");
      } else {
        ttsBadge.textContent = "Gemini Voice";
        ttsBadge.title = p.model || "";
        ttsBadge.classList.remove("fallback");
      }
    });
    listen("jarvis:confirm-request", (ev) => {
      const p = ev.payload || {};
      if (typeof p.turnId === "number" && p.turnId < activeTurnId) return;
      activeConfirmId = p.requestId;
      confirmTitle.textContent = `Confirm: ${p.toolName}`;
      confirmTarget.textContent = p.canonicalTarget || p.summary;
      confirmRisks.textContent = (p.risks || []).join(" · ");
      confirmCard.classList.remove("hidden");
    });
    listen("jarvis:mic-level", (ev) => {
      const dbfs = ev.payload?.dbfs ?? -60;
      const pct = Math.max(0, Math.min(100, ((dbfs + 60) / 60) * 100));
      document.documentElement.style.setProperty("--ring-scale", (1 + pct * 0.0045).toFixed(3));
      const vFill = document.getElementById("voice-db-fill");
      const tFill = document.getElementById("trig-db-fill");
      const lbl = document.getElementById("voice-db-label");
      if (vFill) vFill.style.width = `${pct.toFixed(0)}%`;
      if (tFill) tFill.style.width = `${pct.toFixed(0)}%`;
      if (lbl) lbl.textContent = `${dbfs.toFixed(1)} dB`;
    });
    listen("jarvis:wake-score", (ev) => {
      const s = ev.payload?.score ?? 0;
      wakePeak = Math.max(wakePeak, s);
      const fill = document.getElementById("wake-score-fill");
      const lbl = document.getElementById("wake-score-label");
      if (fill) fill.style.width = `${Math.min(100, s * 100).toFixed(0)}%`;
      if (lbl) lbl.textContent = `${s.toFixed(2)} (peak ${wakePeak.toFixed(2)})`;
    });
    listen("jarvis:diag", (ev) => {
      if (ev.payload) {
        diagEntries.push(ev.payload);
        if (diagEntries.length > 3000) diagEntries.shift();
        renderDiagnostics();
      }
    });
  }

  invoke?.("get_bootstrap").then((b) => {
    if (b?.state) applyDerivedState(b.state);
    if (b?.config) applyConfigBadges(b.config);
    if (b?.btWarning) {
      btBadge.textContent = b.btWarning;
      btBadge.classList.remove("hidden");
    } else {
      btBadge.classList.add("hidden");
    }
    if (b?.activeTurn && b.activeTurn.turnId >= activeTurnId) {
      activeTurnId = b.activeTurn.turnId;
      brainBadge.textContent = b.activeTurn.provider || "Gemini";
      if (b.activeTurn.userPrompt) appendUserBubble(b.activeTurn.userPrompt);
      const t = ensureAssistantTurn(b.activeTurn.turnId, b.activeTurn.provider);
      if (b.activeTurn.partialText) {
        t.text = b.activeTurn.partialText;
        t.body.innerHTML = renderMarkdownSafe(t.text);
      }
    }
    promptInput?.focus();
    invoke?.("mark_ui_ready");
  });
})();
