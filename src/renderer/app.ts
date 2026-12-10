import type {
  ApprovalRequest,
  AuditEntry,
  ChatMessage,
  IndexedFile,
  IndexStatus,
  JarvisBridge,
  PublicConfig,
  ToolStepSummary,
  VoiceReplyMode,
} from '../shared/types';
import { VoiceRecorder } from './voice-recorder';

declare global {
  interface Window {
    jarvis: JarvisBridge;
  }
}

type ActiveView = 'compact' | 'results' | 'chat' | 'settings' | 'audit';

const hud = document.getElementById('hud') as HTMLDivElement;
const promptInput = document.getElementById('prompt-input') as HTMLInputElement;
const voiceWave = document.getElementById('voice-wave') as HTMLCanvasElement;
const btnScreen = document.getElementById('btn-screen') as HTMLButtonElement;
const btnMic = document.getElementById('btn-mic') as HTMLButtonElement;
const btnTts = document.getElementById('btn-tts') as HTMLButtonElement;
const ttsLabel = document.getElementById('tts-label') as HTMLSpanElement;
const btnNewChat = document.getElementById('btn-new-chat') as HTMLButtonElement;
const btnAudit = document.getElementById('btn-audit') as HTMLButtonElement;
const btnSettings = document.getElementById('btn-settings') as HTMLButtonElement;
const indexDot = document.getElementById('index-dot') as HTMLSpanElement;
const indexStatusText = document.getElementById('index-status-text') as HTMLSpanElement;
const shortcutHint = document.getElementById('shortcut-hint') as HTMLSpanElement;
const btnKeyHint = document.getElementById('btn-key-hint') as HTMLButtonElement;
const btnStop = document.getElementById('btn-stop') as HTMLButtonElement;

const panelResults = document.getElementById('panel-results') as HTMLElement;
const askRow = document.getElementById('ask-row') as HTMLDivElement;
const askRowQuery = document.getElementById('ask-row-query') as HTMLSpanElement;
const resultsList = document.getElementById('results-list') as HTMLDivElement;

const panelChat = document.getElementById('panel-chat') as HTMLElement;
const chatMessagesEl = document.getElementById('chat-messages') as HTMLDivElement;
const toolStepsBar = document.getElementById('tool-steps-bar') as HTMLDivElement;
const approvalContainer = document.getElementById('approval-container') as HTMLDivElement;

const panelSettings = document.getElementById('panel-settings') as HTMLElement;
const btnSettingsBack = document.getElementById('btn-settings-back') as HTMLButtonElement;
const cfgApiKey = document.getElementById('cfg-apikey') as HTMLInputElement;
const btnTestKey = document.getElementById('btn-test-key') as HTMLButtonElement;
const btnGetKey = document.getElementById('btn-get-key') as HTMLButtonElement;
const cfgKeyStatus = document.getElementById('cfg-key-status') as HTMLElement;
const cfgModel = document.getElementById('cfg-model') as HTMLSelectElement;
const cfgVoiceMode = document.getElementById('cfg-voice-mode') as HTMLSelectElement;
const cfgTtsVoice = document.getElementById('cfg-tts-voice') as HTMLSelectElement;
const btnTestVoice = document.getElementById('btn-test-voice') as HTMLButtonElement;
const cfgToggleShortcut = document.getElementById('cfg-toggle-shortcut') as HTMLInputElement;
const cfgVoiceShortcut = document.getElementById('cfg-voice-shortcut') as HTMLInputElement;
const cfgShortcutActive = document.getElementById('cfg-shortcut-active') as HTMLElement;
const cfgRootsList = document.getElementById('cfg-roots-list') as HTMLDivElement;
const btnAddFolder = document.getElementById('btn-add-folder') as HTMLButtonElement;
const btnReindexNow = document.getElementById('btn-reindex-now') as HTMLButtonElement;
const cfgInstructions = document.getElementById('cfg-instructions') as HTMLTextAreaElement;
const cfgLaunchLogin = document.getElementById('cfg-launch-login') as HTMLInputElement;
const cfgGoogleId = document.getElementById('cfg-google-id') as HTMLInputElement;
const cfgGoogleSecret = document.getElementById('cfg-google-secret') as HTMLInputElement;
const cfgGoogleStatus = document.getElementById('cfg-google-status') as HTMLElement;
const btnGoogleImport = document.getElementById('btn-google-import') as HTMLButtonElement;
const btnGoogleConnect = document.getElementById('btn-google-connect') as HTMLButtonElement;
const btnGoogleConsole = document.getElementById('btn-google-console') as HTMLButtonElement;
const cfgGithubToken = document.getElementById('cfg-github-token') as HTMLInputElement;
const btnTestGithub = document.getElementById('btn-test-github') as HTMLButtonElement;
const btnGetGithub = document.getElementById('btn-get-github') as HTMLButtonElement;
const cfgGithubStatus = document.getElementById('cfg-github-status') as HTMLElement;
const btnSaveSettings = document.getElementById('btn-save-settings') as HTMLButtonElement;
const cfgSaveToast = document.getElementById('cfg-save-toast') as HTMLDivElement;

const panelAudit = document.getElementById('panel-audit') as HTMLElement;
const btnAuditBack = document.getElementById('btn-audit-back') as HTMLButtonElement;
const auditList = document.getElementById('audit-list') as HTMLDivElement;

const recorder = new VoiceRecorder();
const waveBars = new Array<number>(20).fill(0.08);

