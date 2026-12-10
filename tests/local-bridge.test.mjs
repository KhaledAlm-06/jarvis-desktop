import test from 'node:test';
import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const { LocalControlBridge } = require('../dist/test-lib/integrations/local-bridge.js');

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const pluginDir = path.join(rootDir, 'streamdock-plugin', 'com.jarvis.desktop.sdPlugin');

test('LocalControlBridge handles health, CORS preflight, wake modes, toggle, screen, stop, and 404', async (t) => {
  const calls = [];
  let visible = false;

  const bridge = new LocalControlBridge(
    {
      isHudVisible: () => visible,
      onWake: (opts) => {
        visible = true;
        calls.push(['wake', opts]);
      },
      onToggleHud: () => {
        visible = !visible;
        calls.push(['toggle', visible]);
      },
      onTriggerScreen: (prompt) => {
        visible = true;
        calls.push(['screen', prompt]);
      },
      onStop: () => {
        calls.push(['stop']);
      },
    },
    { port: 0 },
  );

  const port = await bridge.start();
  t.after(() => bridge.stop());
  assert.ok(port > 0, 'Expected ephemeral port to be assigned');

  const baseUrl = `http://127.0.0.1:${port}`;

  // 1. Health endpoint + CORS
  const healthRes = await fetch(`${baseUrl}/health`);
  assert.equal(healthRes.status, 200);
  assert.equal(healthRes.headers.get('access-control-allow-origin'), '*');
  const health = await healthRes.json();
  assert.deepEqual(health, {
    ok: true,
    app: 'jarvis-desktop',
    visible: false,
    port,
  });

  // 2. OPTIONS preflight
  const optRes = await fetch(`${baseUrl}/wake`, { method: 'OPTIONS' });
  assert.equal(optRes.status, 204);
  assert.equal(optRes.headers.get('access-control-allow-origin'), '*');

  // 3. POST /wake with empty body defaults to voice
  const wakeDefault = await fetch(`${baseUrl}/wake`, { method: 'POST' });
  assert.equal(wakeDefault.status, 200);
  assert.deepEqual(await wakeDefault.json(), { ok: true, action: 'wake', mode: 'voice' });

  // 4. POST /wake with hud mode
  const wakeHud = await fetch(`${baseUrl}/wake`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ mode: 'hud' }),
  });
  assert.equal(wakeHud.status, 200);
  assert.deepEqual(await wakeHud.json(), { ok: true, action: 'wake', mode: 'hud' });

  // 5. POST /wake with custom prompt
  const wakePrompt = await fetch(`${baseUrl}/wake`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ mode: 'prompt', prompt: 'check my calendar' }),
  });
  assert.equal(wakePrompt.status, 200);
  assert.deepEqual(await wakePrompt.json(), { ok: true, action: 'wake', mode: 'prompt' });

  // 6. POST /toggle
  const toggleRes = await fetch(`${baseUrl}/toggle`, { method: 'POST' });
  assert.equal(toggleRes.status, 200);
  assert.deepEqual(await toggleRes.json(), { ok: true, action: 'toggle', visible: false });

  // 7. POST /screen
  const screenRes = await fetch(`${baseUrl}/screen`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ prompt: 'read this error' }),
  });
  assert.equal(screenRes.status, 200);
  assert.deepEqual(await screenRes.json(), { ok: true, action: 'screen' });

  // 8. POST /stop
  const stopRes = await fetch(`${baseUrl}/stop`, { method: 'POST' });
  assert.equal(stopRes.status, 200);
  assert.deepEqual(await stopRes.json(), { ok: true, action: 'stop' });

  // 9. Unknown route returns 404
  const notFoundRes = await fetch(`${baseUrl}/does-not-exist`, { method: 'POST' });
  assert.equal(notFoundRes.status, 404);

  assert.deepEqual(calls, [
    ['wake', { mode: 'voice', prompt: undefined }],
    ['wake', { mode: 'hud', prompt: undefined }],
    ['wake', { mode: 'prompt', prompt: 'check my calendar' }],
    ['toggle', false],
    ['screen', 'read this error'],
    ['stop'],
  ]);
});

test('AJAZZ Stream Dock plugin manifest, localization, HTML entries, and PNG assets are valid', () => {
  const manifestPath = path.join(pluginDir, 'manifest.json');
  const enPath = path.join(pluginDir, 'en.json');

  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const en = JSON.parse(fs.readFileSync(enPath, 'utf8'));

  assert.equal(manifest.SDKVersion, 1);
  assert.equal(manifest.CodePath, 'plugin/index.html');
  assert.equal(manifest.Actions.length, 4);

  const expectedUuids = [
    'com.jarvis.desktop.wake',
    'com.jarvis.desktop.toggle',
    'com.jarvis.desktop.screen',
    'com.jarvis.desktop.stop',
  ];
  assert.deepEqual(
    manifest.Actions.map((a) => a.UUID),
    expectedUuids,
  );

  for (const uuid of expectedUuids) {
    assert.ok(en[uuid]?.Name, `Missing en.json localization for ${uuid}`);
  }

  const PNG_SIG = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  const referencedFiles = new Set([
    manifest.Icon,
    manifest.CategoryIcon,
    manifest.CodePath,
  ]);

  for (const action of manifest.Actions) {
    referencedFiles.add(action.Icon);
    referencedFiles.add(action.PropertyInspectorPath);
    for (const state of action.States) {
      referencedFiles.add(state.Image);
    }
  }

  for (const rel of referencedFiles) {
    const abs = path.join(pluginDir, rel);
    assert.ok(fs.existsSync(abs), `Missing referenced Stream Dock file: ${rel}`);
    if (rel.endsWith('.png')) {
      const header = fs.readFileSync(abs).subarray(0, 8);
      assert.deepEqual(header, PNG_SIG, `Invalid PNG signature: ${rel}`);
    }
  }
});
