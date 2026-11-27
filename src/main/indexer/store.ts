import { DatabaseSync } from 'node:sqlite';
import type { IndexedFile } from '../../shared/types';

export interface FileUpsertRecord {
  path: string;
  name: string;
  dir: string;
  ext: string;
  size: number;
  mtime: number;
  content: string;
}

export interface SearchOptions {
  limit?: number;
  ext?: string;
  dir?: string;
  contentOnly?: boolean;
}

export function buildFtsPrefixQuery(rawQuery: string): string | null {
  const tokens = rawQuery
    .trim()
    .split(/\s+/)
    .map((t) => t.replace(/["'*^():{}\[\]]/g, '').trim())
    .filter((t) => t.length > 0);
  if (tokens.length === 0) return null;
  return tokens.map((t) => `"${t}"*`).join(' AND ');
}

export class IndexStore {
  private readonly db: DatabaseSync;
  private readonly readOnly: boolean;

  constructor(dbPath: string, options: { readOnly?: boolean } = {}) {
    this.readOnly = Boolean(options.readOnly);
    this.db = new DatabaseSync(dbPath);
    this.db.exec('PRAGMA busy_timeout = 4000;');

    if (this.readOnly) {
      this.db.exec('PRAGMA query_only = ON;');
    } else {
      if (dbPath !== ':memory:') {
        this.db.exec('PRAGMA journal_mode = WAL;');
      }
      this.db.exec('PRAGMA synchronous = NORMAL;');
      this.initSchema();
    }
  }

  private initSchema(): void {
    this.db.exec(`
      CREATE TABLE IF NOT EXISTS files (
        path TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        dir TEXT NOT NULL,
        ext TEXT NOT NULL,
        size INTEGER NOT NULL,
        mtime INTEGER NOT NULL,
        has_content INTEGER NOT NULL DEFAULT 0
      );

      CREATE INDEX IF NOT EXISTS idx_files_name_lower ON files(LOWER(name));
      CREATE INDEX IF NOT EXISTS idx_files_mtime ON files(mtime DESC);

      CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
        path,
        name,
        dir,
        content,
        tokenize="unicode61 tokenchars '._-'"
      );

      CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
      );
    `);
  }

  close(): void {
    this.db.close();
  }

  beginTransaction(): void {
    this.db.exec('BEGIN IMMEDIATE;');
  }

  commit(): void {
    this.db.exec('COMMIT;');
  }

  rollback(): void {
    try {
      this.db.exec('ROLLBACK;');
    } catch {
      // Ignore if no active transaction
    }
  }

  getFileSignature(filePath: string): { size: number; mtime: number } | null {
    const stmt = this.db.prepare('SELECT size, mtime FROM files WHERE path = ?');
    const row = stmt.get(filePath) as { size: number; mtime: number } | undefined;
    return row ?? null;
  }

  loadAllSignatures(): Map<string, { size: number; mtime: number }> {
    const map = new Map<string, { size: number; mtime: number }>();
    const stmt = this.db.prepare('SELECT path, size, mtime FROM files');
    for (const row of stmt.iterate() as Iterable<{ path: string; size: number; mtime: number }>) {
      map.set(row.path, { size: row.size, mtime: row.mtime });
    }
    return map;
  }

  upsertFile(record: FileUpsertRecord, useTransaction = true): void {
    if (this.readOnly) throw new Error('Cannot write on read-only IndexStore');
    const hasContent = record.content.length > 0 ? 1 : 0;

    if (useTransaction) this.beginTransaction();
    try {
      this.db.prepare('DELETE FROM files_fts WHERE path = ?').run(record.path);
      this.db
        .prepare('INSERT INTO files_fts (path, name, dir, content) VALUES (?, ?, ?, ?)')
        .run(record.path, record.name, record.dir, record.content);
      this.db
        .prepare(
          `INSERT INTO files (path, name, dir, ext, size, mtime, has_content)
           VALUES (?, ?, ?, ?, ?, ?, ?)
           ON CONFLICT(path) DO UPDATE SET
             name = excluded.name,
             dir = excluded.dir,
             ext = excluded.ext,
             size = excluded.size,
             mtime = excluded.mtime,
             has_content = excluded.has_content`,
        )
        .run(
          record.path,
          record.name,
          record.dir,
          record.ext,
          record.size,
          record.mtime,
          hasContent,
        );
      if (useTransaction) this.commit();
    } catch (err) {
      if (useTransaction) this.rollback();
      throw err;
    }
  }

  removeFile(filePath: string, useTransaction = true): void {
    if (this.readOnly) throw new Error('Cannot write on read-only IndexStore');
    if (useTransaction) this.beginTransaction();
    try {
      this.db.prepare('DELETE FROM files_fts WHERE path = ?').run(filePath);
      this.db.prepare('DELETE FROM files WHERE path = ?').run(filePath);
      if (useTransaction) this.commit();
    } catch (err) {
      if (useTransaction) this.rollback();
      throw err;
    }
  }

  removeUnderPrefix(dirPrefix: string): void {
    if (this.readOnly) throw new Error('Cannot write on read-only IndexStore');
    const normalized = dirPrefix.endsWith('\\') || dirPrefix.endsWith('/')
      ? dirPrefix
      : `${dirPrefix}${dirPrefix.includes('\\') ? '\\' : '/'}`;
    const likePattern = `${normalized}%`;
    this.beginTransaction();
    try {
      this.db.prepare('DELETE FROM files_fts WHERE path LIKE ? OR path = ?').run(likePattern, dirPrefix);
      this.db.prepare('DELETE FROM files WHERE path LIKE ? OR path = ?').run(likePattern, dirPrefix);
      this.commit();
    } catch (err) {
      this.rollback();
      throw err;
    }
  }

  pruneMissing(seenPaths: Set<string>, roots: string[]): number {
    if (this.readOnly) throw new Error('Cannot write on read-only IndexStore');
    const normalizedRoots = roots.map((r) => r.toLowerCase());
    const allRows = this.db.prepare('SELECT path FROM files').all() as Array<{ path: string }>;
    const toRemove: string[] = [];

    for (const row of allRows) {
      if (seenPaths.has(row.path)) continue;
      const lower = row.path.toLowerCase();
      const underCurrentRoot = normalizedRoots.some((root) => lower === root || lower.startsWith(root));
      if (underCurrentRoot || normalizedRoots.length > 0) {
        toRemove.push(row.path);
      }
    }

    if (toRemove.length === 0) return 0;

    this.beginTransaction();
    try {
      const delFts = this.db.prepare('DELETE FROM files_fts WHERE path = ?');
      const delFile = this.db.prepare('DELETE FROM files WHERE path = ?');
      for (const p of toRemove) {
        delFts.run(p);
        delFile.run(p);
      }
      this.commit();
    } catch (err) {
      this.rollback();
      throw err;
    }
    return toRemove.length;
  }

  getStats(): { totalFiles: number; indexedContentFiles: number } {
    try {
      const row = this.db
        .prepare(
          'SELECT COUNT(*) AS totalFiles, COALESCE(SUM(has_content), 0) AS indexedContentFiles FROM files',
        )
        .get() as { totalFiles: number; indexedContentFiles: number } | undefined;
      return {
        totalFiles: Number(row?.totalFiles ?? 0),
        indexedContentFiles: Number(row?.indexedContentFiles ?? 0),
      };
    } catch {
      return { totalFiles: 0, indexedContentFiles: 0 };
    }
  }

  search(rawQuery: string, options: SearchOptions = {}): IndexedFile[] {
    const limit = Math.min(Math.max(options.limit ?? 20, 1), 100);
    const trimmed = rawQuery.trim();
    if (!trimmed) {
      return this.listRecent(limit, options);
    }

    const extFilter = options.ext
      ? (options.ext.startsWith('.') ? options.ext : `.${options.ext}`).toLowerCase()
      : undefined;
    const dirFilter = options.dir ? options.dir.toLowerCase() : undefined;

    const results: IndexedFile[] = [];
    const seen = new Set<string>();

    const ftsQuery = buildFtsPrefixQuery(trimmed);
    if (ftsQuery) {
      try {
        const clauses: string[] = ['files_fts MATCH ?'];
        const params: Array<string | number> = [ftsQuery];

        if (extFilter) {
          clauses.push('LOWER(f.ext) = ?');
          params.push(extFilter);
        }
        if (dirFilter) {
          clauses.push('LOWER(f.dir) LIKE ?');
          params.push(`${dirFilter}%`);
        }
        if (options.contentOnly) {
          clauses.push('f.has_content = 1');
        }
        params.push(limit);

        const sql = `
          SELECT
            f.path,
            f.name,
            f.dir,
            f.ext,
            f.size,
            f.mtime,
            f.has_content,
            snippet(files_fts, 3, '«', '»', '…', 18) AS snippet,
            bm25(files_fts, 1.0, 10.0, 2.0, 3.0) AS score
          FROM files_fts
          JOIN files f ON f.path = files_fts.path
          WHERE ${clauses.join(' AND ')}
          ORDER BY score ASC, f.mtime DESC
          LIMIT ?
        `;
        const rows = this.db.prepare(sql).all(...params) as Array<{
          path: string;
          name: string;
          dir: string;
          ext: string;
          size: number;
          mtime: number;
          has_content: number;
          snippet: string | null;
          score: number;
        }>;

        for (const r of rows) {
          seen.add(r.path);
          results.push({
            path: r.path,
            name: r.name,
            dir: r.dir,
            ext: r.ext,
            size: r.size,
            mtime: r.mtime,
            hasContent: Boolean(r.has_content),
            snippet: r.snippet && r.snippet.trim().length > 0 ? r.snippet : undefined,
            score: r.score,
          });
        }
      } catch {
        // Fall through to substring LIKE fallback
      }
    }

    if (results.length < limit && !options.contentOnly) {
      const remaining = limit - results.length;
      const tokens = trimmed.toLowerCase().split(/\s+/).filter(Boolean);
      if (tokens.length > 0) {
        const likeClauses: string[] = [];
        const params: Array<string | number> = [];
        for (const tok of tokens) {
          likeClauses.push('(LOWER(name) LIKE ? OR LOWER(path) LIKE ?)');
          params.push(`%${tok}%`, `%${tok}%`);
        }
        if (extFilter) {
          likeClauses.push('LOWER(ext) = ?');
          params.push(extFilter);
        }
        if (dirFilter) {
          likeClauses.push('LOWER(dir) LIKE ?');
          params.push(`${dirFilter}%`);
        }
        params.push(remaining * 2);

        const rows = this.db
          .prepare(
            `SELECT path, name, dir, ext, size, mtime, has_content
             FROM files
             WHERE ${likeClauses.join(' AND ')}
             ORDER BY mtime DESC
             LIMIT ?`,
          )
          .all(...params) as Array<{
          path: string;
          name: string;
          dir: string;
          ext: string;
          size: number;
          mtime: number;
          has_content: number;
        }>;

        for (const r of rows) {
          if (seen.has(r.path)) continue;
          seen.add(r.path);
          results.push({
            path: r.path,
            name: r.name,
            dir: r.dir,
            ext: r.ext,
            size: r.size,
            mtime: r.mtime,
            hasContent: Boolean(r.has_content),
          });
          if (results.length >= limit) break;
        }
      }
    }

    return results;
  }

  private listRecent(limit: number, options: SearchOptions): IndexedFile[] {
    const clauses: string[] = ['1=1'];
    const params: Array<string | number> = [];
    if (options.ext) {
      const ext = (options.ext.startsWith('.') ? options.ext : `.${options.ext}`).toLowerCase();
      clauses.push('LOWER(ext) = ?');
      params.push(ext);
    }
    if (options.dir) {
      clauses.push('LOWER(dir) LIKE ?');
      params.push(`${options.dir.toLowerCase()}%`);
    }
    params.push(limit);

    const rows = this.db
      .prepare(
        `SELECT path, name, dir, ext, size, mtime, has_content
         FROM files
         WHERE ${clauses.join(' AND ')}
         ORDER BY mtime DESC
         LIMIT ?`,
      )
      .all(...params) as Array<{
      path: string;
      name: string;
      dir: string;
      ext: string;
      size: number;
      mtime: number;
      has_content: number;
    }>;

    return rows.map((r) => ({
      path: r.path,
      name: r.name,
      dir: r.dir,
      ext: r.ext,
      size: r.size,
      mtime: r.mtime,
      hasContent: Boolean(r.has_content),
    }));
  }
}
