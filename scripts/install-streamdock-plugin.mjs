import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const sourceDir = path.join(rootDir, 'streamdock-plugin', 'com.jarvis.desktop.sdPlugin');

function parseDestArg(argv) {
  const idx = argv.indexOf('--dest');
  if (idx !== -1 && argv[idx + 1]) {
    return path.resolve(argv[idx + 1]);
  }
  const appData = process.env.APPDATA;
  if (!appData) {
    throw new Error('APPDATA environment variable is not set. Pass --dest <path> explicitly.');
  }
  return path.join(appData, 'HotSpot', 'StreamDock', 'plugins', 'com.jarvis.desktop.sdPlugin');
}

if (!fs.existsSync(path.join(sourceDir, 'manifest.json'))) {
  throw new Error(`Stream Dock plugin source not found at ${sourceDir}`);
}

const destDir = parseDestArg(process.argv.slice(2));
fs.mkdirSync(path.dirname(destDir), { recursive: true });
fs.rmSync(destDir, { recursive: true, force: true });
fs.cpSync(sourceDir, destDir, { recursive: true });

console.log(`Installed J.A.R.V.I.S. Stream Dock plugin to:\n  ${destDir}`);
console.log('Restart Stream Dock AJAZZ (if already open) and look for the "J.A.R.V.I.S." category.');
