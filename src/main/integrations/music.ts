export type MusicSearchEntity = 'song' | 'album' | 'musicArtist';

export interface AppleMusicCatalogItem {
  kind: string;
  name: string;
  artist: string;
  album: string;
  releaseDate: string;
  durationSec?: number;
  webUrl: string;
  appUri: string;
}

export function toAppleMusicUri(webUrl: string): string {
  const trimmed = webUrl.trim();
  if (/^https?:\/\/music\.apple\.com\//i.test(trimmed)) {
    return trimmed.replace(/^https?:\/\//i, 'music://');
  }
  return trimmed;
}

export class AppleMusicService {
  private readonly fetchImpl: typeof fetch;

  constructor(fetchImpl: typeof fetch = fetch) {
    this.fetchImpl = fetchImpl;
  }

  async searchCatalog(
    query: string,
    entity: MusicSearchEntity = 'song',
    limit = 5,
  ): Promise<AppleMusicCatalogItem[]> {
    const cleanQuery = query.trim();
    if (!cleanQuery) {
      throw new Error('Music search query cannot be empty.');
    }
    const cappedLimit = Math.min(Math.max(Math.round(limit), 1), 15);
    const url = new URL('https://itunes.apple.com/search');
    url.searchParams.set('term', cleanQuery);
    url.searchParams.set('media', 'music');
    url.searchParams.set('entity', entity);
    url.searchParams.set('limit', String(cappedLimit));

    const resp = await this.fetchImpl(url.toString(), {
      signal: AbortSignal.timeout(10_000),
      headers: { 'User-Agent': 'JarvisDesktop/1.0' },
    });
    if (!resp.ok) {
      throw new Error(`iTunes Search API error (${resp.status})`);
    }

    const data = (await resp.json()) as {
      results?: Array<{
        wrapperType?: string;
        kind?: string;
        trackName?: string;
        collectionName?: string;
        artistName?: string;
        releaseDate?: string;
        trackTimeMillis?: number;
        trackViewUrl?: string;
        collectionViewUrl?: string;
        artistLinkUrl?: string;
      }>;
    };

    return (data.results ?? [])
      .map((item) => {
        const webUrl = item.trackViewUrl || item.collectionViewUrl || item.artistLinkUrl || '';
        return {
          kind: item.kind || item.wrapperType || entity,
          name: item.trackName || item.collectionName || item.artistName || '',
          artist: item.artistName || '',
          album: item.collectionName || '',
          releaseDate: item.releaseDate ? item.releaseDate.slice(0, 10) : '',
          durationSec:
            typeof item.trackTimeMillis === 'number'
              ? Math.round(item.trackTimeMillis / 1000)
              : undefined,
          webUrl,
          appUri: toAppleMusicUri(webUrl),
        };
      })
      .filter((r) => Boolean(r.webUrl));
  }
}
