import * as fs from 'node:fs';
import { parentPort, workerData } from 'node:worker_threads';
import type { IndexStatus } from '../../shared/types';
import { buildFileRecord, isPathInExcludedDir, scanRootsIntoStore } from './scanner';
import { IndexStore } from './store';

type WorkerCommand =
  | { type: 'scan'; roots: string[] }
  | { type: 'upsert'; filePath: string }
  | { type: 'remove'; targetPath: string }
  | { type: 'stop' };

interface WorkerInitData {
  dbPath: string;
}

const init = workerData as WorkerInitData;
const store = new IndexStore(init.dbPath);
let cancelled = false;

function emitStatus(partial: Omit<IndexStatus, 'totalFiles' | 'indexedContentFiles'>): void {
  const stats = store.getStats();
  parentPort?.postMessage({
    type: 'status',
    status: {
      ...partial,
      totalFiles: stats.totalFiles,
      indexedContentFiles: stats.indexedContentFiles,
    } satisfies IndexStatus,
  });
}

parentPort?.on('message', (msg: WorkerCommand) => {
  if (msg.type === 'stop') {
    cancelled = true;
    store.close();
    process.exit(0);
  }

  if (msg.type === 'scan') {
    cancelled = false;
    try {
      emitStatus({
        state: 'indexing',
        lastIndexedAt: null,
        currentFolder: msg.roots[0] ?? '',
      });

      scanRootsIntoStore(
        msg.roots,
        store,
        ({ currentFolder }) => {
          emitStatus({
            state: 'indexing',
            lastIndexedAt: null,
            currentFolder,
          });
        },
        () => cancelled,
      );

      emitStatus({
        state: 'watching',
        lastIndexedAt: Date.now(),
      });
    } catch (err) {
      emitStatus({
        state: 'error',
        lastIndexedAt: null,
        error: err instanceof Error ? err.message : String(err),
      });
    }
    return;
  }

  if (msg.type === 'upsert') {
    try {
      if (isPathInExcludedDir(msg.filePath)) return;
      if (!fs.existsSync(msg.filePath)) {
        store.removeFile(msg.filePath);
      } else {
        const rec = buildFileRecord(msg.filePath);
        if (rec) {
          store.upsertFile(rec);
        }
      }
      emitStatus({
        state: 'watching',
        lastIndexedAt: Date.now(),
      });
    } catch {
      // Ignore transient lock errors on newly created files
    }
    return;
  }

  if (msg.type === 'remove') {
    try {
      store.removeUnderPrefix(msg.targetPath);
      emitStatus({
        state: 'watching',
        lastIndexedAt: Date.now(),
      });
    } catch {
      // Ignore
    }
  }
});
