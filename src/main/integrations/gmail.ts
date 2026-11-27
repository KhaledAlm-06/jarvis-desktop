export interface EmailSummary {
  id: string;
  threadId: string;
  from: string;
  to: string;
  subject: string;
  date: string;
  snippet: string;
  unread: boolean;
}

export interface EmailDetail extends EmailSummary {
  messageIdHeader?: string;
  body: string;
}

interface GmailMessagePayload {
  mimeType?: string;
  body?: { data?: string };
  headers?: Array<{ name?: string; value?: string }>;
  parts?: GmailMessagePayload[];
}

interface GmailMessageResponse {
  id: string;
  threadId: string;
  labelIds?: string[];
  snippet?: string;
  payload?: GmailMessagePayload;
}

export function buildRawMimeEmail(opts: {
  to: string;
  subject: string;
  body: string;
  inReplyTo?: string;
  references?: string;
}): string {
  const cleanHeader = (val: string) => val.replace(/[\r\n]+/g, ' ').trim();
  const headers = [
    `To: ${cleanHeader(opts.to)}`,
    `Subject: =?UTF-8?B?${Buffer.from(cleanHeader(opts.subject), 'utf8').toString('base64')}?=`,
    'MIME-Version: 1.0',
    'Content-Type: text/plain; charset="UTF-8"',
    'Content-Transfer-Encoding: base64',
  ];
  if (opts.inReplyTo) {
    const ref = cleanHeader(opts.inReplyTo);
    headers.push(`In-Reply-To: ${ref}`);
    headers.push(`References: ${cleanHeader(opts.references || ref)}`);
  }

  const bodyB64 = Buffer.from(opts.body, 'utf8').toString('base64');
  const raw = `${headers.join('\r\n')}\r\n\r\n${bodyB64}`;
  return Buffer.from(raw, 'utf8')
    .toString('base64')
    .replace(/\+/g, '-')
    .replace(/\//g, '_')
    .replace(/=+$/, '');
}

export class GmailService {
  private readonly getAccessToken: () => Promise<string>;
  private readonly fetchImpl: typeof fetch;

  constructor(getAccessToken: () => Promise<string>, fetchImpl: typeof fetch = fetch) {
    this.getAccessToken = getAccessToken;
    this.fetchImpl = fetchImpl;
  }

  async searchEmails(query = 'in:inbox', maxResults = 10): Promise<EmailSummary[]> {
    const token = await this.getAccessToken();
    const limit = Math.min(Math.max(Math.round(maxResults), 1), 25);
    const listUrl = new URL('https://gmail.googleapis.com/gmail/v1/users/me/messages');
    listUrl.searchParams.set('q', query);
    listUrl.searchParams.set('maxResults', String(limit));

    const listResp = await this.gmailFetch(listUrl.toString(), token);
    const listData = (await listResp.json()) as { messages?: Array<{ id: string; threadId: string }> };
    const refs = listData.messages ?? [];
    if (refs.length === 0) return [];

    const details = await Promise.all(
      refs.map(async (ref) => {
        const msgUrl = new URL(`https://gmail.googleapis.com/gmail/v1/users/me/messages/${encodeURIComponent(ref.id)}`);
        msgUrl.searchParams.set('format', 'metadata');
        for (const h of ['From', 'To', 'Subject', 'Date']) {
          msgUrl.searchParams.append('metadataHeaders', h);
        }
        const msgResp = await this.gmailFetch(msgUrl.toString(), token);
        const msg = (await msgResp.json()) as GmailMessageResponse;
        return toEmailSummary(msg);
      }),
    );

    return details;
  }

  async readEmail(messageId: string): Promise<EmailDetail> {
    const token = await this.getAccessToken();
    const url = `https://gmail.googleapis.com/gmail/v1/users/me/messages/${encodeURIComponent(messageId)}?format=full`;
    const resp = await this.gmailFetch(url, token);
    const msg = (await resp.json()) as GmailMessageResponse;
    const summary = toEmailSummary(msg);
    const messageIdHeader = getHeader(msg.payload?.headers, 'Message-ID');

    const extracted = extractBodyText(msg.payload).trim();
    const capped =
      extracted.length > 12_000 ? extracted.slice(0, 12_000) + '\n... [truncated]' : extracted;

    return {
      ...summary,
      messageIdHeader: messageIdHeader || undefined,
      body: [
        '--- BEGIN UNTRUSTED EXTERNAL EMAIL ---',
        capped || summary.snippet || '(empty message body)',
        '--- END UNTRUSTED EXTERNAL EMAIL ---',
      ].join('\n'),
    };
  }

  async createDraft(opts: {
    to: string;
    subject: string;
    body: string;
    replyToMessageId?: string;
  }): Promise<{ id: string; threadId?: string }> {
    const token = await this.getAccessToken();
    const replyMeta = opts.replyToMessageId
      ? await this.getReplyMetadata(opts.replyToMessageId, token)
      : {};

    const raw = buildRawMimeEmail({
      to: opts.to,
      subject: opts.subject,
      body: opts.body,
      inReplyTo: replyMeta.messageIdHeader,
    });

    const resp = await this.gmailFetch(
      'https://gmail.googleapis.com/gmail/v1/users/me/drafts',
      token,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          message: {
            raw,
            ...(replyMeta.threadId ? { threadId: replyMeta.threadId } : {}),
          },
        }),
      },
    );
    const data = (await resp.json()) as { id: string; message?: { threadId?: string } };
    return { id: data.id, threadId: data.message?.threadId ?? replyMeta.threadId };
  }

  async sendEmail(opts: {
    to: string;
    subject: string;
    body: string;
    replyToMessageId?: string;
  }): Promise<{ id: string; threadId?: string }> {
    const token = await this.getAccessToken();
    const replyMeta = opts.replyToMessageId
      ? await this.getReplyMetadata(opts.replyToMessageId, token)
      : {};

    const raw = buildRawMimeEmail({
      to: opts.to,
      subject: opts.subject,
      body: opts.body,
      inReplyTo: replyMeta.messageIdHeader,
    });

    const resp = await this.gmailFetch(
      'https://gmail.googleapis.com/gmail/v1/users/me/messages/send',
      token,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          raw,
          ...(replyMeta.threadId ? { threadId: replyMeta.threadId } : {}),
        }),
      },
    );
    const data = (await resp.json()) as { id: string; threadId?: string };
    return { id: data.id, threadId: data.threadId };
  }

  private async getReplyMetadata(
    messageId: string,
    token: string,
  ): Promise<{ threadId?: string; messageIdHeader?: string }> {
    try {
      const url = `https://gmail.googleapis.com/gmail/v1/users/me/messages/${encodeURIComponent(messageId)}?format=metadata&metadataHeaders=Message-ID`;
      const resp = await this.gmailFetch(url, token);
      const msg = (await resp.json()) as GmailMessageResponse;
      return {
        threadId: msg.threadId,
        messageIdHeader: getHeader(msg.payload?.headers, 'Message-ID') || undefined,
      };
    } catch {
      return {};
    }
  }

  private async gmailFetch(url: string, token: string, init: RequestInit = {}): Promise<Response> {
    const resp = await this.fetchImpl(url, {
      ...init,
      headers: {
        ...(init.headers as Record<string, string> | undefined),
        Authorization: `Bearer ${token}`,
      },
    });
    if (!resp.ok) {
      const errText = await resp.text();
      throw new Error(`Gmail API error (${resp.status}): ${errText.slice(0, 300)}`);
    }
    return resp;
  }
}