let activeView: ActiveView = 'compact';
let currentConfig: PublicConfig | null = null;
let searchResults: IndexedFile[] = [];
let selectedIndex = -1; // -1 = Ask Jarvis top row
let searchDebounce: number | null = null;
let messages: ChatMessage[] = [];
let activeToolSteps = new Map<string, ToolStepSummary>();
let pendingApproval: ApprovalRequest | null = null;
let isThinking = false;
let activeTurnId = 0;
let streamingMessageId: string | null = null;
let streamRenderPending = false;
let currentAudioPlayer: HTMLAudioElement | null = null;
let draftRoots: string[] = [];

function setHudStateClass(state: 'idle' | 'listening' | 'thinking' | 'approval'): void {
  hud.classList.remove('state-idle', 'state-listening', 'state-thinking', 'state-approval');
  hud.classList.add(`state-${state}`);
}

function setView(view: ActiveView): void {
  activeView = view;
  panelResults.classList.toggle('hidden', view !== 'results');
  panelChat.classList.toggle('hidden', view !== 'chat');
  panelSettings.classList.toggle('hidden', view !== 'settings');
  panelAudit.classList.toggle('hidden', view !== 'audit');
  syncWindowHeight();
}

function syncWindowHeight(): void {
  requestAnimationFrame(() => {
    const rect = hud.getBoundingClientRect();
    const target = Math.max(96, Math.ceil(rect.height) + 4);
    void window.jarvis.resizeWindow(target);
  });
}

function renderStatus(status: IndexStatus): void {
  indexDot.classList.remove('indexing', 'error');
  if (status.state === 'indexing') {
    indexDot.classList.add('indexing');
    const folderName = status.currentFolder ? status.currentFolder.split(/[\\/]/).pop() : '';
    indexStatusText.textContent = `Indexing ${folderName || 'files'}… (${status.totalFiles.toLocaleString()} found)`;
  } else if (status.state === 'error') {
    indexDot.classList.add('error');
    indexStatusText.textContent = `Index error: ${status.error ?? 'unknown'}`;
  } else {
    indexStatusText.textContent = `${status.totalFiles.toLocaleString()} files indexed · Ready`;
  }
}

function updateConfigBadges(cfg: PublicConfig): void {
  currentConfig = cfg;
  const labelMap: Record<VoiceReplyMode, string> = {
    off: 'Voice: Off',
    browser: 'Voice: Local',
    gemini: 'Voice: Gemini',
  };
  ttsLabel.textContent = labelMap[cfg.voiceReplyMode];
  btnKeyHint.classList.toggle('hidden', cfg.hasApiKey);
  shortcutHint.textContent = `${cfg.activeToggleShortcut} · ${cfg.activeVoiceShortcut}`;
}

function populateSettingsForm(cfg: PublicConfig): void {
  cfgApiKey.value = '';
  cfgApiKey.placeholder = cfg.hasApiKey
    ? `Saved (${cfg.apiKeySource}: ${cfg.apiKeyPreview}) — enter new key to replace`
    : 'Paste Gemini API key (AIza...)';
  cfgKeyStatus.textContent = cfg.hasApiKey
    ? `Active key source: ${cfg.apiKeySource} (${cfg.apiKeyPreview})`
    : 'No API key set. Local file search works offline; add a key for AI & Voice.';
  cfgModel.value = cfg.model;
  cfgVoiceMode.value = cfg.voiceReplyMode;
  cfgTtsVoice.value = cfg.ttsVoice;
  cfgToggleShortcut.value = cfg.toggleShortcut;
  cfgVoiceShortcut.value = cfg.voiceShortcut;
  cfgShortcutActive.textContent = `Active: ${cfg.activeToggleShortcut} | Voice: ${cfg.activeVoiceShortcut}`;
  cfgInstructions.value = cfg.customInstructions;
  cfgLaunchLogin.checked = cfg.launchAtLogin;
  cfgGoogleId.value = '';
  cfgGoogleSecret.value = '';
  cfgGoogleId.placeholder = cfg.hasGoogleCredentials
    ? `Saved Client ID (${cfg.googleClientIdPreview})`
    : 'OAuth Client ID (Desktop App)';
  cfgGoogleSecret.placeholder = cfg.hasGoogleCredentials
    ? 'Saved Secret (leave blank to keep)'
    : 'Client Secret (optional)';
  cfgGoogleStatus.textContent = cfg.googleConnected
    ? `✓ Connected as ${cfg.googleEmail}`
    : 'Not connected. Import Desktop OAuth credentials.json or paste Client ID to enable Gmail & Calendar.';
  btnGoogleConnect.textContent = cfg.googleConnected ? 'Disconnect' : 'Connect Google';
  cfgGithubToken.value = '';
  cfgGithubToken.placeholder = cfg.hasGithubToken
    ? `Saved (${cfg.githubTokenSource}: ${cfg.githubTokenPreview}) — paste new token to replace`
    : 'Paste GitHub fine-grained token (github_pat_...)';
  cfgGithubStatus.textContent = cfg.hasGithubToken
    ? `Active GitHub token (${cfg.githubTokenSource}: ${cfg.githubTokenPreview})`
    : 'Not set. Optional — enables GitHub repos, issues, PRs, commits, and notifications.';
  draftRoots = [...cfg.indexedRoots];
  renderDraftRoots();
}

