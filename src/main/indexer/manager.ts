import { EventEmitter } from 'node:events';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { Worker } from 'node:worker_threads';
import type { IndexedFile, IndexStatus } from '../../shared/types';
import { isPathInExcludedDir } from './scanner';
import { IndexStore, type SearchOptions } from './store';

export class IndexManager extends EventEmitter {
  private readonly dbPath: string;
  private readonly workerScriptPath: string;
  private worker: Worker | null = null;
  private readStore: IndexStore | null = null;
  private watchers: fs.FSWatcher[] = [];
  private debounceTimers = new Map<string, NodeJS.Timeout>();
  private roots: string[] = [];
  private status: IndexStatus = {
    state: 'idle',
    totalFiles: 0,
    indexedContentFiles: 0,
    lastIndexedAt: null,
  };

  constructor(dataDir: string, workerScriptPath: string) {
    super();
    fs.mkdirSync(dataDir, { recursive: true });
    this.dbPath = path.join(dataDir, 'jarvis-index.sqlite');
    this.workerScriptPath = workerScriptPath;

    // Ensure schema exists before opening read-only handle
    const bootstrap = new IndexStore(this.dbPath);
    const stats = bootstrap.getStats();
    bootstrap.close();

    this.status.totalFiles = stats.totalFiles;
    this.status.indexedContentFiles = stats.indexedContentFiles;
    this.readStore = new IndexStore(this.dbPath, { readOnly: true });
  }

  start(roots: string[]): void {
    this.roots = [...roots];
    this.spawnWorker();
    this.worker?.postMessage({ type: 'scan', roots: this.roots });
    this.resetWatchers();
  }

  reindex(roots?: string[]): void {
    if (roots) {
      this.roots = [...roots];
      this.resetWatchers();
    }
    if (!this.worker) {
      this.spawnWorker();
    }
    this.worker?.postMessage({ type: 'scan', roots: this.roots });
  }

  notifyFileChanged(filePath: string): void {
    const resolved = path.resolve(filePath);
    if (isPathInExcludedDir(resolved)) return;
    if (fs.existsSync(resolved)) {
      this.worker?.postMessage({ type: 'upsert', filePath: resolved });
    } else {
      this.worker?.postMessage({ type: 'remove', targetPath: resolved });
    }
  }

  notifyFileRemoved(targetPath: string): void {
    this.worker?.postMessage({ type: 'remove', targetPath: path.resolve(targetPath) });
  }

  search(query: string, options?: SearchOptions): IndexedFile[] {
    if (!this.readStore) return [];
    return this.readStore.search(query, options);
  }

  getStatus(): IndexStatus {
    return { ...this.status };
  }

  async stop(): Promise<void> {
    for (const timer of this.debounceTimers.values()) {
      clearTimeout(timer);
    }
    this.debounceTimers.clear();
    for (const watcher of this.watchers) {
      try {
        watcher.close();
      } catch {
        // Ignore
      }
    }
    this.watchers = [];
    if (this.worker) {
      this.worker.postMessage({ type: 'stop' });
      await this.worker.terminate();
      this.worker = null;
    }
    this.readStore?.close();
    this.readStore = null;
  }

  private spawnWorker(): void {
    if (this.worker) return;
    const worker = new Worker(this.workerScriptPath, {
      workerData: { dbPath: this.dbPath },
    });

    worker.on('message', (msg: { type: string; status?: IndexStatus }) => {
      if (msg.type === 'status' && msg.status) {
        this.status = msg.status;
        this.emit('status', this.status);
      }
    });

    worker.on('error', (err) => {
      this.status = {
        ...this.status,
        state: 'error',
        error: err.message,
      };
      this.emit('status', this.status);
    });

    worker.on('exit', () => {
      if (this.worker === worker) {
        this.worker = null;
      }
    });

    this.worker = worker;
  }

  private resetWatchers(): void {
    for (const watcher of this.watchers) {
      try {
        watcher.close();
      } catch {
        // Ignore
      }
    }
    this.watchers = [];

    for (const rawRoot of this.roots) {
      const root = path.resolve(rawRoot);
      if (!fs.existsSync(root)) continue;
      try {
        const watcher = fs.watch(root, { recursive: true }, (_eventType, filename) => {
          if (!filename) return;
          const fullPath = path.join(root, filename.toString());
          if (isPathInExcludedDir(fullPath)) return;

          const existingTimer = this.debounceTimers.get(fullPath);
          if (existingTimer) clearTimeout(existingTimer);

          const timer = setTimeout(() => {
            this.debounceTimers.delete(fullPath);
            this.notifyFileChanged(fullPath);
          }, 300);
          this.debounceTimers.set(fullPath, timer);
        });
        watcher.on('error', () => {
          // Ignore watcher permission errors on protected subfolders
        });
        this.watchers.push(watcher);
      } catch {
        // Ignore watch failure for non-watchable root
      }
    }
  }
}
