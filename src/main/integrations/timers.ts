import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs';
import * as path from 'node:path';
import type { ActiveTimer, TimerFiredEvent } from '../../shared/types';

export class TimerManager {
  private readonly storePath: string;
  private readonly onFire: (event: TimerFiredEvent) => void;
  private readonly timers = new Map<string, { timer: ActiveTimer; handle: NodeJS.Timeout }>();

  constructor(dataDir: string, onFire: (event: TimerFiredEvent) => void) {
    fs.mkdirSync(dataDir, { recursive: true });
    this.storePath = path.join(dataDir, 'timers.json');
    this.onFire = onFire;
    this.restoreFromDisk();
  }

  setTimer(label: string, delaySeconds: number): ActiveTimer {
    const cleanLabel = label.trim() || 'Timer';
    const clampedSeconds = Math.min(Math.max(Math.round(delaySeconds), 1), 86_400);
    const now = Date.now();
    const timer: ActiveTimer = {
      id: randomUUID(),
      label: cleanLabel,
      createdAt: now,
      firesAt: now + clampedSeconds * 1000,
    };
    this.scheduleEntry(timer);
    this.persist();
    return { ...timer };
  }

  listTimers(): ActiveTimer[] {
    const now = Date.now();
    return Array.from(this.timers.values())
      .map((entry) => entry.timer)
      .filter((t) => t.firesAt > now)
      .sort((a, b) => a.firesAt - b.firesAt)
      .map((t) => ({ ...t }));
  }

  cancelTimer(id: string): boolean {
    const entry = this.timers.get(id);
    if (!entry) return false;
    clearTimeout(entry.handle);
    this.timers.delete(id);
    this.persist();
    return true;
  }

  dispose(): void {
    for (const entry of this.timers.values()) {
      clearTimeout(entry.handle);
    }
    this.timers.clear();
  }

  private scheduleEntry(timer: ActiveTimer): void {
    const delayMs = Math.max(0, timer.firesAt - Date.now());
    const handle = setTimeout(() => {
      this.timers.delete(timer.id);
      this.persist();
      this.onFire({
        id: timer.id,
        label: timer.label,
        firedAt: Date.now(),
      });
    }, delayMs);
    this.timers.set(timer.id, { timer, handle });
  }

  private restoreFromDisk(): void {
    if (!fs.existsSync(this.storePath)) return;
    try {
      const saved = JSON.parse(fs.readFileSync(this.storePath, 'utf8')) as ActiveTimer[];
      if (!Array.isArray(saved)) return;
      const now = Date.now();
      for (const t of saved) {
        if (t && typeof t.id === 'string' && typeof t.firesAt === 'number' && t.firesAt > now) {
          this.scheduleEntry(t);
        }
      }
      this.persist();
    } catch {
      // Ignore corrupt timer file
    }
  }

  private persist(): void {
    const list = Array.from(this.timers.values()).map((e) => e.timer);
    fs.writeFileSync(this.storePath, JSON.stringify(list, null, 2), 'utf8');
  }
}