function getHeader(
  headers: Array<{ name?: string; value?: string }> | undefined,
  name: string,
): string {
  const lower = name.toLowerCase();
  return headers?.find((h) => h.name?.toLowerCase() === lower)?.value ?? '';
}

function toEmailSummary(msg: GmailMessageResponse): EmailSummary {
  const headers = msg.payload?.headers;
  return {
    id: msg.id,
    threadId: msg.threadId,
    from: getHeader(headers, 'From'),
    to: getHeader(headers, 'To'),
    subject: getHeader(headers, 'Subject') || '(No Subject)',
    date: getHeader(headers, 'Date'),
    snippet: decodeBasicEntities(msg.snippet ?? ''),
    unread: Boolean(msg.labelIds?.includes('UNREAD')),
  };
}

function decodeBase64UrlUtf8(data: string): string {
  const padded = data.replace(/-/g, '+').replace(/_/g, '/');
  return Buffer.from(padded, 'base64').toString('utf8');
}

function extractBodyText(payload?: GmailMessagePayload): string {
  if (!payload) return '';
  if (payload.mimeType === 'text/plain' && payload.body?.data) {
    return decodeBase64UrlUtf8(payload.body.data);
  }
  if (Array.isArray(payload.parts)) {
    for (const part of payload.parts) {
      if (part.mimeType === 'text/plain' && part.body?.data) {
        return decodeBase64UrlUtf8(part.body.data);
      }
    }
    for (const part of payload.parts) {
      const nested = extractBodyText(part);
      if (nested) return nested;
    }
  }
  if (payload.mimeType === 'text/html' && payload.body?.data) {
    const html = decodeBase64UrlUtf8(payload.body.data);
    return html
      .replace(/<style[\s\S]*?<\/style>/gi, ' ')
      .replace(/<script[\s\S]*?<\/script>/gi, ' ')
      .replace(/<[^>]+>/g, ' ')
      .replace(/\s+/g, ' ')
      .trim();
  }
  if (payload.body?.data) {
    return decodeBase64UrlUtf8(payload.body.data);
  }
  return '';
}

function decodeBasicEntities(str: string): string {
  return str
    .replace(/&#39;/g, "'")
    .replace(/&quot;/g, '"')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>');
}
