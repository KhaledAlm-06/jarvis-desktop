import * as fs from 'node:fs';
import * as path from 'node:path';
import type { FileUpsertRecord, IndexStore } from './store';

export const MAX_CONTENT_BYTES = 64 * 1024;

export const EXCLUDED_DIR_NAMES = new Set([
  'node_modules',
  '.git',
  '.hg',
  '.svn',
  '$recycle.bin',
  'system volume information',
  'appdata',
  'windows',
  'program files',
  'program files (x86)',
  'programdata',
  'venv',
  '.venv',
  '__pycache__',
  'dist',
  'build',
  '.next',
  '.nuxt',
  '.cache',
  'target',
  'bin',
  'obj',
  '.idea',
  '.vscode',
  '.gradle',
  'coverage',
  'tmp',
  'temp',
]);

export const TEXT_EXTENSIONS = new Set([
  '.txt',
  '.md',
  '.markdown',
  '.json',
  '.yaml',
  '.yml',
  '.toml',
  '.ini',
  '.cfg',
  '.conf',
  '.csv',
  '.tsv',
  '.xml',
  '.html',
  '.htm',
  '.css',
  '.scss',
  '.js',
  '.jsx',
  '.ts',
  '.tsx',
  '.mjs',
  '.cjs',
  '.py',
  '.java',
  '.c',
  '.cpp',
  '.h',
  '.hpp',
  '.cs',
  '.go',
  '.rs',
  '.rb',
  '.php',
  '.sh',
  '.ps1',
  '.bat',
  '.cmd',
  '.sql',
  '.log',
  '.tex',
  '.org',
  '.rst',
]);

const SENSITIVE_EXTS = new Set(['.pem', '.key', '.p12', '.pfx']);
const SENSITIVE_NAMES = new Set(['id_rsa', 'id_ed25519', 'credentials.json']);

export function isExcludedDirName(name: string): boolean {
  const lower = name.toLowerCase();
  return EXCLUDED_DIR_NAMES.has(lower);
}

export function isPathInExcludedDir(targetPath: string): boolean {
  const parts = path.resolve(targetPath).split(path.sep);
  return parts.some((p) => isExcludedDirName(p));
}

export function isSensitiveContentFile(fileName: string): boolean {
  const lower = fileName.toLowerCase();
  if (lower === '.env' || lower.startsWith('.env.')) return true;
  if (SENSITIVE_NAMES.has(lower)) return true;
  if (lower.includes('secret') || lower.includes('token')) return true;
  const ext = path.extname(lower);
  if (SENSITIVE_EXTS.has(ext)) return true;
  return false;
}

export function shouldIndexContent(fileName: string, size: number): boolean {
  if (size <= 0 || size > 5 * 1024 * 1024) return false;
  if (isSensitiveContentFile(fileName)) return false;
  const ext = path.extname(fileName).toLowerCase();
  return TEXT_EXTENSIONS.has(ext);
}

export function readContentPreview(filePath: string, size: number): string {
  const toRead = Math.min(size, MAX_CONTENT_BYTES);
  if (toRead <= 0) return '';
  let fd: number | undefined;
  try {
    fd = fs.openSync(filePath, 'r');
    const buf = Buffer.allocUnsafe(toRead);
    const bytesRead = fs.readSync(fd, buf, 0, toRead, 0);
    const slice = buf.subarray(0, bytesRead);
    if (slice.includes(0)) {
      return '';
    }
    return slice.toString('utf8');
  } catch {
    return '';
  } finally {
    if (fd !== undefined) {
      try {
        fs.closeSync(fd);
      } catch {
        // Ignore close error
      }
    }
  }
}

export function buildFileRecord(filePath: string): FileUpsertRecord | null {
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) return null;
    const name = path.basename(filePath);
    const dir = path.dirname(filePath);
    const ext = path.extname(name).toLowerCase();
    const mtime = Math.floor(stat.mtimeMs);
    const content = shouldIndexContent(name, stat.size) ? readContentPreview(filePath, stat.size) : '';
    return {
      path: filePath,
      name,
      dir,
      ext,
      size: stat.size,
      mtime,
      content,
    };
  } catch {
    return null;
  }
}

export interface ScanProgressCallback {
  (info: { currentFolder: string; totalSeen: number }): void;
}

export function scanRootsIntoStore(
  roots: string[],
  store: IndexStore,
  onProgress?: ScanProgressCallback,
  shouldCancel?: () => boolean,
): { totalSeen: number; updated: number; pruned: number } {
  const existing = store.loadAllSignatures();
  const seenPaths = new Set<string>();
  let totalSeen = 0;
  let updated = 0;
  let batchCount = 0;

  store.beginTransaction();
  try {
    for (const rawRoot of roots) {
      if (shouldCancel?.()) break;
      const root = path.resolve(rawRoot);
      if (!fs.existsSync(root)) continue;

      const stack: string[] = [root];
      while (stack.length > 0) {
        if (shouldCancel?.()) break;
        const currentDir = stack.pop()!;
        let entries: fs.Dirent[];
        try {
          entries = fs.readdirSync(currentDir, { withFileTypes: true });
        } catch {
          continue;
        }

        for (const entry of entries) {
          if (shouldCancel?.()) break;
          const fullPath = path.join(currentDir, entry.name);

          if (entry.isSymbolicLink()) continue;

          if (entry.isDirectory()) {
            if (!isExcludedDirName(entry.name)) {
              stack.push(fullPath);
            }
            continue;
          }

          if (!entry.isFile()) continue;

          seenPaths.add(fullPath);
          totalSeen++;

          let stat: fs.Stats;
          try {
            stat = fs.statSync(fullPath);
          } catch {
            continue;
          }

          const mtime = Math.floor(stat.mtimeMs);
          const prev = existing.get(fullPath);
          if (prev && prev.size === stat.size && prev.mtime === mtime) {
            if (totalSeen % 250 === 0) {
              onProgress?.({ currentFolder: currentDir, totalSeen });
            }
            continue;
          }

          const name = entry.name;
          const ext = path.extname(name).toLowerCase();
          const content = shouldIndexContent(name, stat.size)
            ? readContentPreview(fullPath, stat.size)
            : '';

          store.upsertFile(
            {
              path: fullPath,
              name,
              dir: currentDir,
              ext,
              size: stat.size,
              mtime,
              content,
            },
            false,
          );
          updated++;
          batchCount++;

          if (batchCount >= 200) {
            store.commit();
            store.beginTransaction();
            batchCount = 0;
            onProgress?.({ currentFolder: currentDir, totalSeen });
          }
        }
      }
    }
    store.commit();
  } catch (err) {
    store.rollback();
    throw err;
  }

  let pruned = 0;
  if (!shouldCancel?.()) {
    pruned = store.pruneMissing(seenPaths, roots);
  }

  return { totalSeen, updated, pruned };
}
