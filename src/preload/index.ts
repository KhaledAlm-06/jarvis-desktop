import { contextBridge, ipcRenderer } from 'electron';
import type {
  AppConfig,
  ApprovalDecision,
  ApprovalRequest,
  HudCommandEvent,
  IndexStatus,
  JarvisBridge,
  TimerFiredEvent,
  ToolStepSummary,
} from '../shared/types';

function subscribe<T>(channel: string, cb: (payload: T) => void): () => void {
  const handler = (_event: Electron.IpcRendererEvent, payload: T) => cb(payload);
  ipcRenderer.on(channel, handler);
  return () => {
    ipcRenderer.removeListener(channel, handler);
  };
}

const bridge: JarvisBridge = {
  searchFiles: (query, limit) => ipcRenderer.invoke('files:search', query, limit),
  openFile: (filePath) => ipcRenderer.invoke('files:open', filePath),
  revealFile: (filePath) => ipcRenderer.invoke('files:reveal', filePath),
  reindex: () => ipcRenderer.invoke('files:reindex'),
  getIndexStatus: () => ipcRenderer.invoke('index:status'),

  askAgent: (prompt) => ipcRenderer.invoke('agent:ask', prompt),
  cancelAgent: () => ipcRenderer.invoke('agent:cancel'),
  resetConversation: () => ipcRenderer.invoke('agent:reset'),
  sendApprovalDecision: (decision: ApprovalDecision) => ipcRenderer.invoke('agent:approve', decision),

  transcribeAudio: (wavBase64) => ipcRenderer.invoke('voice:transcribe', wavBase64),
  synthesizeSpeech: (text, voiceOverride) => ipcRenderer.invoke('voice:tts', text, voiceOverride),

  getConfig: () => ipcRenderer.invoke('config:get'),
  saveConfig: (patch: Partial<AppConfig>) => ipcRenderer.invoke('config:save', patch),
  pickFolder: () => ipcRenderer.invoke('config:pick-folder'),
  testApiKey: (apiKey?: string) => ipcRenderer.invoke('config:test-key', apiKey),
  testGithubToken: (token?: string) => ipcRenderer.invoke('config:test-github-token', token),

  importGoogleCredentials: () => ipcRenderer.invoke('google:import-credentials'),
  connectGoogle: (clientId?: string, clientSecret?: string) =>
    ipcRenderer.invoke('google:connect', clientId, clientSecret),
  disconnectGoogle: () => ipcRenderer.invoke('google:disconnect'),

  listAuditLog: (limit) => ipcRenderer.invoke('audit:list', limit),
  restoreBackup: (backupPath, originalPath) =>
    ipcRenderer.invoke('audit:restore', backupPath, originalPath),

  hideWindow: () => ipcRenderer.invoke('window:hide'),
  resizeWindow: (height) => ipcRenderer.invoke('window:resize', height),
  openExternalUrl: (url) => ipcRenderer.invoke('external:open-url', url),

  onIndexStatus: (cb) => subscribe<IndexStatus>('index:status', cb),
  onToolStep: (cb) => subscribe<ToolStepSummary>('agent:tool-step', cb),
  onTextDelta: (cb) => subscribe<string>('agent:text-delta', cb),
  onApprovalRequest: (cb) => subscribe<ApprovalRequest>('agent:approval-request', cb),
  onHudShown: (cb) => subscribe<{ startVoice: boolean }>('hud:shown', cb),
  onHudCommand: (cb) => subscribe<HudCommandEvent>('hud:command', cb),
  onTimerFired: (cb) => subscribe<TimerFiredEvent>('timer:fired', cb),
};

contextBridge.exposeInMainWorld('jarvis', bridge);
