import { GoogleGenAI } from '@google/genai';
import {
  app,
  BrowserWindow,
  clipboard,
  desktopCapturer,
  dialog,
  globalShortcut,
  ipcMain,
  Menu,
  nativeImage,
  Notification,
  safeStorage,
  screen,
  session,
  shell,
  Tray,
} from 'electron';
import * as fs from 'node:fs';
import * as path from 'node:path';
import type { AppConfig, ApprovalDecision, IndexStatus, TimerFiredEvent } from '../shared/types';
import { formatApiError, isValidInteractionTestResponse, JarvisAgent } from './ai/gemini-agent';
import { synthesizeSpeech, transcribeAudio } from './ai/voice';
import { IndexManager } from './indexer/manager';
import { CalendarService } from './integrations/calendar';
import { WindowsDesktopAdapter } from './integrations/desktop';
import { GitHubService } from './integrations/github';
import { GmailService } from './integrations/gmail';
import { GoogleOAuthManager, parseGoogleCredentialsJson } from './integrations/google-oauth';
import { LocalControlBridge } from './integrations/local-bridge';
import { AppleMusicService } from './integrations/music';
import { analyzeScreenImage } from './integrations/screen';
import { TimerManager } from './integrations/timers';
import { readAuditLog, restoreBackup } from './storage/backups';
import { ConfigManager } from './storage/config';
import { PermissionGate } from './tools/gate';
import { ToolRegistry } from './tools/registry';
import { createArcReactorPngBuffer } from './tray-icon';

const HUD_WIDTH = 780;
const MIN_HUD_HEIGHT = 96;
const MAX_HUD_HEIGHT = 680;
const isSmokeTest = process.env.JARVIS_SMOKE_TEST === '1';

let mainWindow: BrowserWindow | null = null;
let tray: Tray | null = null;
let isQuitting = false;
let isModalDialogOpen = false;
let currentHudHeight = 104;

let configManager: ConfigManager;
let indexManager: IndexManager;
let googleAuth: GoogleOAuthManager;
let gmailService: GmailService;
let calendarService: CalendarService;
let githubService: GitHubService;
let appleMusicService: AppleMusicService;
let timerManager: TimerManager;
let gate: PermissionGate;
let toolRegistry: ToolRegistry;
let agent: JarvisAgent;

let activeToggleShortcut = '';
let activeVoiceShortcut = '';
let activeTranscribeAbort: AbortController | null = null;
let localBridge: LocalControlBridge | null = null;

function getDataDir(): string {
  if (isSmokeTest) {
    const smokeDir = path.join(app.getPath('temp'), `jarvis-smoke-${process.pid}`);
    fs.mkdirSync(smokeDir, { recursive: true });
    return smokeDir;
  }
  return app.getPath('userData');
}

function logProcessError(kind: string, err: unknown): void {
  try {
    const msg = err instanceof Error ? err.stack || err.message : String(err);
    const line = `[${new Date().toISOString()}] ${kind}: ${msg}\n`;
    fs.appendFileSync(path.join(getDataDir(), 'error.log'), line, 'utf8');
  } catch {
    // Never throw inside error logger
  }
}

process.on('uncaughtException', (err) => logProcessError('uncaughtException', err));
process.on('unhandledRejection', (reason) => logProcessError('unhandledRejection', reason));

async function captureActiveScreenJpeg(): Promise<string | null> {
  const wasVisible = Boolean(mainWindow && !mainWindow.isDestroyed() && mainWindow.isVisible());
  if (wasVisible) {
    mainWindow?.hide();
    await new Promise((r) => setTimeout(r, 140));
  }
  try {
    const cursor = screen.getCursorScreenPoint();
    const activeDisplay = screen.getDisplayNearestPoint(cursor);
    const sources = await desktopCapturer.getSources({
      types: ['screen'],
      thumbnailSize: { width: 1600, height: 900 },
    });
    if (sources.length === 0) return null;
    const match =
      sources.find((s) => s.display_id === String(activeDisplay.id)) ?? sources[0];
    const jpeg = match.thumbnail.toJPEG(80);
    return jpeg.length > 0 ? jpeg.toString('base64') : null;
  } finally {
    if (wasVisible && mainWindow && !mainWindow.isDestroyed()) {
      mainWindow.show();
      mainWindow.focus();
    }
  }
}

