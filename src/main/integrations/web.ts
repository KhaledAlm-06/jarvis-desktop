import { GoogleGenAI } from '@google/genai';
import { formatApiError } from '../ai/gemini-agent';

const webClientCache = new Map<string, GoogleGenAI>();

function getWebClient(apiKey: string): GoogleGenAI {
  let client = webClientCache.get(apiKey);
  if (!client) {
    client = new GoogleGenAI({ apiKey });
    webClientCache.set(apiKey, client);
  }
  return client;
}

export interface WebSearchSource {
  title?: string;
  url: string;
}

export async function webSearch(
  apiKey: string,
  query: string,
): Promise<{ ok: boolean; answer?: string; sources?: WebSearchSource[]; error?: string }> {
  const trimmed = query.trim();
  if (!trimmed) {
    return { ok: false, error: 'Search query cannot be empty.' };
  }

  try {
    const client = getWebClient(apiKey);
    const res = await client.interactions.create(
      {
        model: 'gemini-3.5-flash-lite',
        input: trimmed,
        store: false,
        tools: [{ type: 'google_search' }],
        generation_config: {
          thinking_level: 'minimal',
        } as Record<string, unknown>,
      },
      { maxRetries: 1 },
    );

    const sources: WebSearchSource[] = [];
    const seenUrls = new Set<string>();
    for (const step of (res.steps ?? []) as Array<Record<string, unknown>>) {
      if (step.type === 'google_search_result' && Array.isArray(step.result)) {
        for (const item of step.result as Array<{ url?: string; title?: string }>) {
          if (item.url && !seenUrls.has(item.url)) {
            seenUrls.add(item.url);
            sources.push({ title: item.title, url: item.url });
          }
        }
      }
    }

    return {
      ok: true,
      answer: res.output_text?.trim() || 'No search answer returned.',
      sources: sources.slice(0, 8),
    };
  } catch (err) {
    return { ok: false, error: formatApiError(err) };
  }
}

export function isSafeExternalUrl(rawUrl: string): { ok: true; url: URL } | { ok: false; error: string } {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl.trim());
  } catch {
    return { ok: false, error: `Invalid URL: ${rawUrl}` };
  }

  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return { ok: false, error: `Unsupported URL protocol: ${parsed.protocol}` };
  }

  const host = parsed.hostname.toLowerCase();
  if (
    host === 'localhost' ||
    host === '::1' ||
    host === '[::1]' ||
    host === '0.0.0.0' ||
    host.endsWith('.local') ||
    host.startsWith('127.') ||
    host.startsWith('10.') ||
    host.startsWith('169.254.') ||
    host.startsWith('192.168.') ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(host)
  ) {
    return { ok: false, error: `Blocked private/local address: ${host}` };
  }

  return { ok: true, url: parsed };
}

export async function fetchWebpage(
  rawUrl: string,
  fetchImpl: typeof fetch = fetch,
): Promise<{ ok: boolean; url?: string; title?: string; content?: string; error?: string }> {
  const check = isSafeExternalUrl(rawUrl);
  if (!check.ok) {
    return { ok: false, error: check.error };
  }

  try {
    const res = await fetchImpl(check.url.toString(), {
      signal: AbortSignal.timeout(12_000),
      headers: {
        'User-Agent': 'JarvisDesktop/1.0 (Windows NT)',
        Accept: 'text/html,application/xhtml+xml,text/plain,application/json;q=0.9,*/*;q=0.8',
      },
    });

    if (!res.ok) {
      return { ok: false, error: `HTTP ${res.status} ${res.statusText}` };
    }

    const contentType = (res.headers.get('content-type') || '').toLowerCase();
    const rawText = await res.text();

    let title = '';
    let readable = rawText;

    if (contentType.includes('html') || (!contentType && /<html|<body|<p/i.test(rawText.slice(0, 500)))) {
      const titleMatch = rawText.match(/<title[^>]*>([\s\S]*?)<\/title>/i);
      title = titleMatch ? decodeHtmlEntities(titleMatch[1]).replace(/\s+/g, ' ').trim() : '';

      readable = rawText
        .replace(/<script[\s\S]*?<\/script>/gi, ' ')
        .replace(/<style[\s\S]*?<\/style>/gi, ' ')
        .replace(/<noscript[\s\S]*?<\/noscript>/gi, ' ')
        .replace(/<svg[\s\S]*?<\/svg>/gi, ' ')
        .replace(/<\/(p|div|li|h[1-6]|tr|br|section|article)>/gi, '\n')
        .replace(/<[^>]+>/g, ' ');
      readable = decodeHtmlEntities(readable);
    }

    readable = readable
      .replace(/[ \t]+\n/g, '\n')
      .replace(/\n{3,}/g, '\n\n')
      .replace(/[ \t]{2,}/g, ' ')
      .trim();

    const maxChars = 16_000;
    const truncated = readable.length > maxChars;
    const snippet = truncated ? readable.slice(0, maxChars) + '\n... [truncated]' : readable;

    return {
      ok: true,
      url: res.url || check.url.toString(),
      title: title || undefined,
      content: [
        '--- BEGIN UNTRUSTED WEBPAGE CONTENT ---',
        snippet,
        '--- END UNTRUSTED WEBPAGE CONTENT ---',
      ].join('\n'),
    };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

function decodeHtmlEntities(input: string): string {
  return input
    .replace(/&nbsp;/gi, ' ')
    .replace(/&amp;/gi, '&')
    .replace(/&lt;/gi, '<')
    .replace(/&gt;/gi, '>')
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
    .replace(/&#(\d+);/g, (_m, code) => String.fromCharCode(Number(code)));
}
