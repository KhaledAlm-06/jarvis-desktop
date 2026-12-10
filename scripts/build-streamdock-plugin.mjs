import * as fs from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as zlib from 'node:zlib';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, '..');
const imagesDir = path.join(rootDir, 'streamdock-plugin', 'com.jarvis.desktop.sdPlugin', 'images');

fs.mkdirSync(imagesDir, { recursive: true });

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return c ^ 0xffffffff;
}

function pngChunk(type, data) {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);

  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])) >>> 0, 0);

  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

function encodePngRgba(width, height, pixelFn) {
  const raw = Buffer.alloc(height * (width * 4 + 1));
  for (let y = 0; y < height; y++) {
    const rowStart = y * (width * 4 + 1);
    raw[rowStart] = 0;
    for (let x = 0; x < width; x++) {
      const [r, g, b, a] = pixelFn(x, y, width, height);
      const px = rowStart + 1 + x * 4;
      raw[px] = clampByte(r);
      raw[px + 1] = clampByte(g);
      raw[px + 2] = clampByte(b);
      raw[px + 3] = clampByte(a);
    }
  }

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;

  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', zlib.deflateSync(raw)),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function clampByte(n) {
  return Math.max(0, Math.min(255, Math.round(n)));
}

function mix(a, b, t) {
  return a + (b - a) * Math.max(0, Math.min(1, t));
}

function blendPixel(base, fg, alpha) {
  const t = Math.max(0, Math.min(1, alpha));
  return [
    mix(base[0], fg[0], t),
    mix(base[1], fg[1], t),
    mix(base[2], fg[2], t),
    Math.max(base[3], t * 255),
  ];
}

function arcReactorIcon(size, withWaveArcs) {
  return encodePngRgba(size, size, (x, y, w, h) => {
    const nx = (x - (w - 1) / 2) / (w / 2);
    const ny = (y - (h - 1) / 2) / (h / 2);
    const dist = Math.hypot(nx, ny);
    const angle = Math.atan2(ny, nx);

    // Subtle dark-navy key background (transparent outside rounded bounds for small icons)
    const isKey = size >= 100;
    let color = isKey ? [8, 15, 28, 255] : [0, 0, 0, 0];

    if (!isKey && dist <= 0.96) {
      const edge = dist > 0.88 ? (0.96 - dist) / 0.08 : 1;
      color = [8, 15, 28, edge * 245];
    }

    // Soft ambient radial glow
    const glow = Math.max(0, 1 - dist / 0.95) ** 2 * 0.28;
    color = blendPixel(color, [30, 175, 245], glow);

    // Segmented outer arc-reactor ring
    const ringRadius = isKey ? 0.56 : 0.72;
    const ringDiff = Math.abs(dist - ringRadius);
    if (ringDiff < 0.095) {
      const seg = Math.cos(angle * 4);
      const segMask = seg > -0.65 ? 1 : 0.25;
      const t = (1 - ringDiff / 0.095) * segMask;
      color = blendPixel(color, [56, 222, 255], t);
    }

    // Concentric acoustic wave arcs (Wake button)
    if (withWaveArcs) {
      for (const rWave of [0.36, 0.74]) {
        const wDiff = Math.abs(dist - rWave);
        if (wDiff < 0.045) {
          const t = (1 - wDiff / 0.045) * 0.72;
          color = blendPixel(color, [120, 238, 255], t);
        }
      }
    }

    // Glowing inner core
    const coreRadius = isKey ? 0.22 : 0.3;
    if (dist < coreRadius) {
      const t = (1 - dist / coreRadius) ** 0.7;
      color = blendPixel(color, [205, 250, 255], t);
    }

    return color;
  });
}

function toggleHudIcon(size) {
  return encodePngRgba(size, size, (x, y, w, h) => {
    const nx = (x - (w - 1) / 2) / (w / 2);
    const ny = (y - (h - 1) / 2) / (h / 2);
    const dist = Math.hypot(nx, ny);
    const isKey = size >= 100;

    let color = isKey ? [8, 15, 28, 255] : [0, 0, 0, 0];
    if (!isKey && dist <= 0.96) {
      const edge = dist > 0.88 ? (0.96 - dist) / 0.08 : 1;
      color = [8, 15, 28, edge * 245];
    }

    // Outer double HUD bar silhouette (capsule/power)
    const rx = Math.abs(nx);
    const ry = Math.abs(ny);
    const ringR = isKey ? 0.5 : 0.66;
    const rDiff = Math.abs(dist - ringR);
    // Open top gap for power-toggle look
    const inTopGap = ny < -0.2 && rx < 0.16;
    if (rDiff < 0.085 && !inTopGap) {
      color = blendPixel(color, [56, 222, 255], 1 - rDiff / 0.085);
    }

    // Vertical toggle stem
    if (rx < 0.065 && ny > -ringR - 0.12 && ny < 0.08) {
      const stemEdge = 1 - rx / 0.065;
      color = blendPixel(color, [195, 248, 255], Math.min(1, stemEdge * 1.4));
    }

    // Subtle HUD bar beneath on 126px key
    if (isKey && ry > 0.68 && ry < 0.74 && rx < 0.34) {
      color = blendPixel(color, [56, 222, 255], 0.55);
    }

    return color;
  });
}