function initServices(): void {
  const dataDir = getDataDir();
  const backupsDir = path.join(dataDir, 'backups');
  const auditFile = path.join(dataDir, 'audit.jsonl');
  const workerScriptPath = path.join(__dirname, 'indexer-worker.js');

  const secretCipher = {
    isAvailable: () => safeStorage.isEncryptionAvailable(),
    encrypt: (plain: string) => safeStorage.encryptString(plain).toString('base64'),
    decrypt: (encoded: string) => safeStorage.decryptString(Buffer.from(encoded, 'base64')),
  };

  configManager = new ConfigManager(dataDir, secretCipher);
  googleAuth = new GoogleOAuthManager(dataDir, secretCipher);

  const getGoogleAccessToken = () => {
    const creds = configManager.getGoogleCredentials();
    return googleAuth.getValidAccessToken(creds.clientId, creds.clientSecret);
  };
  gmailService = new GmailService(getGoogleAccessToken);
  calendarService = new CalendarService(getGoogleAccessToken);
  githubService = new GitHubService(() => configManager.resolveEffectiveGithubToken().token);
  appleMusicService = new AppleMusicService();

  timerManager = new TimerManager(dataDir, (event: TimerFiredEvent) => {
    try {
      if (Notification.isSupported()) {
        new Notification({ title: 'J.A.R.V.I.S. Reminder', body: event.label }).show();
      }
    } catch {
      // Ignore notification failure
    }
    mainWindow?.webContents.send('timer:fired', event);
  });

  const cfg = configManager.load();

  indexManager = new IndexManager(dataDir, workerScriptPath);
  indexManager.on('status', (status: IndexStatus) => {
    mainWindow?.webContents.send('index:status', status);
  });

  gate = new PermissionGate((req) => {
    showHud(false);
    mainWindow?.webContents.send('agent:approval-request', req);
  });

  toolRegistry = new ToolRegistry({
    indexer: indexManager,
    shell: {
      openPath: (targetPath) => shell.openPath(targetPath),
      showItemInFolder: (targetPath) => shell.showItemInFolder(targetPath),
      trashItem: (targetPath) => shell.trashItem(targetPath),
      readClipboard: () => clipboard.readText(),
      writeClipboard: (text) => clipboard.writeText(text),
      openExternal: (url) => shell.openExternal(url),
    },
    gate,
    backupsDir,
    auditFile,
    getApiKey: () => configManager.resolveEffectiveApiKey().key,
    gmail: gmailService,
    calendar: calendarService,
    timers: timerManager,
    desktop: new WindowsDesktopAdapter(),
    github: githubService,
    appleMusic: appleMusicService,
    screen: {
      captureAndAnalyze: async (question: string) => {
        const apiKey = configManager.resolveEffectiveApiKey().key;
        if (!apiKey) {
          return { ok: false, error: 'Gemini API key is required for Screen Vision.' };
        }
        const jpegBase64 = await captureActiveScreenJpeg();
        if (!jpegBase64) {
          return { ok: false, error: 'Could not capture screen.' };
        }
        return analyzeScreenImage(apiKey, configManager.load().model, jpegBase64, question);
      },
    },
  });

  agent = new JarvisAgent({
    tools: toolRegistry,
    config: {
      getApiKey: () => configManager.resolveEffectiveApiKey().key,
      getModel: () => configManager.load().model,
      getIndexedRoots: () => configManager.load().indexedRoots,
      getCustomInstructions: () => configManager.load().customInstructions,
    },
    onToolStep: (step) => {
      mainWindow?.webContents.send('agent:tool-step', step);
    },
    onTextDelta: (delta) => {
      mainWindow?.webContents.send('agent:text-delta', delta);
    },
  });

  if (!isSmokeTest) {
    indexManager.start(cfg.indexedRoots);
  } else {
    indexManager.start([]);
  }
}

