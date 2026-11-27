import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import { createRequire } from 'node:module';
import * as os from 'node:os';
import * as path from 'node:path';
import test from 'node:test';

const require = createRequire(import.meta.url);
const { createUnifiedDiff } = require('../dist/test-lib/tools/diff.js');
const { PermissionGate } = require('../dist/test-lib/tools/gate.js');
const { ToolRegistry } = require('../dist/test-lib/tools/registry.js');
const { readAuditLog, restoreBackup } = require('../dist/test-lib/storage/backups.js');

test('createUnifiedDiff highlights additions and deletions', () => {
  const diff = createUnifiedDiff('line1\nold line\nline3', 'line1\nnew line\nline3', 'demo.txt');
  assert.match(diff, /-old line/);
  assert.match(diff, /\+new line/);
});

test('Read-only tools run freely while mutating tools require PermissionGate approval and create backups', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-tools-'));
  try {
    const backupsDir = path.join(tmpDir, 'backups');
    const auditFile = path.join(tmpDir, 'audit.jsonl');
    const targetFile = path.join(tmpDir, 'notes.txt');
    fs.writeFileSync(targetFile, 'Hello World\nLine Two\n', 'utf8');

    let nextApprove = true;
    const requestedTools = [];

    const gate = new PermissionGate((req) => {
      requestedTools.push(req);
      setImmediate(() => {
        gate.resolveApproval({
          id: req.id,
          approved: nextApprove,
          reason: nextApprove ? undefined : 'Denied in test',
        });
      });
    });

    const changed = [];
    const registry = new ToolRegistry({
      indexer: {
        search: () => [],
        notifyFileChanged: (p) => changed.push(p),
        notifyFileRemoved: () => {},
      },
      shell: {
        openPath: async () => '',
        showItemInFolder: () => {},
        trashItem: async () => {},
        readClipboard: () => 'clip-text',
      },
      gate,
      backupsDir,
      auditFile,
    });

    // 1. Read-only tools do NOT invoke PermissionGate
    const listRes = await registry.execute('list_directory', { dirPath: tmpDir });
    assert.equal(listRes.ok, true);
    const readRes = await registry.execute('read_file', { filePath: targetFile });
    assert.equal(readRes.ok, true);
    assert.match(String(readRes.content), /Hello World/);
    const grepRes = await registry.execute('search_in_files', { dirPath: tmpDir, pattern: 'Line Two' });
    assert.equal(grepRes.ok, true);
    assert.equal(grepRes.matchCount, 1);
    assert.equal(requestedTools.length, 0);

    // 2. Rejected edit leaves file untouched
    nextApprove = false;
    const rejectedEdit = await registry.execute('edit_file', {
      filePath: targetFile,
      oldText: 'Hello World',
      newText: 'Goodbye World',
    });
    assert.equal(rejectedEdit.ok, false);
    assert.equal(rejectedEdit.rejected, true);
    assert.equal(fs.readFileSync(targetFile, 'utf8'), 'Hello World\nLine Two\n');
    assert.equal(requestedTools.length, 1);

    // 3. Approved edit creates backup, updates file, notifies indexer, logs audit
    nextApprove = true;
    const approvedEdit = await registry.execute('edit_file', {
      filePath: targetFile,
      oldText: 'Hello World',
      newText: 'Hello Jarvis',
    });
    assert.equal(approvedEdit.ok, true);
    assert.equal(fs.readFileSync(targetFile, 'utf8'), 'Hello Jarvis\nLine Two\n');
    assert.ok(approvedEdit.backupPath);
    assert.ok(changed.includes(targetFile));

    // 4. Audit log records both events & restoreBackup restores original content
    const audit = readAuditLog(auditFile, 10);
    assert.equal(audit.length, 2);
    assert.equal(audit[0].status, 'approved');
    assert.equal(audit[1].status, 'rejected');

    restoreBackup(String(approvedEdit.backupPath), targetFile);
    assert.equal(fs.readFileSync(targetFile, 'utf8'), 'Hello World\nLine Two\n');
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