function renderDraftRoots(): void {
  cfgRootsList.innerHTML = '';
  for (const root of draftRoots) {
    const row = document.createElement('div');
    row.className = 'root-row';
    const span = document.createElement('span');
    span.className = 'root-path';
    span.textContent = root;
    const removeBtn = document.createElement('button');
    removeBtn.className = 'mini-btn';
    removeBtn.textContent = 'Remove';
    removeBtn.onclick = () => {
      draftRoots = draftRoots.filter((r) => r !== root);
      renderDraftRoots();
      syncWindowHeight();
    };
    row.append(span, removeBtn);
    cfgRootsList.appendChild(row);
  }
}

function renderResults(): void {
  const query = promptInput.value.trim();
  if (!query) {
    resultsList.innerHTML = '';
    askRow.classList.add('hidden');
    if (messages.length > 0) setView('chat');
    else setView('compact');
    return;
  }

  askRow.classList.remove('hidden');
  askRowQuery.textContent = query;
  askRow.classList.toggle('selected', selectedIndex === -1);

  resultsList.innerHTML = '';
  searchResults.forEach((file, idx) => {
    const item = document.createElement('div');
    item.className = 'result-item' + (selectedIndex === idx ? ' selected' : '');

    const main = document.createElement('div');
    main.className = 'result-main';

    const titleRow = document.createElement('div');
    titleRow.className = 'result-title-row';

    const ext = document.createElement('span');
    ext.className = 'ext-badge';
    ext.textContent = (file.ext || 'file').replace('.', '');

    const name = document.createElement('span');
    name.className = 'result-name';
    name.textContent = file.name;

    titleRow.append(ext, name);

    const dir = document.createElement('div');
    dir.className = 'result-dir';
    dir.textContent = `${file.dir} · ${formatBytes(file.size)}`;

    main.append(titleRow, dir);

    if (file.snippet) {
      const snip = document.createElement('div');
      snip.className = 'result-snippet';
      snip.innerHTML = formatSnippet(file.snippet);
      main.appendChild(snip);
    }

    const actions = document.createElement('div');
    actions.className = 'result-actions';

    const openBtn = document.createElement('button');
    openBtn.className = 'mini-btn';
    openBtn.textContent = 'Open';
    openBtn.onclick = (e) => {
      e.stopPropagation();
      void window.jarvis.openFile(file.path);
    };

    const revBtn = document.createElement('button');
    revBtn.className = 'mini-btn';
    revBtn.textContent = 'Folder';
    revBtn.onclick = (e) => {
      e.stopPropagation();
      void window.jarvis.revealFile(file.path);
    };

    const askFileBtn = document.createElement('button');
    askFileBtn.className = 'mini-btn accent';
    askFileBtn.textContent = 'Ask';
    askFileBtn.onclick = (e) => {
      e.stopPropagation();
      void submitAgentPrompt(`Inspect "${file.path}" and summarize what it contains.`);
    };

    actions.append(openBtn, revBtn, askFileBtn);
    item.append(main, actions);

    item.onclick = () => {
      void window.jarvis.openFile(file.path);
    };

    resultsList.appendChild(item);
  });

  setView('results');
}

function renderChat(): void {
  chatMessagesEl.innerHTML = '';
  for (const msg of messages) {
    const div = document.createElement('div');
    div.className = `msg ${msg.role}`;
    if (msg.role === 'assistant') {
      div.innerHTML = renderMarkdownWithFileLinks(msg.text);
      div.querySelectorAll<HTMLElement>('[data-file-path]').forEach((el) => {
        el.onclick = () => {
          const fp = el.dataset.filePath;
          if (fp) void window.jarvis.openFile(fp);
        };
      });
      div.querySelectorAll<HTMLElement>('[data-external-url]').forEach((el) => {
        el.onclick = () => {
          const url = el.dataset.externalUrl;
          if (url) void window.jarvis.openExternalUrl(url);
        };
      });
    } else {
      div.textContent = msg.text;
    }
    chatMessagesEl.appendChild(div);
  }
  chatMessagesEl.scrollTop = chatMessagesEl.scrollHeight;
  renderToolSteps();
  renderApprovalCard();
  syncWindowHeight();
}

function renderToolSteps(): void {
  const steps = Array.from(activeToolSteps.values());
  toolStepsBar.classList.toggle('hidden', steps.length === 0);
  toolStepsBar.innerHTML = '';
  for (const step of steps) {
    const chip = document.createElement('span');
    chip.className = `tool-chip ${step.status}`;
    const icon =
      step.status === 'running'
        ? '⟳'
        : step.status === 'awaiting_approval'
          ? '⚠'
          : step.status === 'completed'
            ? '✓'
            : '✕';
    chip.textContent = `${icon} ${step.summary}`;
    toolStepsBar.appendChild(chip);
  }
}