function createWindow(): void {
  mainWindow = new BrowserWindow({
    width: HUD_WIDTH,
    height: currentHudHeight,
    frame: false,
    transparent: true,
    hasShadow: false,
    resizable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    show: false,
    webPreferences: {
      preload: path.join(__dirname, '../preload/index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });

  mainWindow.loadFile(path.join(__dirname, '../renderer/index.html'));

  mainWindow.on('close', (event) => {
    if (!isQuitting && !isSmokeTest) {
      event.preventDefault();
      hideHud();
    }
  });
}

function positionHudOnActiveDisplay(height = currentHudHeight): void {
  if (!mainWindow || mainWindow.isDestroyed()) return;
  const cursor = screen.getCursorScreenPoint();
  const display = screen.getDisplayNearestPoint(cursor);
  const area = display.workArea;
  const clampedHeight = Math.min(Math.max(Math.round(height), MIN_HUD_HEIGHT), MAX_HUD_HEIGHT);
  const x = Math.round(area.x + (area.width - HUD_WIDTH) / 2);
  const y = Math.round(area.y + Math.max(24, area.height * 0.11));
  mainWindow.setBounds({ x, y, width: HUD_WIDTH, height: clampedHeight });
}

function showHud(startVoice = false): void {
  if (!mainWindow || mainWindow.isDestroyed()) return;
  positionHudOnActiveDisplay(currentHudHeight);
  if (!mainWindow.isVisible()) {
    mainWindow.show();
  }
  mainWindow.moveTop();
  mainWindow.focus();
  mainWindow.webContents.send('hud:shown', { startVoice });
}

function cancelActiveWork(reason = 'Cancelled by user'): void {
  activeTranscribeAbort?.abort();
  activeTranscribeAbort = null;
  gate.cancelAll(reason);
  agent.cancel();
}

function hideHud(): void {
  if (!mainWindow || mainWindow.isDestroyed()) return;
  if (mainWindow.isVisible()) {
    mainWindow.blur();
    mainWindow.hide();
  }
}

function toggleHud(): void {
  if (!mainWindow || mainWindow.isDestroyed()) return;
  if (mainWindow.isVisible()) {
    hideHud();
  } else {
    showHud(false);
  }
}

function registerShortcuts(): void {
  globalShortcut.unregisterAll();
  const cfg = configManager.load();

  activeToggleShortcut = '';
  const toggleCandidates = Array.from(
    new Set([cfg.toggleShortcut, 'Alt+Space', 'Control+Space', 'Alt+Shift+Space', 'Control+Alt+Space']),
  );
  for (const acc of toggleCandidates) {
    if (!acc) continue;
    try {
      if (globalShortcut.register(acc, () => toggleHud())) {
        activeToggleShortcut = acc;
        break;
      }
    } catch {
      // Try next fallback
    }
  }

  activeVoiceShortcut = '';
  const voiceCandidates = Array.from(
    new Set([cfg.voiceShortcut, 'Control+Shift+Space', 'Alt+Shift+V', 'Control+Alt+V']),
  );
  for (const acc of voiceCandidates) {
    if (!acc || acc === activeToggleShortcut) continue;
    try {
      if (globalShortcut.register(acc, () => showHud(true))) {
        activeVoiceShortcut = acc;
        break;
      }
    } catch {
      // Try next fallback
    }
  }

  rebuildTrayMenu();
}

function createTray(): void {
  const pngBuffer = createArcReactorPngBuffer(32);
  const icon = nativeImage.createFromBuffer(pngBuffer);
  tray = new Tray(icon);
  tray.setToolTip('J.A.R.V.I.S. Desktop Assistant');
  tray.on('click', () => toggleHud());
  rebuildTrayMenu();
}

function rebuildTrayMenu(): void {
  if (!tray) return;
  const toggleLabel = activeToggleShortcut ? `Open J.A.R.V.I.S. (${activeToggleShortcut})` : 'Open J.A.R.V.I.S.';
  const voiceLabel = activeVoiceShortcut ? `Voice Command (${activeVoiceShortcut})` : 'Voice Command';
  const menu = Menu.buildFromTemplate([
    { label: toggleLabel, click: () => showHud(false) },
    { label: voiceLabel, click: () => showHud(true) },
    { type: 'separator' },
    { label: 'Re-index Local Files', click: () => indexManager.reindex(configManager.load().indexedRoots) },
    {
      label: 'Restart J.A.R.V.I.S.',
      click: () => {
        isQuitting = true;
        app.relaunch();
        app.exit(0);
      },
    },
    { type: 'separator' },
    {
      label: 'Quit J.A.R.V.I.S.',
      click: () => {
        isQuitting = true;
        app.quit();
      },
    },
  ]);
  tray.setContextMenu(menu);
}

function registerIpcHandlers(): void {
  const dataDir = getDataDir();
  const auditFile = path.join(dataDir, 'audit.jsonl');

  ipcMain.handle('files:search', (_e, query: string, limit?: number) => {
    return indexManager.search(query, { limit: limit ?? 14 });
  });

  ipcMain.handle('files:open', async (_e, filePath: string) => {
    try {
      const resolved = path.resolve(filePath);
      if (!fs.existsSync(resolved)) return { ok: false, error: 'File not found.' };
      const err = await shell.openPath(resolved);
      return err ? { ok: false, error: err } : { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  });

  ipcMain.handle('files:reveal', (_e, filePath: string) => {
    try {
      const resolved = path.resolve(filePath);
      if (!fs.existsSync(resolved)) return { ok: false, error: 'File not found.' };
      shell.showItemInFolder(resolved);
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  });

  ipcMain.handle('files:reindex', () => {
    indexManager.reindex(configManager.load().indexedRoots);
  });

  ipcMain.handle('index:status', () => indexManager.getStatus());

  ipcMain.handle('agent:ask', async (_e, prompt: string) => {
    return agent.ask(prompt);
  });

  ipcMain.handle('agent:cancel', () => {
    cancelActiveWork('Cancelled by user');
  });

  ipcMain.handle('agent:reset', () => {
    activeTranscribeAbort?.abort();
    activeTranscribeAbort = null;
    gate.cancelAll('Conversation reset');
    agent.resetConversation();
  });

  ipcMain.handle('agent:approve', (_e, decision: ApprovalDecision) => {
    gate.resolveApproval(decision);
  });

  ipcMain.handle('voice:transcribe', async (_e, wavBase64: string) => {
    const apiKey = configManager.resolveEffectiveApiKey().key;
    if (!apiKey) {
      return { ok: false, error: 'Add a Gemini API key in Settings to use voice transcription.' };
    }
    activeTranscribeAbort?.abort();
    const controller = new AbortController();
    activeTranscribeAbort = controller;
    try {
      const text = await transcribeAudio(apiKey, wavBase64, undefined, controller.signal);
      return { ok: true, text };
    } catch (err) {
      if (controller.signal.aborted) {
        return { ok: false, error: 'Cancelled.' };
      }
      return { ok: false, error: formatApiError(err) };
    } finally {
      if (activeTranscribeAbort === controller) {
        activeTranscribeAbort = null;
      }
    }
  });

  ipcMain.handle('voice:tts', async (_e, text: string, voiceOverride?: string) => {
    const cfg = configManager.load();
    const apiKey = configManager.resolveEffectiveApiKey().key;
    if (!apiKey) {
      return { ok: false, error: 'No Gemini API key configured.' };
    }
    try {
      const voice = voiceOverride?.trim() || cfg.ttsVoice;
      const audioBase64 = await synthesizeSpeech(apiKey, text, voice);
      if (!audioBase64) return { ok: false, error: 'TTS returned no audio.' };
      return { ok: true, audioBase64 };
    } catch (err) {
      return { ok: false, error: formatApiError(err) };
    }
  });

  ipcMain.handle('config:get', () => {
    return configManager.toPublic(
      {
        toggle: activeToggleShortcut || 'Not bound',
        voice: activeVoiceShortcut || 'Not bound',
      },
      googleAuth.getStatus(),
    );
  });

  ipcMain.handle('config:save', (_e, patch: Partial<AppConfig>) => {
    const prev = configManager.load();
    const next = configManager.save(patch);

    if (
      patch.toggleShortcut !== undefined && patch.toggleShortcut !== prev.toggleShortcut ||
      patch.voiceShortcut !== undefined && patch.voiceShortcut !== prev.voiceShortcut
    ) {
      registerShortcuts();
    }

    if (patch.launchAtLogin !== undefined && app.isPackaged) {
      app.setLoginItemSettings({ openAtLogin: next.launchAtLogin });
    }

    if (
      patch.indexedRoots !== undefined &&
      JSON.stringify(prev.indexedRoots) !== JSON.stringify(next.indexedRoots)
    ) {
      indexManager.reindex(next.indexedRoots);
    }

    return configManager.toPublic(
      {
        toggle: activeToggleShortcut || 'Not bound',
        voice: activeVoiceShortcut || 'Not bound',
      },
      googleAuth.getStatus(),
    );
  });

  ipcMain.handle('google:import-credentials', async () => {
    if (!mainWindow) return { ok: false, error: 'Window unavailable.' };
    isModalDialogOpen = true;
    try {
      const result = await dialog.showOpenDialog(mainWindow, {
        properties: ['openFile'],
        filters: [{ name: 'Google OAuth JSON', extensions: ['json'] }],
        title: 'Select Google OAuth credentials.json',
      });
      if (result.canceled || result.filePaths.length === 0) {
        return { ok: false, error: 'Selection cancelled.' };
      }
      const raw = fs.readFileSync(result.filePaths[0], 'utf8');
      const parsed = parseGoogleCredentialsJson(raw);
      configManager.save({
        googleClientId: parsed.clientId,
        ...(parsed.clientSecret ? { googleClientSecret: parsed.clientSecret } : {}),
      });
      return { ok: true, clientIdPreview: `${parsed.clientId.slice(0, 12)}...` };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    } finally {
      isModalDialogOpen = false;
      mainWindow?.focus();
    }
  });

  ipcMain.handle('google:connect', async (_e, clientId?: string, clientSecret?: string) => {
    const saved = configManager.getGoogleCredentials();
    const effectiveId = clientId?.trim() || saved.clientId;
    const effectiveSecret = clientSecret?.trim() || saved.clientSecret;
    if (!effectiveId) {
      return {
        ok: false,
        error: 'Enter your Google OAuth Client ID (or import credentials.json) first.',
      };
    }
    configManager.save({
      googleClientId: effectiveId,
      ...(effectiveSecret ? { googleClientSecret: effectiveSecret } : {}),
    });
    return googleAuth.connect(effectiveId, effectiveSecret, (url) => shell.openExternal(url));
  });

  ipcMain.handle('google:disconnect', () => {
    googleAuth.disconnect();
  });

  ipcMain.handle('config:test-github-token', async (_e, candidateToken?: string) => {
    return githubService.verifyToken(candidateToken);
  });

  ipcMain.handle('config:pick-folder', async () => {
    if (!mainWindow) return null;
    isModalDialogOpen = true;
    try {
      const result = await dialog.showOpenDialog(mainWindow, {
        properties: ['openDirectory'],
        title: 'Choose Folder to Index',
      });
      if (result.canceled || result.filePaths.length === 0) return null;
      return result.filePaths[0];
    } finally {
      isModalDialogOpen = false;
      mainWindow?.focus();
    }
  });

  ipcMain.handle('config:test-key', async (_e, candidateKey?: string) => {
    const key = candidateKey?.trim() || configManager.resolveEffectiveApiKey().key;
    if (!key) {
      return { ok: false, error: 'Please enter an API key first.' };
    }
    try {
      const client = new GoogleGenAI({ apiKey: key });
      const res = await client.interactions.create({
        model: configManager.load().model,
        input: 'Reply with OK.',
        store: false,
      });
      if (isValidInteractionTestResponse(res)) {
        return { ok: true };
      }
      return { ok: false, error: 'Gemini API returned an unexpected empty response.' };
    } catch (err) {
      return { ok: false, error: formatApiError(err) };
    }
  });

  ipcMain.handle('audit:list', (_e, limit = 80) => {
    return readAuditLog(auditFile, limit);
  });

  ipcMain.handle('audit:restore', (_e, backupPath: string, originalPath: string) => {
    try {
      restoreBackup(backupPath, originalPath);
      indexManager.notifyFileChanged(originalPath);
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  });

  ipcMain.handle('window:hide', () => {
    hideHud();
  });

  ipcMain.handle('window:resize', (_e, height: number) => {
    if (!mainWindow || mainWindow.isDestroyed()) return;
    currentHudHeight = Math.min(Math.max(Math.round(height), MIN_HUD_HEIGHT), MAX_HUD_HEIGHT);
    const bounds = mainWindow.getBounds();
    mainWindow.setBounds({ ...bounds, width: HUD_WIDTH, height: currentHudHeight });
  });

  ipcMain.handle('external:open-url', async (_e, url: string) => {
    if (url.startsWith('https://') || url.startsWith('http://')) {
      await shell.openExternal(url);
    }
  });
}

if (!isSmokeTest) {
  const gotLock = app.requestSingleInstanceLock();
  if (!gotLock) {
    app.quit();
  } else {
    app.on('second-instance', () => {
      showHud(false);
    });
  }
}

app.whenReady().then(() => {
  session.defaultSession.setPermissionCheckHandler((_wc, permission) => {
    return permission === 'media';
  });
  session.defaultSession.setPermissionRequestHandler((_wc, permission, callback) => {
    callback(permission === 'media');
  });

  initServices();
  registerIpcHandlers();
  createWindow();

  if (isSmokeTest) {
    let finished = false;
    const finishSmoke = async (reason: string, code = 0) => {
      if (finished) return;
      finished = true;
      console.log(`JARVIS_SMOKE_OK: ${reason}`);
      timerManager?.dispose();
      await indexManager.stop();
      app.exit(code);
    };

    mainWindow?.webContents.once('did-finish-load', () => {
      setTimeout(() => {
        void finishSmoke('window+preload+worker+sqlite');
      }, 600);
    });

    setTimeout(() => {
      void finishSmoke('timeout-guard', 0);
    }, 5000);
    return;
  }

  createTray();
  registerShortcuts();

  localBridge = new LocalControlBridge({
    isHudVisible: () => Boolean(mainWindow && !mainWindow.isDestroyed() && mainWindow.isVisible()),
    onWake: ({ mode, prompt }) => {
      if (mode === 'prompt' && prompt) {
        showHud(false);
        mainWindow?.webContents.send('hud:command', { type: 'prompt', prompt });
      } else {
        showHud(mode === 'voice');
      }
    },
    onToggleHud: () => toggleHud(),
    onTriggerScreen: (prompt) => {
      showHud(false);
      mainWindow?.webContents.send('hud:command', { type: 'screen', prompt });
    },
    onStop: () => {
      cancelActiveWork('Stopped from Stream Dock');
      mainWindow?.webContents.send('hud:command', { type: 'stop' });
    },
    onError: (err) => logProcessError('localBridge', err),
  });
  void localBridge.start();

  // Show HUD briefly on first launch so user sees it's ready
  mainWindow?.once('ready-to-show', () => {
    showHud(false);
  });
});

app.on('will-quit', () => {
  globalShortcut.unregisterAll();
  timerManager?.dispose();
  void localBridge?.stop();
  void indexManager?.stop();
});

app.on('window-all-closed', () => {
  // Keep alive in tray on Windows
});
