import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import { createRequire } from 'node:module';
import * as os from 'node:os';
import * as path from 'node:path';
import test from 'node:test';

const require = createRequire(import.meta.url);
const {
  JarvisAgent,
  isValidInteractionTestResponse,
  formatApiError,
} = require('../dist/test-lib/ai/gemini-agent.js');
const { transcribeAudio } = require('../dist/test-lib/ai/voice.js');
const { PermissionGate } = require('../dist/test-lib/tools/gate.js');
const { ToolRegistry } = require('../dist/test-lib/tools/registry.js');

test('JarvisAgent executes multi-step function calls and chains previous_interaction_id', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-agent-'));
  try {
    const sampleFile = path.join(tmpDir, 'plan.txt');
    fs.writeFileSync(sampleFile, 'Phase 1: Build Jarvis\n', 'utf8');

    const gate = new PermissionGate((req) => {
      setImmediate(() => gate.resolveApproval({ id: req.id, approved: true }));
    });

    const registry = new ToolRegistry({
      indexer: {
        search: (q) =>
          q.includes('plan')
            ? [{ path: sampleFile, name: 'plan.txt', dir: tmpDir, ext: '.txt', size: 22, mtime: Date.now(), hasContent: true }]
            : [],
        notifyFileChanged: () => {},
        notifyFileRemoved: () => {},
      },
      shell: {
        openPath: async () => '',
        showItemInFolder: () => {},
        trashItem: async () => {},
        readClipboard: () => '',
      },
      gate,
      backupsDir: path.join(tmpDir, 'backups'),
      auditFile: path.join(tmpDir, 'audit.jsonl'),
    });

    const recordedCalls = [];
    const agent = new JarvisAgent({
      tools: registry,
      config: {
        getApiKey: () => 'test-key-123',
        getModel: () => 'gemini-4-hydrogen',
        getIndexedRoots: () => [tmpDir],
        getCustomInstructions: () => '',
      },
      clientFactory: () => ({
        interactions: {
          create: async (params) => {
            recordedCalls.push(params);
            if (recordedCalls.length === 1) {
              return {
                id: 'int_1',
                steps: [
                  {
                    type: 'function_call',
                    id: 'call_1',
                    name: 'search_files',
                    arguments: { query: 'plan' },
                  },
                ],
              };
            }
            if (recordedCalls.length === 2) {
              return {
                id: 'int_2',
                steps: [
                  {
                    type: 'function_call',
                    id: 'call_2',
                    name: 'read_file',
                    arguments: { filePath: sampleFile },
                  },
                ],
              };
            }
            return {
              id: 'int_3',
              output_text: `Found and read ${sampleFile}: Phase 1: Build Jarvis.`,
              steps: [],
            };
          },
        },
      }),
    });

    const res = await agent.ask('Find my plan file and read it');
    assert.equal(res.ok, true);
    assert.match(res.text, /Phase 1: Build Jarvis/);
    assert.equal(res.toolSteps.length, 2);
    assert.equal(res.toolSteps[0].toolName, 'search_files');
    assert.equal(res.toolSteps[1].toolName, 'read_file');

    // Verify interaction-scoped tools + system_instruction were passed on every call & previous_interaction_id chained
    assert.equal(recordedCalls.length, 3);
    assert.equal(recordedCalls[0].previous_interaction_id, undefined);
    assert.equal(recordedCalls[1].previous_interaction_id, 'int_1');
    assert.equal(recordedCalls[2].previous_interaction_id, 'int_2');
    for (const call of recordedCalls) {
      assert.ok(Array.isArray(call.tools) && call.tools.length === 37);
      assert.ok(typeof call.system_instruction === 'string' && call.system_instruction.includes('J.A.R.V.I.S.'));
      assert.ok(call.system_instruction.includes('Personality & Humor:'));
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('isValidInteractionTestResponse handles store:false responses without id and formatApiError never returns undefined', () => {
  assert.equal(isValidInteractionTestResponse({ output_text: 'OK' }), true);
  assert.equal(isValidInteractionTestResponse({ status: 'completed', steps: [] }), true);
  assert.equal(
    isValidInteractionTestResponse({ steps: [{ type: 'model_output', content: [{ type: 'text', text: 'OK' }] }] }),
    true,
  );
  assert.equal(isValidInteractionTestResponse({}), false);
  assert.equal(isValidInteractionTestResponse(undefined), false);

  assert.equal(formatApiError(new Error('API key not valid')), 'API key not valid');
  assert.equal(formatApiError({ error: { message: 'Quota exceeded' } }), 'Quota exceeded');
  assert.equal(formatApiError(undefined), 'Unknown API error');
});

test('transcribeAudio wraps audio inside user_input step and falls back across models', async () => {
  const calls = [];
  const transcript = await transcribeAudio('test-key', 'UklGRg==', () => ({
    interactions: {
      create: async (params) => {
        calls.push(params);
        if (params.model === 'gemini-3.5-transcribe') {
          throw new Error('503 busy');
        }
        return {
          id: '',
          output_text: 'open my downloads folder',
        };
      },
    },
  }));

  assert.equal(transcript, 'open my downloads folder');
  assert.equal(calls.length, 2);
  assert.equal(calls[0].model, 'gemini-3.5-transcribe');
  assert.equal(calls[0].input[0].type, 'user_input');
  assert.equal(calls[0].input[0].content[0].type, 'audio');
  assert.equal(calls[1].model, 'gemini-3.5-flash-lite');
  assert.equal(calls[1].input[0].type, 'user_input');
  assert.equal(calls[1].input[0].content[1].type, 'audio');
});

test('JarvisAgent.cancel immediately aborts an in-flight API call', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-abort-'));
  try {
    const gate = new PermissionGate(() => {});
    const registry = new ToolRegistry({
      indexer: { search: () => [], notifyFileChanged: () => {}, notifyFileRemoved: () => {} },
      shell: { openPath: async () => '', showItemInFolder: () => {}, trashItem: async () => {}, readClipboard: () => '' },
      gate,
      backupsDir: path.join(tmpDir, 'backups'),
      auditFile: path.join(tmpDir, 'audit.jsonl'),
    });

    let receivedSignal = null;
    const agent = new JarvisAgent({
      tools: registry,
      config: {
        getApiKey: () => 'test-key',
        getModel: () => 'gemini-4-hydrogen',
        getIndexedRoots: () => [],
        getCustomInstructions: () => '',
      },
      clientFactory: () => ({
        interactions: {
          create: (_params, options) => {
            receivedSignal = options?.signal ?? null;
            return new Promise(() => {
              // Never resolves unless aborted
            });
          },
        },
      }),
    });

    const start = Date.now();
    const askPromise = agent.ask('Hang forever');
    setTimeout(() => agent.cancel(), 20);

    const res = await askPromise;
    const elapsed = Date.now() - start;

    assert.equal(res.ok, false);
    assert.equal(res.cancelled, true);
    assert.ok(receivedSignal?.aborted);
    assert.ok(elapsed < 500, `Expected quick cancellation, took ${elapsed}ms`);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('JarvisAgent streams text deltas, uses low thinking_level, and falls back on 503 overload', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-stream-'));
  try {
    const gate = new PermissionGate(() => {});
    const registry = new ToolRegistry({
      indexer: { search: () => [], notifyFileChanged: () => {}, notifyFileRemoved: () => {} },
      shell: { openPath: async () => '', showItemInFolder: () => {}, trashItem: async () => {}, readClipboard: () => '' },
      gate,
      backupsDir: path.join(tmpDir, 'backups'),
      auditFile: path.join(tmpDir, 'audit.jsonl'),
    });

    const recordedCalls = [];
    const deltas = [];

    const agent = new JarvisAgent({
      tools: registry,
      config: {
        getApiKey: () => 'test-key',
        getModel: () => 'gemini-4-hydrogen',
        getIndexedRoots: () => [],
        getCustomInstructions: () => '',
      },
      onTextDelta: (d) => deltas.push(d),
      clientFactory: () => ({
        interactions: {
          create: async (params) => {
            recordedCalls.push(params);
            if (recordedCalls.length === 1) {
              throw new Error('503 gemini-4-hydrogen is currently experiencing high demand');
            }
            async function* streamEvents() {
              yield { event_type: 'interaction.created', interaction: { id: 'stream_1' } };
              yield { event_type: 'step.delta', delta: { type: 'text', text: 'At your ' } };
              yield { event_type: 'step.delta', delta: { type: 'text', text: 'service, sir.' } };
              yield { event_type: 'interaction.completed', interaction: { id: 'stream_1', steps: [] } };
            }
            return streamEvents();
          },
        },
      }),
    });

    const res = await agent.ask('Hello Jarvis');
    assert.equal(res.ok, true);
    assert.equal(res.text, 'At your service, sir.');
    assert.deepEqual(deltas, ['At your ', 'service, sir.']);
    assert.equal(recordedCalls.length, 2);
    assert.equal(recordedCalls[0].model, 'gemini-4-hydrogen');
    assert.equal(recordedCalls[0].stream, true);
    assert.equal(recordedCalls[0].generation_config.thinking_level, 'low');
    assert.equal(recordedCalls[1].model, 'gemini-3.5-flash-lite');
    assert.equal(recordedCalls[1].generation_config.thinking_level, 'minimal');
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test('JarvisAgent parses streamed arguments_delta even when step.start initializes arguments to {}', async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'jarvis-stream-args-'));
  try {
    const gate = new PermissionGate(() => {});
    const launchedApps = [];
    const registry = new ToolRegistry({
      indexer: { search: () => [], notifyFileChanged: () => {}, notifyFileRemoved: () => {} },
      shell: { openPath: async () => '', showItemInFolder: () => {}, trashItem: async () => {}, readClipboard: () => '' },
      gate,
      backupsDir: path.join(tmpDir, 'backups'),
      auditFile: path.join(tmpDir, 'audit.jsonl'),
      desktop: {
        controlMediaAndVolume: async () => ({ ok: true }),
        launchWindowsApp: async (appName) => {
          launchedApps.push(appName);
          return { ok: true, launched: appName };
        },
        manageWindows: async () => ({ ok: true }),
        getNowPlaying: async () => ({ ok: true, active: false }),
      },
    });

    let callNum = 0;
    const agent = new JarvisAgent({
      tools: registry,
      config: {
        getApiKey: () => 'test-key',
        getModel: () => 'gemini-4-hydrogen',
        getIndexedRoots: () => [],
        getCustomInstructions: () => '',
      },
      clientFactory: () => ({
        interactions: {
          create: async () => {
            callNum++;
            if (callNum === 1) {
              async function* turn1() {
                yield { event_type: 'interaction.created', interaction: { id: 's1' } };
                yield {
                  event_type: 'step.start',
                  index: 0,
                  step: { type: 'function_call', id: 'fc_1', name: 'launch_app', arguments: {} },
                };
                yield {
                  event_type: 'step.delta',
                  index: 0,
                  delta: { type: 'arguments_delta', arguments: '{"appName":' },
                };
                yield {
                  event_type: 'step.delta',
                  index: 0,
                  delta: { type: 'arguments_delta', arguments: '"Discord"}' },
                };
                yield { event_type: 'interaction.completed', interaction: { id: 's1' } };
              }
              return turn1();
            }
            async function* turn2() {
              yield { event_type: 'interaction.created', interaction: { id: 's2' } };
              yield { event_type: 'step.delta', delta: { type: 'text', text: 'Opening Discord now.' } };
              yield { event_type: 'interaction.completed', interaction: { id: 's2' } };
            }
            return turn2();
          },
        },
      }),
    });

    const res = await agent.ask('Open Discord');
    assert.equal(res.ok, true);
    assert.equal(res.text, 'Opening Discord now.');
    assert.deepEqual(launchedApps, ['Discord']);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