function renderApprovalCard(): void {
  if (!pendingApproval) {
    approvalContainer.classList.add('hidden');
    approvalContainer.innerHTML = '';
    return;
  }

  const req = pendingApproval;
  approvalContainer.classList.remove('hidden');
  approvalContainer.innerHTML = '';

  const card = document.createElement('div');
  card.className = `approval-card risk-${req.risk}`;

  const header = document.createElement('div');
  header.className = 'approval-header';

  const title = document.createElement('strong');
  title.textContent = req.title;

  const badge = document.createElement('span');
  badge.className = 'risk-badge';
  badge.textContent =
    req.risk === 'delete'
      ? 'Recycle Bin Delete'
      : req.risk === 'command'
        ? 'PowerShell Command'
        : 'File Change';

  header.append(title, badge);
  card.appendChild(header);

  const preview = document.createElement('div');
  preview.className = 'approval-preview';
  if (req.diff) {
    preview.innerHTML = formatDiffHtml(req.diff);
  } else if (req.command) {
    const cmdLine = document.createElement('div');
    cmdLine.textContent = `PS ${req.cwd ?? ''}> ${req.command}`;
    preview.appendChild(cmdLine);
  } else if (req.details) {
    preview.textContent = req.details;
  } else if (req.targetPath) {
    preview.textContent = req.targetPath;
  }
  card.appendChild(preview);

  const actions = document.createElement('div');
  actions.className = 'approval-actions';

  const noteInput = document.createElement('input');
  noteInput.className = 'approval-note';
  noteInput.type = 'text';
  noteInput.placeholder = 'Optional note if rejecting…';

  const rejectBtn = document.createElement('button');
  rejectBtn.className = 'btn-reject';
  rejectBtn.textContent = 'Reject (Ctrl+N)';
  rejectBtn.onclick = () => resolvePendingApproval(false, noteInput.value.trim() || undefined);

  const approveBtn = document.createElement('button');
  approveBtn.className = 'btn-approve';
  approveBtn.textContent = 'Approve (Ctrl+Y)';
  approveBtn.onclick = () => resolvePendingApproval(true);

  actions.append(noteInput, rejectBtn, approveBtn);
  card.appendChild(actions);
  approvalContainer.appendChild(card);
}

function resolvePendingApproval(approved: boolean, reason?: string): void {
  if (!pendingApproval) return;
  const id = pendingApproval.id;
  pendingApproval = null;
  setHudStateClass(isThinking ? 'thinking' : 'idle');
  renderApprovalCard();
  syncWindowHeight();
  void window.jarvis.sendApprovalDecision({ id, approved, reason });
}

async function submitAgentPrompt(rawPrompt: string): Promise<void> {
  const prompt = rawPrompt.trim();
  if (!prompt) return;

  const turnId = ++activeTurnId;
  stopAudioPlayback();
  promptInput.value = '';
  searchResults = [];
  selectedIndex = -1;
  activeToolSteps.clear();

  messages.push({
    id: `${Date.now()}-u`,
    role: 'user',
    text: prompt,
    timestamp: Date.now(),
  });

  isThinking = true;
  streamingMessageId = null;
  btnStop.classList.remove('hidden');
  setHudStateClass('thinking');
  setView('chat');
  renderChat();

  const res = await window.jarvis.askAgent(prompt);
  if (turnId !== activeTurnId) return;

  isThinking = false;
  const activeStreamId = streamingMessageId;
  streamingMessageId = null;
  btnStop.classList.add('hidden');
  setHudStateClass(pendingApproval ? 'approval' : 'idle');

  if (res.ok) {
    const existingStreamMsg = activeStreamId
      ? messages.find((m) => m.id === activeStreamId)
      : undefined;
    if (existingStreamMsg) {
      existingStreamMsg.text = res.text;
      existingStreamMsg.toolSteps = res.toolSteps;
    } else {
      messages.push({
        id: `${Date.now()}-a`,
        role: 'assistant',
        text: res.text,
        timestamp: Date.now(),
        toolSteps: res.toolSteps,
      });
    }
    renderChat();
    void speakReply(res.text);
  } else if (res.cancelled) {
    if (activeStreamId) {
      messages = messages.filter((m) => m.id !== activeStreamId);
    }
    messages.push({
      id: `${Date.now()}-s`,
      role: 'system',
      text: 'Stopped.',
      timestamp: Date.now(),
    });
    renderChat();
  } else {
    if (activeStreamId) {
      messages = messages.filter((m) => m.id !== activeStreamId);
    }
    messages.push({
      id: `${Date.now()}-e`,
      role: 'system',
      text: res.error || 'Request failed.',
      timestamp: Date.now(),
    });
    renderChat();
  }
}

async function speakReply(text: string): Promise<void> {
  const mode = currentConfig?.voiceReplyMode ?? 'off';
  if (mode === 'off' || !text.trim()) return;

  if (mode === 'gemini') {
    const res = await window.jarvis.synthesizeSpeech(text);
    if (res.ok && res.audioBase64) {
      stopAudioPlayback();
      currentAudioPlayer = new Audio(`data:audio/wav;base64,${res.audioBase64}`);
      void currentAudioPlayer.play().catch(() => {});
      return;
    }
    // Fall back to natural browser voice if neural TTS is temporarily unavailable
  }

  speakWithBestBrowserVoice(text);
}

function speakWithBestBrowserVoice(text: string): void {
  if (!('speechSynthesis' in window)) return;
  window.speechSynthesis.cancel();
  const cleaned = stripMarkdownSimple(text).slice(0, 420);
  if (!cleaned) return;
  const utter = new SpeechSynthesisUtterance(cleaned);
  const voice = pickBestBrowserVoice();
  if (voice) utter.voice = voice;
  utter.rate = 1.0;
  utter.pitch = 0.98;
  window.speechSynthesis.speak(utter);
}

