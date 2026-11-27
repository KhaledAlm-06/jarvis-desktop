export interface CalendarEventSummary {
  id: string;
  summary: string;
  start: string;
  end: string;
  location?: string;
  htmlLink?: string;
}

export class CalendarService {
  private readonly getAccessToken: () => Promise<string>;
  private readonly fetchImpl: typeof fetch;

  constructor(getAccessToken: () => Promise<string>, fetchImpl: typeof fetch = fetch) {
    this.getAccessToken = getAccessToken;
    this.fetchImpl = fetchImpl;
  }

  async listEvents(opts: {
    timeMin?: string;
    timeMax?: string;
    maxResults?: number;
  } = {}): Promise<CalendarEventSummary[]> {
    const token = await this.getAccessToken();
    const now = new Date();
    const weekLater = new Date(now.getTime() + 7 * 24 * 60 * 60 * 1000);

    const url = new URL('https://www.googleapis.com/calendar/v3/calendars/primary/events');
    url.searchParams.set('singleEvents', 'true');
    url.searchParams.set('orderBy', 'startTime');
    url.searchParams.set('timeMin', opts.timeMin || now.toISOString());
    url.searchParams.set('timeMax', opts.timeMax || weekLater.toISOString());
    url.searchParams.set('maxResults', String(Math.min(Math.max(opts.maxResults ?? 15, 1), 50)));

    const resp = await this.fetchImpl(url.toString(), {
      headers: { Authorization: `Bearer ${token}` },
    });
    if (!resp.ok) {
      const txt = await resp.text();
      throw new Error(`Calendar API error (${resp.status}): ${txt.slice(0, 300)}`);
    }

    const data = (await resp.json()) as {
      items?: Array<{
        id: string;
        summary?: string;
        location?: string;
        htmlLink?: string;
        start?: { dateTime?: string; date?: string };
        end?: { dateTime?: string; date?: string };
      }>;
    };

    return (data.items ?? []).map((item) => ({
      id: item.id,
      summary: item.summary || '(Untitled Event)',
      start: item.start?.dateTime || item.start?.date || '',
      end: item.end?.dateTime || item.end?.date || '',
      location: item.location,
      htmlLink: item.htmlLink,
    }));
  }

  async createEvent(opts: {
    summary: string;
    startIso: string;
    endIso: string;
    description?: string;
    location?: string;
    attendees?: string[];
  }): Promise<CalendarEventSummary> {
    const token = await this.getAccessToken();
    const payload = {
      summary: opts.summary,
      start: { dateTime: opts.startIso },
      end: { dateTime: opts.endIso },
      ...(opts.description ? { description: opts.description } : {}),
      ...(opts.location ? { location: opts.location } : {}),
      ...(opts.attendees && opts.attendees.length > 0
        ? { attendees: opts.attendees.map((email) => ({ email })) }
        : {}),
    };

    const resp = await this.fetchImpl(
      'https://www.googleapis.com/calendar/v3/calendars/primary/events',
      {
        method: 'POST',
        headers: {
          Authorization: `Bearer ${token}`,
          'Content-Type': 'application/json',
        },
        body: JSON.stringify(payload),
      },
    );
    if (!resp.ok) {
      const txt = await resp.text();
      throw new Error(`Calendar API error (${resp.status}): ${txt.slice(0, 300)}`);
    }

    const created = (await resp.json()) as {
      id: string;
      summary?: string;
      location?: string;
      htmlLink?: string;
      start?: { dateTime?: string; date?: string };
      end?: { dateTime?: string; date?: string };
    };

    return {
      id: created.id,
      summary: created.summary || opts.summary,
      start: created.start?.dateTime || created.start?.date || opts.startIso,
      end: created.end?.dateTime || created.end?.date || opts.endIso,
      location: created.location,
      htmlLink: created.htmlLink,
    };
  }
}
