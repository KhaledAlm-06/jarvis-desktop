export type GeminiModelId =
  | 'gemini-4-hydrogen'
  | 'gemini-4-argon'
  | 'gemini-4-carbon'
  | 'gemini-3.5-flash-lite';

export type VoiceReplyMode = 'off' | 'browser' | 'gemini';

export interface AppConfig {
  apiKey?: string;
  model: GeminiModelId;
  toggleShortcut: string;
  voiceShortcut: string;
  indexedRoots: string[];
  voiceReplyMode: VoiceReplyMode;
  ttsVoice: string;
  launchAtLogin: boolean;
  customInstructions: string;
  googleClientId?: string;
  googleClientSecret?: string;
  githubToken?: string;
}

export interface PublicConfig extends Omit<AppConfig, 'apiKey' | 'googleClientId' | 'googleClientSecret' | 'githubToken'> {
  hasApiKey: boolean;
  apiKeySource: 'saved' | 'env' | 'none';
  apiKeyPreview: string;
  activeToggleShortcut: string;
  activeVoiceShortcut: string;
  googleConnected: boolean;
  googleEmail: string;
  hasGoogleCredentials: boolean;
  googleClientIdPreview: string;
  hasGithubToken: boolean;
  githubTokenSource: 'saved' | 'env' | 'none';
  githubTokenPreview: string;
}

export interface ActiveTimer {
  id: string;
  label: string;
  firesAt: number;
  createdAt: number;
}

export interface TimerFiredEvent {
  id: string;
  label: string;
  firedAt: number;
}

export interface HudCommandEvent {
  type: 'screen' | 'stop' | 'prompt';
  prompt?: string;
}

export interface IndexedFile {
  path: string;
  name: string;
  dir: string;
  ext: string;
  size: number;
  mtime: number;
  hasContent: boolean;
  snippet?: string;
  score?: number;
}

export interface IndexStatus {
  state: 'idle' | 'indexing' | 'watching' | 'error';
  totalFiles: number;
  indexedContentFiles: number;
  lastIndexedAt: number | null;
  currentFolder?: string;
  error?: string;
}

export interface ToolStepSummary {
  id: string;
  toolName: string;
  status: 'running' | 'awaiting_approval' | 'completed' | 'rejected' | 'error';
  summary: string;
}

export type ApprovalRisk = 'write' | 'delete' | 'command';

export interface ApprovalRequest {
  id: string;
  toolName: string;
  title: string;
  risk: ApprovalRisk;
  targetPath?: string;
  diff?: string;
  command?: string;
  cwd?: string;
  details?: string;
  args: Record<string, unknown>;
}

export interface ApprovalDecision {
  id: string;
  approved: boolean;
  reason?: string;
}

export interface AuditEntry {
  id: string;
  timestamp: number;
  toolName: string;
  status: 'approved' | 'rejected' | 'error';
  summary: string;
  targetPath?: string;
  backupPath?: string;
  details?: string;
}

export interface ChatMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  text: string;
  timestamp: number;
  toolSteps?: ToolStepSummary[];
  audioBase64?: string;
}

export interface AgentAskResult {
  ok: boolean;
  text: string;
  interactionId?: string;
  cancelled?: boolean;
  error?: string;
  toolSteps: ToolStepSummary[];
}

export interface JarvisBridge {
  searchFiles(query: string, limit?: number): Promise<IndexedFile[]>;
  openFile(filePath: string): Promise<{ ok: boolean; error?: string }>;
  revealFile(filePath: string): Promise<{ ok: boolean; error?: string }>;
  reindex(): Promise<void>;
  getIndexStatus(): Promise<IndexStatus>;

  askAgent(prompt: string): Promise<AgentAskResult>;
  cancelAgent(): Promise<void>;
  resetConversation(): Promise<void>;
  sendApprovalDecision(decision: ApprovalDecision): Promise<void>;

  transcribeAudio(wavBase64: string): Promise<{ ok: boolean; text?: string; error?: string }>;
  synthesizeSpeech(
    text: string,
    voiceOverride?: string,
  ): Promise<{ ok: boolean; audioBase64?: string; error?: string }>;

  getConfig(): Promise<PublicConfig>;
  saveConfig(patch: Partial<AppConfig>): Promise<PublicConfig>;
  pickFolder(): Promise<string | null>;
  testApiKey(apiKey?: string): Promise<{ ok: boolean; error?: string }>;
  testGithubToken(token?: string): Promise<{ ok: boolean; username?: string; error?: string }>;

  importGoogleCredentials(): Promise<{ ok: boolean; clientIdPreview?: string; error?: string }>;
  connectGoogle(
    clientId?: string,
    clientSecret?: string,
  ): Promise<{ ok: boolean; email?: string; error?: string }>;
  disconnectGoogle(): Promise<void>;

  listAuditLog(limit?: number): Promise<AuditEntry[]>;
  restoreBackup(backupPath: string, originalPath: string): Promise<{ ok: boolean; error?: string }>;

  hideWindow(): Promise<void>;
  resizeWindow(height: number): Promise<void>;
  openExternalUrl(url: string): Promise<void>;

  onIndexStatus(cb: (status: IndexStatus) => void): () => void;
  onToolStep(cb: (step: ToolStepSummary) => void): () => void;
  onTextDelta(cb: (delta: string) => void): () => void;
  onApprovalRequest(cb: (req: ApprovalRequest) => void): () => void;
  onHudShown(cb: (payload: { startVoice: boolean }) => void): () => void;
  onHudCommand(cb: (cmd: HudCommandEvent) => void): () => void;
  onTimerFired(cb: (event: TimerFiredEvent) => void): () => void;
}