function pickBestBrowserVoice(): SpeechSynthesisVoice | null {
  if (!('speechSynthesis' in window)) return null;
  const voices = window.speechSynthesis.getVoices();
  if (!voices.length) return null;

  const preferences = [
    (v: SpeechSynthesisVoice) => /natural/i.test(v.name) && /en-gb/i.test(v.lang),
    (v: SpeechSynthesisVoice) => /natural/i.test(v.name) && /^en/i.test(v.lang),
    (v: SpeechSynthesisVoice) => /google uk english male/i.test(v.name),
    (v: SpeechSynthesisVoice) => /google/i.test(v.name) && /^en/i.test(v.lang),
    (v: SpeechSynthesisVoice) => /george|ryan|daniel|arthur/i.test(v.name) && /^en/i.test(v.lang),
    (v: SpeechSynthesisVoice) => /^en-gb/i.test(v.lang),
    (v: SpeechSynthesisVoice) => /^en/i.test(v.lang),
  ];

  for (const pred of preferences) {
    const found = voices.find(pred);
    if (found) return found;
  }
  return null;
}

function stopAudioPlayback(): void {
  if ('speechSynthesis' in window) {
    window.speechSynthesis.cancel();
  }
  if (currentAudioPlayer) {
    currentAudioPlayer.pause();
    currentAudioPlayer = null;
  }
}

async function toggleVoiceRecording(): Promise<void> {
  if (recorder.isRecording()) {
    await finishVoiceRecording();
    return;
  }

  stopAudioPlayback();
  try {
    setHudStateClass('listening');
    btnMic.classList.add('active');
    voiceWave.classList.remove('hidden');
    promptInput.placeholder = 'Listening… speak your command (click mic or press Ctrl+M to stop)';

    await recorder.start({
      onLevel: (level) => drawWaveform(level),
      onAutoStop: () => {
        if (recorder.isRecording()) {
          void finishVoiceRecording();
        }
      },
    });
  } catch (err) {
    setHudStateClass('idle');
    btnMic.classList.remove('active');
    voiceWave.classList.add('hidden');
    promptInput.placeholder = 'Find any file or ask J.A.R.V.I.S. anything… (Enter to ask AI)';
    messages.push({
      id: `${Date.now()}-mic-err`,
      role: 'system',
      text: `Microphone unavailable: ${err instanceof Error ? err.message : String(err)}`,
      timestamp: Date.now(),
    });
    setView('chat');
    renderChat();
  }
}

async function finishVoiceRecording(): Promise<void> {
  const turnId = ++activeTurnId;
  btnMic.classList.remove('active');
  voiceWave.classList.add('hidden');
  promptInput.placeholder = 'Transcribing voice…';
  isThinking = true;
  btnStop.classList.remove('hidden');
  setHudStateClass('thinking');

  const wavBase64 = await recorder.stop();
  if (turnId !== activeTurnId) return;
  if (!wavBase64) {
    isThinking = false;
    btnStop.classList.add('hidden');
    setHudStateClass('idle');
    promptInput.placeholder = 'Find any file or ask J.A.R.V.I.S. anything… (Enter to ask AI)';
    return;
  }

  const res = await window.jarvis.transcribeAudio(wavBase64);
  if (turnId !== activeTurnId) return;
  promptInput.placeholder = 'Find any file or ask J.A.R.V.I.S. anything… (Enter to ask AI)';

  if (res.ok && res.text) {
    await submitAgentPrompt(res.text);
  } else {
    isThinking = false;
    btnStop.classList.add('hidden');
    setHudStateClass('idle');
    messages.push({
      id: `${Date.now()}-stt-err`,
      role: 'system',
      text: res.error || 'Could not transcribe audio.',
      timestamp: Date.now(),
    });
    setView('chat');
    renderChat();
  }
}

function drawWaveform(level: number): void {
  waveBars.shift();
  waveBars.push(Math.max(0.08, level));
  const ctx = voiceWave.getContext('2d');
  if (!ctx) return;
  const w = voiceWave.width;
  const h = voiceWave.height;
  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = '#2dd4bf';
  const barWidth = 3;
  const gap = 3;
  for (let i = 0; i < waveBars.length; i++) {
    const bh = Math.max(3, waveBars[i] * (h - 6));
    const x = 4 + i * (barWidth + gap);
    const y = (h - bh) / 2;
    ctx.fillRect(x, y, barWidth, bh);
  }
}

async function loadAuditPanel(): Promise<void> {
  const entries = await window.jarvis.listAuditLog(80);
  auditList.innerHTML = '';

  if (entries.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'help-text';
    empty.textContent = 'No file changes or commands logged yet.';
    auditList.appendChild(empty);
  } else {
    for (const entry of entries) {
      auditList.appendChild(renderAuditRow(entry));
    }
  }
  setView('audit');
}

function renderAuditRow(entry: AuditEntry): HTMLDivElement {
  const row = document.createElement('div');
  row.className = 'audit-row';

  const left = document.createElement('div');
  left.style.minWidth = '0';
  left.style.flex = '1';

  const title = document.createElement('div');
  title.style.fontWeight = '600';
  title.textContent = `[${entry.status.toUpperCase()}] ${entry.summary}`;

  const meta = document.createElement('div');
  meta.className = 'help-text';
  meta.textContent = `${new Date(entry.timestamp).toLocaleString()} · ${entry.toolName}`;

  left.append(title, meta);
  row.appendChild(left);

  if (entry.backupPath && entry.targetPath) {
    const restoreBtn = document.createElement('button');
    restoreBtn.className = 'mini-btn accent';
    restoreBtn.textContent = 'Restore Backup';
    restoreBtn.onclick = async () => {
      const res = await window.jarvis.restoreBackup(entry.backupPath!, entry.targetPath!);
      restoreBtn.textContent = res.ok ? 'Restored ✓' : 'Failed';
      restoreBtn.disabled = true;
    };
    row.appendChild(restoreBtn);
  }
  return row;
}

