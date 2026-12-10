import * as esbuild from 'esbuild';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const distDir = path.join(rootDir, 'dist');

fs.mkdirSync(path.join(distDir, 'main'), { recursive: true });
fs.mkdirSync(path.join(distDir, 'preload'), { recursive: true });
fs.mkdirSync(path.join(distDir, 'renderer'), { recursive: true });
fs.mkdirSync(path.join(distDir, 'test-lib'), { recursive: true });

await Promise.all([
  esbuild.build({
    entryPoints: [path.join(rootDir, 'src/main/index.ts')],
    outfile: path.join(distDir, 'main/index.js'),
    platform: 'node',
    format: 'cjs',
    target: 'node22',
    bundle: true,
    sourcemap: true,
    external: ['electron', 'node:sqlite'],
  }),
  esbuild.build({
    entryPoints: [path.join(rootDir, 'src/main/indexer/worker.ts')],
    outfile: path.join(distDir, 'main/indexer-worker.js'),
    platform: 'node',
    format: 'cjs',
    target: 'node22',
    bundle: true,
    sourcemap: true,
    external: ['electron', 'node:sqlite'],
  }),
  esbuild.build({
    entryPoints: [path.join(rootDir, 'src/preload/index.ts')],
    outfile: path.join(distDir, 'preload/index.js'),
    platform: 'node',
    format: 'cjs',
    target: 'node22',
    bundle: true,
    sourcemap: true,
    external: ['electron'],
  }),
  esbuild.build({
    entryPoints: [path.join(rootDir, 'src/renderer/app.ts')],
    outfile: path.join(distDir, 'renderer/app.js'),
    platform: 'browser',
    format: 'iife',
    target: 'chrome130',
    bundle: true,
    sourcemap: true,
  }),
  // Pure-Node bundles for unit tests (no Electron dependency required for store/tools/agent tests)
  esbuild.build({
    entryPoints: [
      path.join(rootDir, 'src/main/indexer/store.ts'),
      path.join(rootDir, 'src/main/indexer/scanner.ts'),
      path.join(rootDir, 'src/main/storage/backups.ts'),
      path.join(rootDir, 'src/main/tools/diff.ts'),
      path.join(rootDir, 'src/main/tools/gate.ts'),
      path.join(rootDir, 'src/main/tools/registry.ts'),
      path.join(rootDir, 'src/main/ai/gemini-agent.ts'),
      path.join(rootDir, 'src/main/ai/voice.ts'),
      path.join(rootDir, 'src/main/integrations/web.ts'),
      path.join(rootDir, 'src/main/integrations/gmail.ts'),
      path.join(rootDir, 'src/main/integrations/calendar.ts'),
      path.join(rootDir, 'src/main/integrations/timers.ts'),
      path.join(rootDir, 'src/main/integrations/google-oauth.ts'),
      path.join(rootDir, 'src/main/integrations/screen.ts'),
      path.join(rootDir, 'src/main/integrations/github.ts'),
      path.join(rootDir, 'src/main/integrations/music.ts'),
      path.join(rootDir, 'src/main/integrations/local-bridge.ts'),
    ],
    outdir: path.join(distDir, 'test-lib'),
    platform: 'node',
    format: 'cjs',
    target: 'node22',
    bundle: true,
    sourcemap: true,
    external: ['electron', 'node:sqlite'],
  }),
]);

for (const asset of ['index.html', 'styles.css']) {
  fs.copyFileSync(
    path.join(rootDir, 'src/renderer', asset),
    path.join(distDir, 'renderer', asset),
  );
}

console.log('Build completed successfully.');
