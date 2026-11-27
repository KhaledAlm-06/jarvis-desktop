import * as crypto from 'node:crypto';
import * as fs from 'node:fs';
import * as http from 'node:http';
import * as path from 'node:path';
import type { SecretCipher } from '../storage/config';

const GOOGLE_SCOPES = [
  'https://www.googleapis.com/auth/gmail.readonly',
  'https://www.googleapis.com/auth/gmail.compose',
  'https://www.googleapis.com/auth/calendar.events',
  'https://www.googleapis.com/auth/userinfo.email',
].join(' ');

export interface GoogleTokens {
  access_token: string;
  refresh_token?: string;
  expiry_date: number;
  email: string;
}

interface StoredTokenFile {
  encrypted?: string;
  plain?: string;
}

export function parseGoogleCredentialsJson(rawJson: string): {
  clientId: string;
  clientSecret?: string;
} {
  const parsed = JSON.parse(rawJson) as {
    installed?: { client_id?: string; client_secret?: string };
    web?: { client_id?: string; client_secret?: string };
    client_id?: string;
    client_secret?: string;
  };
  const block = parsed.installed ?? parsed.web ?? parsed;
  const clientId = block.client_id?.trim();
  if (!clientId) {
    throw new Error('Invalid Google credentials JSON: missing client_id.');
  }
  return {
    clientId,
    clientSecret: block.client_secret?.trim() || undefined,
  };
}

export class GoogleOAuthManager {
  private readonly tokensPath: string;
  private readonly cipher?: SecretCipher;
  private cached: GoogleTokens | null = null;

  constructor(dataDir: string, cipher?: SecretCipher) {
    fs.mkdirSync(dataDir, { recursive: true });
    this.tokensPath = path.join(dataDir, 'google-tokens.json');
    this.cipher = cipher;
    this.cached = this.loadFromDisk();
  }

  getStatus(): { connected: boolean; email: string } {
    if (!this.cached?.access_token && !this.cached?.refresh_token) {
      return { connected: false, email: '' };
    }
    return { connected: true, email: this.cached.email || 'Google Account' };
  }

  disconnect(): void {
    this.cached = null;
    if (fs.existsSync(this.tokensPath)) {
      fs.unlinkSync(this.tokensPath);
    }
  }

  async connect(
    clientId: string,
    clientSecret: string | undefined,
    openBrowser: (url: string) => Promise<void>,
  ): Promise<{ ok: boolean; email?: string; error?: string }> {
    const cleanId = clientId.trim();
    if (!cleanId) {
      return { ok: false, error: 'Google OAuth Client ID is required.' };
    }

    const verifier = base64Url(crypto.randomBytes(32));
    const challenge = base64Url(crypto.createHash('sha256').update(verifier).digest());
    const state = base64Url(crypto.randomBytes(16));

    return new Promise((resolve) => {
      let settled = false;
      let timeoutHandle: NodeJS.Timeout | undefined;

      const finish = (res: { ok: boolean; email?: string; error?: string }) => {
        if (settled) return;
        settled = true;
        if (timeoutHandle) clearTimeout(timeoutHandle);
        try {
          server.close();
        } catch {
          // Ignore close error
        }
        resolve(res);
      };

      const server = http.createServer(async (req, res) => {
        try {
          const url = new URL(req.url ?? '/', 'http://127.0.0.1');
          if (url.pathname !== '/oauth2callback') {
            res.writeHead(404);
            res.end('Not found');
            return;
          }

          const errParam = url.searchParams.get('error');
          if (errParam) {
            res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
            res.end('<h2>J.A.R.V.I.S. Authorization Cancelled</h2><p>You can close this window.</p>');
            finish({ ok: false, error: `Google authorization denied: ${errParam}` });
            return;
          }

          const code = url.searchParams.get('code');
          const returnedState = url.searchParams.get('state');
          if (!code || returnedState !== state) {
            res.writeHead(400, { 'Content-Type': 'text/html; charset=utf-8' });
            res.end('<h2>Invalid OAuth state</h2><p>Please try again from J.A.R.V.I.S. Settings.</p>');
            finish({ ok: false, error: 'Invalid OAuth callback state.' });
            return;
          }

          const addr = server.address();
          const port = typeof addr === 'object' && addr ? addr.port : 0;
          const redirectUri = `http://127.0.0.1:${port}/oauth2callback`;

          const tokenBody = new URLSearchParams({
            code,
            client_id: cleanId,
            redirect_uri: redirectUri,
            grant_type: 'authorization_code',
            code_verifier: verifier,
            ...(clientSecret ? { client_secret: clientSecret } : {}),
          });

          const tokenResp = await fetch('https://oauth2.googleapis.com/token', {
            method: 'POST',
            headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
            body: tokenBody,
          });
          const tokenData = (await tokenResp.json()) as {
            access_token?: string;
            refresh_token?: string;
            expires_in?: number;
            error?: string;
            error_description?: string;
          };

          if (!tokenResp.ok || !tokenData.access_token) {
            const msg = tokenData.error_description || tokenData.error || 'Token exchange failed.';
            res.writeHead(500, { 'Content-Type': 'text/html; charset=utf-8' });
            res.end(`<h2>Authorization Failed</h2><p>${escapeHtml(msg)}</p>`);
            finish({ ok: false, error: msg });
            return;
          }

          const email = await fetchGoogleUserEmail(tokenData.access_token);
          const tokens: GoogleTokens = {
            access_token: tokenData.access_token,
            refresh_token: tokenData.refresh_token ?? this.cached?.refresh_token,
            expiry_date: Date.now() + (tokenData.expires_in ?? 3600) * 1000,
            email,
          };
          this.saveToDisk(tokens);

          res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
          res.end(
            `<html><body style="font-family:Segoe UI,sans-serif;background:#0a0e18;color:#f1f5f9;display:grid;place-items:center;height:100vh;margin:0"><div style="text-align:center"><h2>J.A.R.V.I.S. Connected ✓</h2><p>Authorized <strong>${escapeHtml(email)}</strong> for Gmail &amp; Google Calendar.</p><p>You may close this browser tab.</p></div></body></html>`,
          );
          finish({ ok: true, email });
        } catch (err) {
          finish({ ok: false, error: err instanceof Error ? err.message : String(err) });
        }
      });

      server.listen(0, '127.0.0.1', async () => {
        const addr = server.address();
        const port = typeof addr === 'object' && addr ? addr.port : 0;
        const redirectUri = `http://127.0.0.1:${port}/oauth2callback`;

        const authUrl = new URL('https://accounts.google.com/o/oauth2/v2/auth');
        authUrl.searchParams.set('client_id', cleanId);
        authUrl.searchParams.set('redirect_uri', redirectUri);
        authUrl.searchParams.set('response_type', 'code');
        authUrl.searchParams.set('scope', GOOGLE_SCOPES);
        authUrl.searchParams.set('code_challenge', challenge);
        authUrl.searchParams.set('code_challenge_method', 'S256');
        authUrl.searchParams.set('access_type', 'offline');
        authUrl.searchParams.set('prompt', 'consent');
        authUrl.searchParams.set('state', state);

        timeoutHandle = setTimeout(() => {
          finish({ ok: false, error: 'Google sign-in timed out after 3 minutes.' });
        }, 180_000);

        try {
          await openBrowser(authUrl.toString());
        } catch (err) {
          finish({ ok: false, error: err instanceof Error ? err.message : String(err) });
        }
      });

      server.on('error', (err) => {
        finish({ ok: false, error: err.message });
      });
    });
  }

