import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import { createRequire } from 'node:module';
import * as os from 'node:os';
import * as path from 'node:path';
import test from 'node:test';

const require = createRequire(import.meta.url);
const { IndexStore } = require('../dist/test-lib/indexer/store.js');
const { scanRootsIntoStore } = require('../dist/test-lib/indexer/scanner.js');

test('SQLite FTS5 indexer scans files, excludes node_modules/.env content, and supports filename + content search', () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-idx-'));
  const scanRoot = path.join(tmpDir, 'workspace');
  try {
    const docsDir = path.join(scanRoot, 'docs');
    const nmDir = path.join(scanRoot, 'node_modules', 'pkg');
    const gitDir = path.join(scanRoot, '.git');
    fs.mkdirSync(docsDir, { recursive: true });
    fs.mkdirSync(nmDir, { recursive: true });
    fs.mkdirSync(gitDir, { recursive: true });

    const notePath = path.join(docsDir, 'quarterly_roadmap.md');
    fs.writeFileSync(
      notePath,
      '# Q4 Roadmap\nLaunch arc reactor calibration and telemetry dashboard.\n',
      'utf8',
    );

    const invoicePath = path.join(docsDir, 'invoice_2026_09.txt');
    fs.writeFileSync(invoicePath, 'Vendor: Stark Industries\nAmount: $4200\n', 'utf8');

    const envPath = path.join(scanRoot, '.env');
    fs.writeFileSync(envPath, 'SUPER_SECRET_PASSWORD=do_not_index_this\n', 'utf8');

    fs.writeFileSync(path.join(nmDir, 'ignored.js'), 'const telemetry = 1;\n', 'utf8');
    fs.writeFileSync(path.join(gitDir, 'HEAD'), 'ref: refs/heads/main\n', 'utf8');

    const dbPath = path.join(tmpDir, 'index.sqlite');
    const store = new IndexStore(dbPath);

    const scan1 = scanRootsIntoStore([scanRoot], store);
    assert.equal(scan1.totalSeen, 3);
    assert.equal(scan1.updated, 3);

    // Second scan should skip unchanged files (updated === 0)
    const scan2 = scanRootsIntoStore([scanRoot], store);
    assert.equal(scan2.updated, 0);

    // Search by content keyword
    const byContent = store.search('telemetry');
    assert.equal(byContent.length, 1);
    assert.equal(byContent[0].path, notePath);
    assert.ok(byContent[0].snippet?.includes('telemetry'));

    // Search by partial filename substring fallback
    const byPartial = store.search('voice_2026');
    assert.equal(byPartial.length, 1);
    assert.equal(byPartial[0].path, invoicePath);

    // Sensitive .env content must NOT be indexed
    const secretHit = store.search('do_not_index_this');
    assert.equal(secretHit.length, 0);

    // Ignored directories must not appear
    const ignoredHit = store.search('ignored.js');
    assert.equal(ignoredHit.length, 0);

    // Removing file updates stats
    fs.unlinkSync(invoicePath);
    const scan3 = scanRootsIntoStore([scanRoot], store);
    assert.equal(scan3.pruned, 1);
    assert.equal(store.getStats().totalFiles, 2);

    store.close();
  } finally {
    try {
      fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    } catch {
      // Windows SQLite WAL handle release may lag briefly
    }
  }
});
