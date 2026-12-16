const DEFAULT_PORT = 47621;

let websocket = null;
let piUUID = '';
let currentAction = '';
let currentSettings = { port: DEFAULT_PORT, token: '', wakeMode: 'voice', customPrompt: '' };
let healthTimer = null;

const statusDot = document.getElementById('status-dot');
const statusText = document.getElementById('status-text');
const rowWakeMode = document.getElementById('row-wake-mode');
const wakeModeSelect = document.getElementById('wake-mode');
const rowPrompt = document.getElementById('row-prompt');
const customPromptInput = document.getElementById('custom-prompt');
const bridgePortInput = document.getElementById('bridge-port');
const bridgeTokenInput = document.getElementById('bridge-token');
const btnTest = document.getElementById('btn-test');
const testFeedback = document.getElementById('test-feedback');

function resolvePort(rawPort) {
  const num = Number(rawPort);
  return Number.isInteger(num) && num >= 1 && num <= 65535 ? num : DEFAULT_PORT;
}

function sendSocket(payload) {
  if (websocket && websocket.readyState === WebSocket.OPEN) {
    websocket.send(JSON.stringify(payload));
  }
}

function syncFieldVisibility() {
  const isWake = currentAction === 'com.jarvis.desktop.wake';
  const isScreen = currentAction === 'com.jarvis.desktop.screen';
  rowWakeMode.classList.toggle('hidden', !isWake);

  const showPrompt = isScreen || (isWake && wakeModeSelect.value === 'prompt');
  rowPrompt.classList.toggle('hidden', !showPrompt);
}

function applySettingsToForm(settings) {
  currentSettings = {
    port: resolvePort(settings?.port),
    token: typeof settings?.token === 'string' ? settings.token : '',
    wakeMode:
      settings?.wakeMode === 'hud' || settings?.wakeMode === 'prompt'
        ? settings.wakeMode
        : 'voice',
    customPrompt: typeof settings?.customPrompt === 'string' ? settings.customPrompt : '',
  };
  wakeModeSelect.value = currentSettings.wakeMode;
  customPromptInput.value = currentSettings.customPrompt;
  bridgePortInput.value = String(currentSettings.port);
  if (bridgeTokenInput) bridgeTokenInput.value = currentSettings.token;
  syncFieldVisibility();
}

function saveSettingsFromForm() {
  const next = {
    ...currentSettings,
    port: resolvePort(bridgePortInput.value),
    token: bridgeTokenInput ? bridgeTokenInput.value.trim() : '',
    wakeMode: wakeModeSelect.value,
    customPrompt: customPromptInput.value,
  };
  currentSettings = next;
  sendSocket({
    event: 'setSettings',
    context: piUUID,
    payload: next,
  });
}

async function checkHealth() {
  const port = resolvePort(bridgePortInput.value);
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 1500);
  try {
    const res = await fetch(`http://127.0.0.1:${port}/health`, { signal: controller.signal });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const data = await res.json();
    if (!data?.ok) throw new Error('Invalid response');
    statusDot.className = 'dot online';
    statusText.textContent = `J.A.R.V.I.S. Online (127.0.0.1:${port})`;
  } catch {
    statusDot.className = 'dot offline';
    statusText.textContent = 'J.A.R.V.I.S. Offline — launch J.A.R.V.I.S. Desktop';
  } finally {
    clearTimeout(timeout);
  }
}

wakeModeSelect.addEventListener('change', () => {
  syncFieldVisibility();
  saveSettingsFromForm();
});

customPromptInput.addEventListener('input', () => {
  saveSettingsFromForm();
});

bridgePortInput.addEventListener('change', () => {
  bridgePortInput.value = String(resolvePort(bridgePortInput.value));
  saveSettingsFromForm();
  void checkHealth();
});
bridgeTokenInput?.addEventListener('input', () => saveSettingsFromForm());

btnTest.addEventListener('click', () => {
  saveSettingsFromForm();
  testFeedback.textContent = 'Sending signal to J.A.R.V.I.S.…';
  sendSocket({
    event: 'sendToPlugin',
    action: currentAction,
    context: piUUID,
    payload: {
      type: 'testAction',
      settings: currentSettings,
    },
  });
  void checkHealth().then(() => {
    testFeedback.textContent = statusDot.classList.contains('online')
      ? 'Signal sent ✓'
      : 'Could not reach J.A.R.V.I.S. Desktop on localhost.';
  });
});

function connectPropertyInspector(inPort, inUUID, inRegisterEvent, _inInfo, inActionInfo) {
  piUUID = inUUID;
  try {
    const info = typeof inActionInfo === 'string' ? JSON.parse(inActionInfo) : inActionInfo;
    currentAction = info?.action || '';
    applySettingsToForm(info?.payload?.settings || {});
  } catch {
    applySettingsToForm({});
  }

  websocket = new WebSocket(`ws://127.0.0.1:${inPort}`);
  websocket.onopen = () => {
    sendSocket({ event: inRegisterEvent, uuid: inUUID });
    sendSocket({ event: 'getSettings', context: inUUID });
  };

  websocket.onmessage = (evt) => {
    try {
      const msg = JSON.parse(evt.data);
      if (msg.event === 'didReceiveSettings' && msg.payload?.settings) {
        applySettingsToForm(msg.payload.settings);
      }
    } catch {
      // Ignore malformed message
    }
  };

  void checkHealth();
  if (healthTimer) clearInterval(healthTimer);
  healthTimer = setInterval(() => void checkHealth(), 4000);
}

window.connectElgatoStreamDeckSocket = connectPropertyInspector;
window.connectSocket = connectPropertyInspector;