  async getValidAccessToken(clientId?: string, clientSecret?: string): Promise<string> {
    if (!this.cached) {
      throw new Error('Google account is not connected. Open Settings → Connect Google.');
    }

    if (this.cached.access_token && Date.now() < this.cached.expiry_date - 60_000) {
      return this.cached.access_token;
    }

    if (!this.cached.refresh_token || !clientId) {
      throw new Error('Google session expired. Please reconnect your Google account in Settings.');
    }

    const body = new URLSearchParams({
      client_id: clientId,
      refresh_token: this.cached.refresh_token,
      grant_type: 'refresh_token',
      ...(clientSecret ? { client_secret: clientSecret } : {}),
    });

    const resp = await fetch('https://oauth2.googleapis.com/token', {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
      body,
    });
    const data = (await resp.json()) as {
      access_token?: string;
      expires_in?: number;
      error?: string;
      error_description?: string;
    };

    if (!resp.ok || !data.access_token) {
      throw new Error(data.error_description || data.error || 'Failed to refresh Google access token.');
    }

    this.cached = {
      ...this.cached,
      access_token: data.access_token,
      expiry_date: Date.now() + (data.expires_in ?? 3600) * 1000,
    };
    this.saveToDisk(this.cached);
    return this.cached.access_token;
  }

  private loadFromDisk(): GoogleTokens | null {
    if (!fs.existsSync(this.tokensPath)) return null;
    try {
      const stored = JSON.parse(fs.readFileSync(this.tokensPath, 'utf8')) as StoredTokenFile;
      let json = '';
      if (stored.encrypted && this.cipher?.isAvailable()) {
        json = this.cipher.decrypt(stored.encrypted);
      } else if (stored.plain) {
        json = stored.plain;
      }
      if (!json) return null;
      return JSON.parse(json) as GoogleTokens;
    } catch {
      return null;
    }
  }

  private saveToDisk(tokens: GoogleTokens): void {
    this.cached = tokens;
    const raw = JSON.stringify(tokens);
    const stored: StoredTokenFile = this.cipher?.isAvailable()
      ? { encrypted: this.cipher.encrypt(raw) }
      : { plain: raw };
    fs.writeFileSync(this.tokensPath, JSON.stringify(stored, null, 2), 'utf8');
  }
}

async function fetchGoogleUserEmail(accessToken: string): Promise<string> {
  try {
    const resp = await fetch('https://www.googleapis.com/oauth2/v2/userinfo', {
      headers: { Authorization: `Bearer ${accessToken}` },
    });
    if (!resp.ok) return 'Google Account';
    const data = (await resp.json()) as { email?: string };
    return data.email || 'Google Account';
  } catch {
    return 'Google Account';
  }
}

function base64Url(buf: Buffer): string {
  return buf.toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function escapeHtml(str: string): string {
  return str.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}
