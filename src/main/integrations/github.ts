export interface GitHubRepoSummary {
  fullName: string;
  private: boolean;
  description: string;
  language: string;
  stars: number;
  openIssues: number;
  updatedAt: string;
  url: string;
}

export interface GitHubIssueSummary {
  number: number;
  repo: string;
  title: string;
  state: string;
  isPullRequest: boolean;
  author: string;
  updatedAt: string;
  url: string;
  bodyPreview: string;
}

export interface GitHubNotificationSummary {
  id: string;
  repo: string;
  reason: string;
  type: string;
  title: string;
  unread: boolean;
  updatedAt: string;
}

export interface GitHubCommitSummary {
  sha: string;
  message: string;
  author: string;
  date: string;
  url: string;
}

function parseRepoSlug(repo: string): { owner: string; name: string } {
  const parts = repo.trim().split('/').filter(Boolean);
  if (parts.length !== 2) {
    throw new Error(`Invalid repository format "${repo}". Expected "owner/repo".`);
  }
  return { owner: parts[0], name: parts[1] };
}

function wrapUntrustedGithubText(text: string | null | undefined, maxChars = 1500): string {
  const raw = (text ?? '').trim();
  if (!raw) return '';
  const capped = raw.length > maxChars ? raw.slice(0, maxChars) + '…' : raw;
  return `--- BEGIN UNTRUSTED GITHUB TEXT ---\n${capped}\n--- END UNTRUSTED GITHUB TEXT ---`;
}

export class GitHubService {
  private readonly getToken: () => string | undefined;
  private readonly fetchImpl: typeof fetch;

  constructor(getToken: () => string | undefined, fetchImpl: typeof fetch = fetch) {
    this.getToken = getToken;
    this.fetchImpl = fetchImpl;
  }

