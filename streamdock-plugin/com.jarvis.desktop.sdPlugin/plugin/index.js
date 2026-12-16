const DEFAULT_PORT = 47621;
const REQUEST_TIMEOUT_MS = 2500;

let websocket = null;
const settingsByContext = new Map();

function sendSocketMessage(payload) {
  if (websocket && websocket.readyState === WebSocket.OPEN) {
    websocket.send(JSON.stringify(payload));
  }
}

function showOk(context) {
  if (context) sendSocketMessage({ event: 'showOk', context });
}

function showAlert(context) {
  if (context) sendSocketMessage({ event: 'showAlert', context });
}

function resolvePort(rawPort) {
  const num = Number(rawPort);
  return Number.isInteger(num) && num >= 1 && num <= 65535 ? num : DEFAULT_PORT;
}

function buildBridgeRequest(action, settings) {
  const prompt = typeof settings?.customPrompt === 'string' ? settings.customPrompt.trim() : '';
  switch (action) {
    case 'com.jarvis.desktop.wake': {
      const mode =
        settings?.wakeMode === 'hud' || settings?.wakeMode === 'prompt'
          ? settings.wakeMode
          : 'voice';
      return { path: '/wake', body: prompt ? { mode, prompt } : { mode } };
    }
    case 'com.jarvis.desktop.toggle':
      return { path: '/toggle', body: {} };
    case 'com.jarvis.desktop.screen':
      return { path: '/screen', body: prompt ? { prompt } : {} };
    case 'com.jarvis.desktop.stop':
      return { path: '/stop', body: {} };
    case 'com.jarvis.desktop.sleep':
      return { path: '/sleep', body: {} };
    case 'com.jarvis.desktop.mute':
      return { path: '/mute', body: {} };
    default:
      return null;
  }
}

async function triggerJarvisAction(action, context, settings) {
  const req = buildBridgeRequest(action, settings);
  if (!req) {
    showAlert(context);
    return { ok: false, error: 'Unsupported action' };
  }
  const port = resolvePort(settings?.port);
  const token = typeof settings?.token === 'string' ? settings.token.trim() : '';
  const headers = { 'Content-Type': 'application/json' };
  if (token) headers['X-Jarvis-Token'] = token;

  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS);
  try {
    const res = await fetch(`http://127.0.0.1:${port}${req.path}`, {
      method: 'POST',
      headers,
      body: JSON.stringify(req.body),
      signal: controller.signal,
    });
    if (!res.ok) {
      showAlert(context);
      return { ok: false, error: `HTTP ${res.status}` };
    }
    showOk(context);
    return await res.json().catch(() => ({ ok: true }));
  } catch (err) {
    showAlert(context);
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  } finally {
    clearTimeout(timeout);
  }
}

function connectPlugin(inPort, inPluginUUID, inRegisterEvent) {
  websocket = new WebSocket(`ws://127.0.0.1:${inPort}`);
  websocket.onopen = () => {
    sendSocketMessage({ event: inRegisterEvent, uuid: inPluginUUID });
  };
  websocket.onmessage = (evt) => {
    let msg;
    try { msg = JSON.parse(evt.data); } catch { return; }
    const { event, action, context, payload } = msg;
    if (event === 'willAppear' || event === 'didReceiveSettings') {
      if (context && payload?.settings) settingsByContext.set(context, payload.settings);
      return;
    }
    if (event === 'willDisappear') {
      if (context) settingsByContext.delete(context);
      return;
    }
    if (event === 'keyDown') {
      const settings = payload?.settings || settingsByContext.get(context) || {};
      if (context && payload?.settings) settingsByContext.set(context, payload.settings);
      void triggerJarvisAction(action, context, settings);
      return;
    }
    if (event === 'sendToPlugin' && payload?.type === 'testAction') {
      const settings = payload.settings || settingsByContext.get(context) || {};
      if (context && payload.settings) settingsByContext.set(context, payload.settings);
      void triggerJarvisAction(action, context, settings);
    }
  };
}

window.connectElgatoStreamDeckSocket = connectPlugin;
window.connectSocket = connectPlugin;
