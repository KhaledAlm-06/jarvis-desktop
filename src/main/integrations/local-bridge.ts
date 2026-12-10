import * as http from 'node:http';

export const DEFAULT_LOCAL_BRIDGE_PORT = 47621;
const MAX_BODY_BYTES = 8 * 1024;
const MAX_PROMPT_LENGTH = 1000;

export type WakeMode = 'voice' | 'hud' | 'prompt';

export interface LocalBridgeHandlers {
  isHudVisible: () => boolean;
  onWake: (options: { mode: WakeMode; prompt?: string }) => void;
  onToggleHud: () => void;
  onTriggerScreen: (prompt?: string) => void;
  onStop: () => void;
  onError?: (err: Error) => void;
}

export interface LocalBridgeOptions {
  port?: number;
  host?: string;
}

const CORS_HEADERS: Record<string, string> = {
  'Content-Type': 'application/json; charset=utf-8',
  'Access-Control-Allow-Origin': '*',
  'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
  'Access-Control-Allow-Headers': 'Content-Type',
};

function sendJson(res: http.ServerResponse, status: number, payload: unknown): void {
  res.writeHead(status, CORS_HEADERS);
  res.end(JSON.stringify(payload));
}

function readJsonBody(req: http.IncomingMessage): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    const chunks: Buffer[] = [];
    let totalBytes = 0;
    let settled = false;

    const finish = (obj: Record<string, unknown>) => {
      if (settled) return;
      settled = true;
      resolve(obj);
    };

    req.on('data', (chunk: Buffer | string) => {
      if (settled) return;
      const buf = typeof chunk === 'string' ? Buffer.from(chunk, 'utf8') : chunk;
      totalBytes += buf.length;
      if (totalBytes > MAX_BODY_BYTES) {
        req.destroy();
        finish({});
        return;
      }
      chunks.push(buf);
    });

    req.on('end', () => {
      if (settled) return;
      if (chunks.length === 0) {
        finish({});
        return;
      }
      try {
        const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8'));
        finish(parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {});
      } catch {
        finish({});
      }
    });

    req.on('error', () => finish({}));
  });
}

function parsePromptField(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined;
  const trimmed = value.trim().slice(0, MAX_PROMPT_LENGTH);
  return trimmed.length > 0 ? trimmed : undefined;
}

/**
 * Loopback-only HTTP server allowing local integrations (such as the AJAZZ Stream Dock plugin)
 * to wake, toggle, stop, or trigger Screen Vision in J.A.R.V.I.S. Desktop.
 */
export class LocalControlBridge {
  private readonly handlers: LocalBridgeHandlers;
  private readonly host: string;
  private readonly requestedPort: number;
  private server: http.Server | null = null;
  private boundPort = 0;

  constructor(handlers: LocalBridgeHandlers, options?: LocalBridgeOptions) {
    this.handlers = handlers;
    this.host = options?.host ?? '127.0.0.1';
    const envPort = Number(process.env.JARVIS_BRIDGE_PORT);
    this.requestedPort =
      options?.port !== undefined
        ? options.port
        : Number.isFinite(envPort) && envPort > 0
          ? envPort
          : DEFAULT_LOCAL_BRIDGE_PORT;
  }

  getPort(): number {
    return this.boundPort;
  }

  start(): Promise<number> {
    if (this.server && this.boundPort > 0) {
      return Promise.resolve(this.boundPort);
    }

    const server = http.createServer((req, res) => {
      void this.handleRequest(req, res);
    });
    this.server = server;

    return new Promise((resolve) => {
      let settled = false;

      server.on('error', (err) => {
        this.handlers.onError?.(err);
        if (!settled) {
          settled = true;
          this.boundPort = 0;
          resolve(0);
        }
      });

      server.listen(this.requestedPort, this.host, () => {
        if (settled) return;
        settled = true;
        const addr = server.address();
        this.boundPort = addr && typeof addr === 'object' ? addr.port : this.requestedPort;
        resolve(this.boundPort);
      });
    });
  }

  stop(): Promise<void> {
    const server = this.server;
    this.server = null;
    this.boundPort = 0;
    if (!server) return Promise.resolve();
    return new Promise((resolve) => {
      server.close(() => resolve());
    });
  }

  private async handleRequest(req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
    const method = (req.method ?? 'GET').toUpperCase();
    const urlPath = (req.url ?? '/').split('?')[0];

    if (method === 'OPTIONS') {
      res.writeHead(204, CORS_HEADERS);
      res.end();
      return;
    }

    if (method === 'GET' && urlPath === '/health') {
      sendJson(res, 200, {
        ok: true,
        app: 'jarvis-desktop',
        visible: this.handlers.isHudVisible(),
        port: this.boundPort,
      });
      return;
    }

    if (method === 'POST' && urlPath === '/wake') {
      const body = await readJsonBody(req);
      let mode: WakeMode =
        body.mode === 'hud' || body.mode === 'prompt' ? body.mode : 'voice';
      const prompt = parsePromptField(body.prompt);
      if (mode === 'prompt' && !prompt) {
        mode = 'voice';
      }
      this.handlers.onWake({ mode, prompt });
      sendJson(res, 200, { ok: true, action: 'wake', mode });
      return;
    }

    if (method === 'POST' && urlPath === '/toggle') {
      this.handlers.onToggleHud();
      sendJson(res, 200, {
        ok: true,
        action: 'toggle',
        visible: this.handlers.isHudVisible(),
      });
      return;
    }

    if (method === 'POST' && urlPath === '/screen') {
      const body = await readJsonBody(req);
      const prompt = parsePromptField(body.prompt);
      this.handlers.onTriggerScreen(prompt);
      sendJson(res, 200, { ok: true, action: 'screen' });
      return;
    }

    if (method === 'POST' && urlPath === '/stop') {
      this.handlers.onStop();
      sendJson(res, 200, { ok: true, action: 'stop' });
      return;
    }

    sendJson(res, 404, { ok: false, error: 'Not found' });
  }
}
