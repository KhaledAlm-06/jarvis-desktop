import * as fs from 'node:fs';
import * as path from 'node:path';
import type { AuditEntry } from '../../shared/types';

export function createBackup(filePath: string, backupsDir: string): string | null {
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved)) {
    return null;
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    return null;
  }
  fs.mkdirSync(backupsDir, { recursive: true });
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const safeBase = path.basename(resolved).replace(/[^a-zA-Z0-9._-]/g, '_');
  const backupPath = path.join(backupsDir, `${stamp}_${safeBase}.bak`);
  fs.copyFileSync(resolved, backupPath);
  return backupPath;
}

export function restoreBackup(backupPath: string, originalPath: string): void {
  const resolvedBackup = path.resolve(backupPath);
  const resolvedOriginal = path.resolve(originalPath);
  if (!fs.existsSync(resolvedBackup)) {
    throw new Error(`Backup file not found: ${resolvedBackup}`);
  }
  fs.mkdirSync(path.dirname(resolvedOriginal), { recursive: true });
  fs.copyFileSync(resolvedBackup, resolvedOriginal);
}

export function appendAuditEntry(auditFile: string, entry: AuditEntry): void {
  fs.mkdirSync(path.dirname(auditFile), { recursive: true });
  fs.appendFileSync(auditFile, JSON.stringify(entry) + '\n', 'utf8');
}

export function readAuditLog(auditFile: string, limit = 100): AuditEntry[] {
  if (!fs.existsSync(auditFile)) {
    return [];
  }
  const raw = fs.readFileSync(auditFile, 'utf8');
  const lines = raw.split(/\r?\n/).filter((line) => line.trim().length > 0);
  const entries: AuditEntry[] = [];
  for (let i = lines.length - 1; i >= 0 && entries.length < limit; i--) {
    try {
      entries.push(JSON.parse(lines[i]) as AuditEntry);
    } catch {
      // Skip malformed line
    }
  }
  return entries;
}