// Input & Keyboard Events
promptInput.addEventListener('input', () => {
  if (activeView === 'settings' || activeView === 'audit') return;
  const q = promptInput.value.trim();
  if (!q) {
    searchResults = [];
    selectedIndex = -1;
    renderResults();
    return;
  }

  if (searchDebounce !== null) window.clearTimeout(searchDebounce);
  searchDebounce = window.setTimeout(async () => {
    searchResults = await window.jarvis.searchFiles(q, 14);
    selectedIndex = -1;
    renderResults();
  }, 30);
});

promptInput.addEventListener('keydown', (e) => {
  if (activeView === 'results') {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (searchResults.length > 0) {
        selectedIndex = Math.min(searchResults.length - 1, selectedIndex + 1);
        renderResults();
      }
      return;
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      selectedIndex = Math.max(-1, selectedIndex - 1);
      renderResults();
      return;
    }
    if (e.key === 'Enter') {
      e.preventDefault();
      if (selectedIndex >= 0 && searchResults[selectedIndex]) {
        const file = searchResults[selectedIndex];
        if (e.shiftKey) void window.jarvis.revealFile(file.path);
        else void window.jarvis.openFile(file.path);
      } else {
        void submitAgentPrompt(promptInput.value);
      }
      return;
    }
  } else if (e.key === 'Enter' && !e.shiftKey) {
    e.preventDefault();
    void submitAgentPrompt(promptInput.value);
  }
});

window.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    if (pendingApproval) return;
    if (activeView === 'settings' || activeView === 'audit') {
      setView(messages.length > 0 ? 'chat' : 'compact');
      promptInput.focus();
      return;
    }
    void window.jarvis.hideWindow();
    return;
  }

  if (e.ctrlKey && e.key.toLowerCase() === 'm') {
    e.preventDefault();
    void toggleVoiceRecording();
    return;
  }

  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 's') {
    e.preventDefault();
    btnScreen.click();
    return;
  }

  if (e.ctrlKey && e.key.toLowerCase() === 'l') {
    e.preventDefault();
    btnNewChat.click();
    return;
  }

  if (pendingApproval && e.ctrlKey && e.key.toLowerCase() === 'y') {
    e.preventDefault();
    resolvePendingApproval(true);
    return;
  }

  if (pendingApproval && e.ctrlKey && e.key.toLowerCase() === 'n') {
    e.preventDefault();
    resolvePendingApproval(false, 'Rejected via shortcut');
  }
});

// Toolbar Buttons
btnScreen.onclick = () => {
  const typed = promptInput.value.trim();
  const prompt = typed
    ? `Use inspect_screen to look at my screen right now and answer: ${typed}`
    : 'Use inspect_screen to look at my screen right now and tell me what is visible or help with anything on it.';
  void submitAgentPrompt(prompt);
};

btnMic.onclick = () => void toggleVoiceRecording();

btnTts.onclick = async () => {
  if (!currentConfig) return;
  const order: VoiceReplyMode[] = ['browser', 'gemini', 'off'];
  const next = order[(order.indexOf(currentConfig.voiceReplyMode) + 1) % order.length];
  const updated = await window.jarvis.saveConfig({ voiceReplyMode: next });
  updateConfigBadges(updated);
};

btnNewChat.onclick = async () => {
  stopAudioPlayback();
  await window.jarvis.resetConversation();
  messages = [];
  activeToolSteps.clear();
  pendingApproval = null;
  promptInput.value = '';
  searchResults = [];
  setHudStateClass('idle');
  setView('compact');
  promptInput.focus();
};

async function handleStopAction(notifyMain: boolean): Promise<void> {
  const wasActive = isThinking || recorder.isRecording();
  activeTurnId++;
  isThinking = false;
  pendingApproval = null;
  stopAudioPlayback();
  if (recorder.isRecording()) {
    btnMic.classList.remove('active');
    voiceWave.classList.add('hidden');
    void recorder.stop();
  }
  btnStop.classList.add('hidden');
  promptInput.placeholder = 'Find any file or ask J.A.R.V.I.S. anything… (Enter to ask AI)';
  setHudStateClass('idle');
  renderApprovalCard();
  if (wasActive) {
    messages.push({
      id: `${Date.now()}-stop`,
      role: 'system',
      text: 'Stopped.',
      timestamp: Date.now(),
    });
    setView('chat');
    renderChat();
  }
  if (notifyMain) {
    await window.jarvis.cancelAgent();
  }
}

btnStop.onclick = () => {
  void handleStopAction(true);
};

btnSettings.onclick = async () => {
  if (activeView === 'settings') {
    setView(messages.length > 0 ? 'chat' : 'compact');
    return;
  }
  const cfg = await window.jarvis.getConfig();
  updateConfigBadges(cfg);
  populateSettingsForm(cfg);
  setView('settings');
};

btnKeyHint.onclick = () => btnSettings.click();

btnSettingsBack.onclick = () => {
  setView(messages.length > 0 ? 'chat' : 'compact');
  promptInput.focus();
};

btnAudit.onclick = () => {
  if (activeView === 'audit') {
    setView(messages.length > 0 ? 'chat' : 'compact');
    return;
  }
  void loadAuditPanel();
};

btnAuditBack.onclick = () => {
  setView(messages.length > 0 ? 'chat' : 'compact');
  promptInput.focus();
};