  async verifyToken(candidateToken?: string): Promise<{ ok: boolean; username?: string; error?: string }> {
    const token = candidateToken?.trim() || this.getToken();
    if (!token) {
      return { ok: false, error: 'Please enter a GitHub Personal Access Token first.' };
    }
    try {
      const user = (await this.ghFetch('/user', token)) as { login?: string };
      return { ok: true, username: user.login || 'authenticated' };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  async listRepos(limit = 15): Promise<GitHubRepoSummary[]> {
    const token = this.requireToken();
    const perPage = Math.min(Math.max(Math.round(limit), 1), 30);
    const data = (await this.ghFetch(
      `/user/repos?sort=updated&per_page=${perPage}`,
      token,
    )) as Array<{
      full_name: string;
      private: boolean;
      description?: string | null;
      language?: string | null;
      stargazers_count?: number;
      open_issues_count?: number;
      updated_at?: string;
      html_url: string;
    }>;

    return data.map((r) => ({
      fullName: r.full_name,
      private: Boolean(r.private),
      description: r.description ?? '',
      language: r.language ?? '',
      stars: r.stargazers_count ?? 0,
      openIssues: r.open_issues_count ?? 0,
      updatedAt: r.updated_at ?? '',
      url: r.html_url,
    }));
  }

  async listIssuesOrPrs(opts: {
    repo?: string;
    state?: 'open' | 'closed' | 'all';
    type?: 'issue' | 'pr' | 'all';
    limit?: number;
  } = {}): Promise<GitHubIssueSummary[]> {
    const token = this.requireToken();
    const state = opts.state ?? 'open';
    const type = opts.type ?? 'all';
    const perPage = Math.min(Math.max(Math.round(opts.limit ?? 15), 1), 30);

    let endpoint: string;
    if (opts.repo?.trim()) {
      const { owner, name } = parseRepoSlug(opts.repo);
      endpoint = `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}/issues?state=${encodeURIComponent(state)}&per_page=${perPage}`;
    } else {
      endpoint = `/issues?filter=assigned&state=${encodeURIComponent(state)}&per_page=${perPage}`;
    }

    const items = (await this.ghFetch(endpoint, token)) as Array<{
      number: number;
      title: string;
      state: string;
      body?: string | null;
      html_url: string;
      updated_at?: string;
      user?: { login?: string };
      repository?: { full_name?: string };
      pull_request?: unknown;
    }>;

    return items
      .filter((item) => {
        const isPr = Boolean(item.pull_request);
        if (type === 'pr') return isPr;
        if (type === 'issue') return !isPr;
        return true;
      })
      .map((item) => ({
        number: item.number,
        repo: opts.repo?.trim() || item.repository?.full_name || '',
        title: item.title,
        state: item.state,
        isPullRequest: Boolean(item.pull_request),
        author: item.user?.login ?? '',
        updatedAt: item.updated_at ?? '',
        url: item.html_url,
        bodyPreview: wrapUntrustedGithubText(item.body),
      }));
  }

  async listNotifications(all = false, limit = 15): Promise<GitHubNotificationSummary[]> {
    const token = this.requireToken();
    const perPage = Math.min(Math.max(Math.round(limit), 1), 30);
    const items = (await this.ghFetch(
      `/notifications?all=${all ? 'true' : 'false'}&per_page=${perPage}`,
      token,
    )) as Array<{
      id: string;
      reason: string;
      unread: boolean;
      updated_at: string;
      repository?: { full_name?: string };
      subject?: { title?: string; type?: string };
    }>;

    return items.map((n) => ({
      id: n.id,
      repo: n.repository?.full_name ?? '',
      reason: n.reason,
      type: n.subject?.type ?? '',
      title: n.subject?.title ?? '',
      unread: Boolean(n.unread),
      updatedAt: n.updated_at,
    }));
  }

  async listCommits(repo: string, limit = 10): Promise<GitHubCommitSummary[]> {
    const token = this.requireToken();
    const { owner, name } = parseRepoSlug(repo);
    const perPage = Math.min(Math.max(Math.round(limit), 1), 30);
    const commits = (await this.ghFetch(
      `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}/commits?per_page=${perPage}`,
      token,
    )) as Array<{
      sha: string;
      html_url: string;
      commit?: {
        message?: string;
        author?: { name?: string; date?: string };
      };
    }>;

    return commits.map((c) => ({
      sha: c.sha.slice(0, 7),
      message: (c.commit?.message ?? '').split(/\r?\n/)[0],
      author: c.commit?.author?.name ?? '',
      date: c.commit?.author?.date ?? '',
      url: c.html_url,
    }));
  }

  async createIssue(opts: {
    repo: string;
    title: string;
    body?: string;
    labels?: string[];
  }): Promise<{ number: number; url: string; title: string }> {
    const token = this.requireToken();
    const { owner, name } = parseRepoSlug(opts.repo);
    const created = (await this.ghFetch(
      `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}/issues`,
      token,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          title: opts.title,
          ...(opts.body ? { body: opts.body } : {}),
          ...(opts.labels && opts.labels.length > 0 ? { labels: opts.labels } : {}),
        }),
      },
    )) as { number: number; html_url: string; title: string };

    return { number: created.number, url: created.html_url, title: created.title };
  }

  async commentOnIssue(opts: {
    repo: string;
    issueNumber: number;
    body: string;
  }): Promise<{ id: number; url: string }> {
    const token = this.requireToken();
    const { owner, name } = parseRepoSlug(opts.repo);
    const created = (await this.ghFetch(
      `/repos/${encodeURIComponent(owner)}/${encodeURIComponent(name)}/issues/${Math.round(opts.issueNumber)}/comments`,
      token,
      {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ body: opts.body }),
      },
    )) as { id: number; html_url: string };

    return { id: created.id, url: created.html_url };
  }

  private requireToken(): string {
    const token = this.getToken();
    if (!token) {
      throw new Error('GitHub token not configured. Open Settings → GitHub Personal Access Token.');
    }
    return token;
  }

  private async ghFetch(pathAndQuery: string, token: string, init: RequestInit = {}): Promise<unknown> {
    const resp = await this.fetchImpl(`https://api.github.com${pathAndQuery}`, {
      ...init,
      headers: {
        ...(init.headers as Record<string, string> | undefined),
        Accept: 'application/vnd.github+json',
        Authorization: `Bearer ${token}`,
        'X-GitHub-Api-Version': '2022-11-28',
        'User-Agent': 'JarvisDesktop/1.0',
      },
    });
    if (!resp.ok) {
      const txt = await resp.text();
      throw new Error(`GitHub API error (${resp.status}): ${txt.slice(0, 300)}`);
    }
    return resp.json();
  }
}
