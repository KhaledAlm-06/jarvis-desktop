import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import type { AppConfig, PublicConfig } from '../../shared/types';

interface StoredConfigFile {
  apiKeyEncrypted?: string;
  apiKeyPlain?: string;
  model?: AppConfig['model'];
  toggleShortcut?: string;
  voiceShortcut?: string;
  indexedRoots?: string[];
  voiceReplyMode?: AppConfig['voiceReplyMode'];
  ttsVoice?: string;
  launchAtLogin?: boolean;
  customInstructions?: string;
  googleClientId?: string;
  googleClientSecretEncrypted?: string;
  googleClientSecretPlain?: string;
  githubTokenEncrypted?: string;
  githubTokenPlain?: string;
}

export interface SecretCipher {
  isAvailable(): boolean;
  encrypt(plain: string): string;
  decrypt(encoded: string): string;
}

export function getDefaultIndexedRoots(): string[] {
  const home = os.homedir();
  const candidates = [
    path.join(home, 'Desktop'),
    path.join(home, 'Documents'),
    path.join(home, 'Downloads'),
    path.join(home, 'Pictures'),
    path.join(home, 'Music'),
    path.join(home, 'Videos'),
    path.join(home, '.gemini', 'antigravity', 'scratch'),
    path.join(home, 'Projects'),
    path.join(home, 'projects'),
    path.join(home, 'code'),
  ];
  const seen = new Set<string>();
  const existing: string[] = [];
  for (const dir of candidates) {
    const resolved = path.resolve(dir);
    const key = resolved.toLowerCase();
    if (seen.has(key)) continue;
    try {
      if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) {
        seen.add(key);
        existing.push(resolved);
      }
    } catch {
      // Ignore unreadable candidate roots
    }
  }
  return existing;
}

export function getDefaultConfig(): AppConfig {
  return {
    model: 'gemini-4-hydrogen',
    toggleShortcut: 'Alt+Space',
    voiceShortcut: 'Control+Shift+Space',
    indexedRoots: getDefaultIndexedRoots(),
    voiceReplyMode: 'gemini',
    ttsVoice: 'Algieba',
    launchAtLogin: false,
    customInstructions: '',
  };
}

export class ConfigManager {
  private readonly configPath: string;
  private readonly cipher?: SecretCipher;
  private cached: AppConfig | null = null;

  constructor(dataDir: string, cipher?: SecretCipher) {
    fs.mkdirSync(dataDir, { recursive: true });
    this.configPath = path.join(dataDir, 'config.json');
    this.cipher = cipher;
  }

  load(): AppConfig {
    if (this.cached) return { ...this.cached, indexedRoots: [...this.cached.indexedRoots] };

    const defaults = getDefaultConfig();
    if (!fs.existsSync(this.configPath)) {
      this.cached = defaults;
      this.persist(defaults);
      return { ...defaults, indexedRoots: [...defaults.indexedRoots] };
    }

    try {
      const raw = JSON.parse(fs.readFileSync(this.configPath, 'utf8')) as StoredConfigFile;
      let apiKey: string | undefined;
      if (raw.apiKeyEncrypted && this.cipher?.isAvailable()) {
        try {
          apiKey = this.cipher.decrypt(raw.apiKeyEncrypted);
        } catch {
          apiKey = undefined;
        }
      } else if (raw.apiKeyPlain) {
        apiKey = raw.apiKeyPlain;
      }

      let googleClientSecret: string | undefined;
      if (raw.googleClientSecretEncrypted && this.cipher?.isAvailable()) {
        try {
          googleClientSecret = this.cipher.decrypt(raw.googleClientSecretEncrypted);
        } catch {
          googleClientSecret = undefined;
        }
      } else if (raw.googleClientSecretPlain) {
        googleClientSecret = raw.googleClientSecretPlain;
      }

      let githubToken: string | undefined;
      if (raw.githubTokenEncrypted && this.cipher?.isAvailable()) {
        try {
          githubToken = this.cipher.decrypt(raw.githubTokenEncrypted);
        } catch {
          githubToken = undefined;
        }
      } else if (raw.githubTokenPlain) {
        githubToken = raw.githubTokenPlain;
      }

      const config: AppConfig = {
        apiKey,
        model: raw.model ?? defaults.model,
        toggleShortcut: raw.toggleShortcut || defaults.toggleShortcut,
        voiceShortcut: raw.voiceShortcut || defaults.voiceShortcut,
        indexedRoots: Array.isArray(raw.indexedRoots)
          ? raw.indexedRoots.filter((r) => typeof r === 'string' && r.trim().length > 0)
          : defaults.indexedRoots,
        voiceReplyMode: raw.voiceReplyMode ?? defaults.voiceReplyMode,
        ttsVoice: raw.ttsVoice || defaults.ttsVoice,
        launchAtLogin: Boolean(raw.launchAtLogin),
        customInstructions: typeof raw.customInstructions === 'string' ? raw.customInstructions : '',
        googleClientId: typeof raw.googleClientId === 'string' ? raw.googleClientId : undefined,
        googleClientSecret,
        githubToken,
      };
      this.cached = config;
      return { ...config, indexedRoots: [...config.indexedRoots] };
    } catch {
      this.cached = defaults;
      return { ...defaults, indexedRoots: [...defaults.indexedRoots] };
    }
  }