function screenVisionIcon(size) {
  return encodePngRgba(size, size, (x, y, w, h) => {
    const nx = (x - (w - 1) / 2) / (w / 2);
    const ny = (y - (h - 1) / 2) / (h / 2);
    const dist = Math.hypot(nx, ny);
    const isKey = size >= 100;

    let color = isKey ? [8, 15, 28, 255] : [0, 0, 0, 0];
    if (!isKey && dist <= 0.96) {
      const edge = dist > 0.88 ? (0.96 - dist) / 0.08 : 1;
      color = [8, 15, 28, edge * 245];
    }

    // Almond cyber-eye contour: |ny| <= c * (1 - (nx / rx)^2)
    const spanX = isKey ? 0.68 : 0.78;
    const spanY = isKey ? 0.38 : 0.44;
    if (Math.abs(nx) <= spanX) {
      const normX = nx / spanX;
      const curveY = spanY * (1 - normX * normX);
      const contourDist = Math.abs(Math.abs(ny) - curveY);
      if (contourDist < 0.075) {
        color = blendPixel(color, [56, 222, 255], 1 - contourDist / 0.075);
      }
    }

    // Iris ring + pupil core
    const irisR = isKey ? 0.2 : 0.25;
    const irisDiff = Math.abs(dist - irisR);
    if (irisDiff < 0.055) {
      color = blendPixel(color, [110, 236, 255], 1 - irisDiff / 0.055);
    }
    if (dist < irisR * 0.48) {
      color = blendPixel(color, [215, 252, 255], 1);
    }

    // Corner reticle brackets on key
    if (isKey) {
      const ax = Math.abs(nx);
      const ay = Math.abs(ny);
      const inCorner =
        (ax > 0.56 && ax < 0.78 && ay > 0.72 && ay < 0.78) ||
        (ay > 0.56 && ay < 0.78 && ax > 0.72 && ax < 0.78);
      if (inCorner) {
        color = blendPixel(color, [56, 222, 255], 0.7);
      }
    }

    return color;
  });
}

function stopIcon(size) {
  return encodePngRgba(size, size, (x, y, w, h) => {
    const nx = (x - (w - 1) / 2) / (w / 2);
    const ny = (y - (h - 1) / 2) / (h / 2);
    const dist = Math.hypot(nx, ny);
    const isKey = size >= 100;

    let color = isKey ? [18, 10, 14, 255] : [0, 0, 0, 0];
    if (!isKey && dist <= 0.96) {
      const edge = dist > 0.88 ? (0.96 - dist) / 0.08 : 1;
      color = [18, 10, 14, edge * 245];
    }

    // Outer crimson ring
    const ringR = isKey ? 0.56 : 0.72;
    const rDiff = Math.abs(dist - ringR);
    if (rDiff < 0.08) {
      color = blendPixel(color, [255, 86, 106], (1 - rDiff / 0.08) * 0.9);
    }

    // Rounded stop square
    const half = isKey ? 0.24 : 0.31;
    const radius = 0.06;
    const qx = Math.abs(nx) - (half - radius);
    const qy = Math.abs(ny) - (half - radius);
    const sdf = Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - radius;
    if (sdf < 0.03) {
      const t = sdf < 0 ? 1 : 1 - sdf / 0.03;
      color = blendPixel(color, [255, 118, 134], t);
    }

    return color;
  });
}

const files = {
  'category.png': arcReactorIcon(40, false),
  'action-wake.png': arcReactorIcon(50, true),
  'key-wake.png': arcReactorIcon(126, true),
  'action-toggle.png': toggleHudIcon(50),
  'key-toggle.png': toggleHudIcon(126),
  'action-screen.png': screenVisionIcon(50),
  'key-screen.png': screenVisionIcon(126),
  'action-stop.png': stopIcon(50),
  'key-stop.png': stopIcon(126),
};

for (const [name, buf] of Object.entries(files)) {
  fs.writeFileSync(path.join(imagesDir, name), buf);
}

console.log(`Generated ${Object.keys(files).length} Stream Dock plugin icons in ${imagesDir}`);