btnTestKey.onclick = async () => {
  cfgKeyStatus.textContent = 'Testing connection to Gemini API…';
  const typedKey = cfgApiKey.value.trim();
  const res = await window.jarvis.testApiKey(typedKey || undefined);
  cfgKeyStatus.textContent = res.ok
    ? typedKey
      ? '✓ Connection verified! Click Save Settings to save this key.'
      : '✓ Connection verified! Gemini API key is working.'
    : `✕ Test failed: ${res.error || 'Unknown error'}`;
};

btnGetKey.onclick = () => {
  void window.jarvis.openExternalUrl('https://aistudio.google.com/apikey');
};

btnTestVoice.onclick = async () => {
  const voice = cfgTtsVoice.value;
  btnTestVoice.disabled = true;
  btnTestVoice.textContent = '…';
  try {
    stopAudioPlayback();
    const sample =
      'At your service, sir. All systems nominal, and the orbital laser remains safely in customs.';
    const res = await window.jarvis.synthesizeSpeech(sample, voice);
    if (res.ok && res.audioBase64) {
      currentAudioPlayer = new Audio(`data:audio/wav;base64,${res.audioBase64}`);
      void currentAudioPlayer.play().catch(() => {});
    } else {
      speakWithBestBrowserVoice(sample);
    }
  } finally {
    btnTestVoice.disabled = false;
    btnTestVoice.textContent = 'Test';
  }
};

btnAddFolder.onclick = async () => {
  const picked = await window.jarvis.pickFolder();
  if (picked && !draftRoots.includes(picked)) {
    draftRoots.push(picked);
    renderDraftRoots();
    syncWindowHeight();
  }
};

btnReindexNow.onclick = async () => {
  await window.jarvis.reindex();
};

btnGoogleConsole.onclick = () => {
  void window.jarvis.openExternalUrl('https://console.cloud.google.com/apis/credentials');
};

btnGoogleImport.onclick = async () => {
  const res = await window.jarvis.importGoogleCredentials();
  if (res.ok) {
    const cfg = await window.jarvis.getConfig();
    updateConfigBadges(cfg);
    populateSettingsForm(cfg);
    cfgGoogleStatus.textContent = `Imported Client ID (${res.clientIdPreview}). Click Connect Google to sign in.`;
  } else if (res.error && !res.error.includes('cancelled')) {
    cfgGoogleStatus.textContent = `✕ ${res.error}`;
  }
};

btnGoogleConnect.onclick = async () => {
  if (currentConfig?.googleConnected) {
    await window.jarvis.disconnectGoogle();
    const cfg = await window.jarvis.getConfig();
    updateConfigBadges(cfg);
    populateSettingsForm(cfg);
    return;
  }

  cfgGoogleStatus.textContent = 'Opening Google sign-in in your browser…';
  btnGoogleConnect.disabled = true;
  try {
    const res = await window.jarvis.connectGoogle(
      cfgGoogleId.value.trim() || undefined,
      cfgGoogleSecret.value.trim() || undefined,
    );
    const cfg = await window.jarvis.getConfig();
    updateConfigBadges(cfg);
    populateSettingsForm(cfg);
    if (res.ok) {
      cfgGoogleStatus.textContent = `✓ Connected as ${res.email}`;
    } else {
      cfgGoogleStatus.textContent = `✕ ${res.error || 'Connection failed.'}`;
    }
  } finally {
    btnGoogleConnect.disabled = false;
  }
};

btnGetGithub.onclick = () => {
  void window.jarvis.openExternalUrl('https://github.com/settings/tokens?type=beta');
};

btnTestGithub.onclick = async () => {
  cfgGithubStatus.textContent = 'Testing GitHub token…';
  const typed = cfgGithubToken.value.trim();
  const res = await window.jarvis.testGithubToken(typed || undefined);
  cfgGithubStatus.textContent = res.ok
    ? typed
      ? `✓ Connected as @${res.username}! Click Save Settings to save.`
      : `✓ Connected as @${res.username}!`
    : `✕ ${res.error || 'Token check failed.'}`;
};

btnSaveSettings.onclick = async () => {
  const patch: Record<string, unknown> = {
    model: cfgModel.value,
    voiceReplyMode: cfgVoiceMode.value,
    ttsVoice: cfgTtsVoice.value,
    toggleShortcut: cfgToggleShortcut.value.trim() || 'Alt+Space',
    voiceShortcut: cfgVoiceShortcut.value.trim() || 'Control+Shift+Space',
    indexedRoots: draftRoots,
    customInstructions: cfgInstructions.value,
    launchAtLogin: cfgLaunchLogin.checked,
  };
  if (cfgApiKey.value.trim()) {
    patch.apiKey = cfgApiKey.value.trim();
  }
  if (cfgGoogleId.value.trim()) {
    patch.googleClientId = cfgGoogleId.value.trim();
  }
  if (cfgGoogleSecret.value.trim()) {
    patch.googleClientSecret = cfgGoogleSecret.value.trim();
  }
  if (cfgGithubToken.value.trim()) {
    patch.githubToken = cfgGithubToken.value.trim();
  }
  const saved = await window.jarvis.saveConfig(patch);
  updateConfigBadges(saved);
  populateSettingsForm(saved);
  cfgSaveToast.textContent = 'Settings saved ✓';
  cfgSaveToast.classList.remove('hidden');
  window.setTimeout(() => cfgSaveToast.classList.add('hidden'), 2500);
};