  save(patch: Partial<AppConfig>): AppConfig {
    const current = this.load();
    const next: AppConfig = {
      ...current,
      ...patch,
      indexedRoots: patch.indexedRoots
        ? Array.from(new Set(patch.indexedRoots.map((r) => path.resolve(r.trim())).filter(Boolean)))
        : [...current.indexedRoots],
    };

    if (patch.apiKey !== undefined) {
      const trimmed = patch.apiKey.trim();
      next.apiKey = trimmed.length > 0 ? trimmed : undefined;
    }

    if (patch.googleClientId !== undefined) {
      const trimmed = patch.googleClientId.trim();
      next.googleClientId = trimmed.length > 0 ? trimmed : undefined;
    }

    if (patch.googleClientSecret !== undefined) {
      const trimmed = patch.googleClientSecret.trim();
      next.googleClientSecret = trimmed.length > 0 ? trimmed : undefined;
    }

    if (patch.githubToken !== undefined) {
      const trimmed = patch.githubToken.trim();
      next.githubToken = trimmed.length > 0 ? trimmed : undefined;
    }

    this.cached = next;
    this.persist(next);
    return { ...next, indexedRoots: [...next.indexedRoots] };
  }

  getGoogleCredentials(): { clientId?: string; clientSecret?: string } {
    const cfg = this.load();
    return {
      clientId: cfg.googleClientId,
      clientSecret: cfg.googleClientSecret,
    };
  }

  resolveEffectiveGithubToken(): { token?: string; source: 'saved' | 'env' | 'none' } {
    const cfg = this.load();
    if (cfg.githubToken && cfg.githubToken.trim().length > 0) {
      return { token: cfg.githubToken.trim(), source: 'saved' };
    }
    const envToken = process.env.GITHUB_TOKEN || process.env.GH_TOKEN;
    if (envToken && envToken.trim().length > 0) {
      return { token: envToken.trim(), source: 'env' };
    }
    return { source: 'none' };
  }

  resolveEffectiveApiKey(): { key?: string; source: 'saved' | 'env' | 'none' } {
    const cfg = this.load();
    if (cfg.apiKey && cfg.apiKey.trim().length > 0) {
      return { key: cfg.apiKey.trim(), source: 'saved' };
    }
    const envKey = process.env.GEMINI_API_KEY || process.env.GOOGLE_API_KEY;
    if (envKey && envKey.trim().length > 0) {
      return { key: envKey.trim(), source: 'env' };
    }
    return { source: 'none' };
  }

  toPublic(
    activeShortcuts: { toggle: string; voice: string },
    googleStatus: { connected: boolean; email: string } = { connected: false, email: '' },
  ): PublicConfig {
    const cfg = this.load();
    const effective = this.resolveEffectiveApiKey();
    const gh = this.resolveEffectiveGithubToken();
    const preview = effective.key
      ? `${effective.key.slice(0, 6)}...${effective.key.slice(-4)}`
      : '';
    const clientIdPreview = cfg.googleClientId
      ? `${cfg.googleClientId.slice(0, 12)}...`
      : '';
    const ghPreview = gh.token
      ? `${gh.token.slice(0, 8)}...${gh.token.slice(-4)}`
      : '';
    return {
      model: cfg.model,
      toggleShortcut: cfg.toggleShortcut,
      voiceShortcut: cfg.voiceShortcut,
      indexedRoots: [...cfg.indexedRoots],
      voiceReplyMode: cfg.voiceReplyMode,
      ttsVoice: cfg.ttsVoice,
      launchAtLogin: cfg.launchAtLogin,
      customInstructions: cfg.customInstructions,
      hasApiKey: Boolean(effective.key),
      apiKeySource: effective.source,
      apiKeyPreview: preview,
      activeToggleShortcut: activeShortcuts.toggle,
      activeVoiceShortcut: activeShortcuts.voice,
      googleConnected: googleStatus.connected,
      googleEmail: googleStatus.email,
      hasGoogleCredentials: Boolean(cfg.googleClientId),
      googleClientIdPreview: clientIdPreview,
      hasGithubToken: Boolean(gh.token),
      githubTokenSource: gh.source,
      githubTokenPreview: ghPreview,
    };
  }

  private persist(config: AppConfig): void {
    const stored: StoredConfigFile = {
      model: config.model,
      toggleShortcut: config.toggleShortcut,
      voiceShortcut: config.voiceShortcut,
      indexedRoots: config.indexedRoots,
      voiceReplyMode: config.voiceReplyMode,
      ttsVoice: config.ttsVoice,
      launchAtLogin: config.launchAtLogin,
      customInstructions: config.customInstructions,
      googleClientId: config.googleClientId,
    };
    if (config.apiKey) {
      if (this.cipher?.isAvailable()) {
        stored.apiKeyEncrypted = this.cipher.encrypt(config.apiKey);
      } else {
        stored.apiKeyPlain = config.apiKey;
      }
    }
    if (config.googleClientSecret) {
      if (this.cipher?.isAvailable()) {
        stored.googleClientSecretEncrypted = this.cipher.encrypt(config.googleClientSecret);
      } else {
        stored.googleClientSecretPlain = config.googleClientSecret;
      }
    }
    if (config.githubToken) {
      if (this.cipher?.isAvailable()) {
        stored.githubTokenEncrypted = this.cipher.encrypt(config.githubToken);
      } else {
        stored.githubTokenPlain = config.githubToken;
      }
    }
    fs.writeFileSync(this.configPath, JSON.stringify(stored, null, 2), 'utf8');
  }
}