// Main-to-Renderer Events
window.jarvis.onIndexStatus((status) => renderStatus(status));

window.jarvis.onToolStep((step) => {
  activeToolSteps.set(step.id, step);
  renderToolSteps();
  syncWindowHeight();
});

window.jarvis.onTextDelta((delta) => {
  if (!isThinking || !delta) return;
  let streamMsg = streamingMessageId ? messages.find((m) => m.id === streamingMessageId) : undefined;
  if (!streamMsg) {
    streamingMessageId = `${Date.now()}-stream`;
    streamMsg = {
      id: streamingMessageId,
      role: 'assistant',
      text: delta,
      timestamp: Date.now(),
    };
    messages.push(streamMsg);
  } else {
    streamMsg.text += delta;
  }

  if (!streamRenderPending) {
    streamRenderPending = true;
    requestAnimationFrame(() => {
      streamRenderPending = false;
      renderChat();
    });
  }
});

window.jarvis.onApprovalRequest((req) => {
  pendingApproval = req;
  setHudStateClass('approval');
  setView('chat');
  renderApprovalCard();
  syncWindowHeight();
});

window.jarvis.onHudShown(({ startVoice }) => {
  if (startVoice && (activeView === 'settings' || activeView === 'audit')) {
    setView(messages.length > 0 ? 'chat' : 'compact');
  }
  promptInput.focus();
  promptInput.select();
  if (startVoice && !recorder.isRecording()) {
    void toggleVoiceRecording();
  }
});

window.jarvis.onHudCommand((cmd) => {
  if (cmd.type === 'stop') {
    void handleStopAction(false);
    return;
  }
  if (cmd.type === 'screen') {
    if (cmd.prompt?.trim()) {
      void submitAgentPrompt(
        `Use inspect_screen to look at my screen right now and answer: ${cmd.prompt.trim()}`,
      );
    } else {
      btnScreen.click();
    }
    return;
  }
  if (cmd.type === 'prompt' && cmd.prompt?.trim()) {
    void submitAgentPrompt(cmd.prompt.trim());
  }
});

window.jarvis.onTimerFired((event) => {
  const text = `⏰ Reminder: ${event.label}`;
  messages.push({
    id: `${Date.now()}-timer`,
    role: 'assistant',
    text,
    timestamp: event.firedAt,
  });
  setView('chat');
  renderChat();
  void speakReply(`Reminder, sir: ${event.label}`);
});

// Bootstrap
async function init(): Promise<void> {
  const [cfg, status] = await Promise.all([
    window.jarvis.getConfig(),
    window.jarvis.getIndexStatus(),
  ]);
  updateConfigBadges(cfg);
  renderStatus(status);
  setView('compact');
  promptInput.focus();
}

void init();

// Utilities
function escapeHtml(str: string): string {
  return str
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function formatSnippet(raw: string): string {
  const escaped = escapeHtml(raw);
  return escaped.replace(/«([^»]+)»/g, '<mark>$1</mark>');
}

function formatDiffHtml(diff: string): string {
  return diff
    .split('\n')
    .map((line) => {
      const esc = escapeHtml(line);
      if (line.startsWith('+') && !line.startsWith('+++')) {
        return `<span class="diff-add">${esc}</span>`;
      }
      if (line.startsWith('-') && !line.startsWith('---')) {
        return `<span class="diff-del">${esc}</span>`;
      }
      return `<span class="diff-ctx">${esc}</span>`;
    })
    .join('');
}

function renderMarkdownWithFileLinks(md: string): string {
  const codeBlocks: string[] = [];
  let text = md.replace(/```(\w*)\n([\s\S]*?)```/g, (_m, _lang, code) => {
    const idx = codeBlocks.length;
    codeBlocks.push(`<pre><code>${escapeHtml(code.trimEnd())}</code></pre>`);
    return `@@CODEBLOCK_${idx}@@`;
  });

  text = escapeHtml(text);

  text = text.replace(/`([^`]+)`/g, '<code>$1</code>');
  text = text.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');

  // Make Windows absolute file paths clickable
  text = text.replace(
    /([A-Za-z]:\\(?:[^\s<>"'`|*?:\\]+\\)*[^\s<>"'`|*?:\\]+)/g,
    (match) => `<span class="file-link" data-file-path="${match}" title="Click to open">${match}</span>`,
  );

  // Make http/https URLs clickable
  text = text.replace(
    /(https?:\/\/[^\s<>"')]+)/g,
    (match) => `<span class="file-link" data-external-url="${match}" title="Open in browser">${match}</span>`,
  );

  // Simple bullet lines
  const lines = text.split('\n');
  const out: string[] = [];
  let inList = false;
  for (const line of lines) {
    const bullet = line.match(/^\s*[-*]\s+(.*)$/);
    if (bullet) {
      if (!inList) {
        out.push('<ul>');
        inList = true;
      }
      out.push(`<li>${bullet[1]}</li>`);
    } else {
      if (inList) {
        out.push('</ul>');
        inList = false;
      }
      out.push(line ? `<p>${line}</p>` : '');
    }
  }
  if (inList) out.push('</ul>');

  let html = out.join('');
  html = html.replace(/@@CODEBLOCK_(\d+)@@/g, (_m, idx) => codeBlocks[Number(idx)] ?? '');
  return html;
}

function stripMarkdownSimple(md: string): string {
  return md
    .replace(/```[\s\S]*?```/g, ' ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/[*_#>]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
