import * as zlib from 'node:zlib';

/**
 * Generates a crisp 32x32 RGBA PNG icon of a luminous cyan Arc-Reactor ring
 * without requiring external image files.
 */
export function createArcReactorPngBuffer(size = 32): Buffer {
  const raw = Buffer.alloc(size * (size * 4 + 1));
  const cx = (size - 1) / 2;
  const cy = (size - 1) / 2;

  for (let y = 0; y < size; y++) {
    const rowStart = y * (size * 4 + 1);
    raw[rowStart] = 0; // filter type 0

    for (let x = 0; x < size; x++) {
      const dx = x - cx;
      const dy = y - cy;
      const dist = Math.sqrt(dx * dx + dy * dy);
      const norm = dist / (size / 2);

      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;

      if (norm <= 0.96) {
        // Dark obsidian backdrop circle
        r = 10;
        g = 18;
        b = 32;
        a = norm > 0.88 ? Math.round(255 * ((0.96 - norm) / 0.08)) : 245;

        // Outer glowing cyan ring
        const ringDist = Math.abs(norm - 0.7);
        if (ringDist < 0.14) {
          const t = 1 - ringDist / 0.14;
          r = Math.round(r + (56 - r) * t);
          g = Math.round(g + (210 - g) * t);
          b = Math.round(b + (255 - b) * t);
        }

        // Inner bright core
        if (norm < 0.34) {
          const t = 1 - norm / 0.34;
          r = Math.round(r + (180 - r) * t);
          g = Math.round(g + (245 - g) * t);
          b = Math.round(b + (255 - b) * t);
        }
      }

      const px = rowStart + 1 + x * 4;
      raw[px] = r;
      raw[px + 1] = g;
      raw[px + 2] = b;
      raw[px + 3] = a;
    }
  }

  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 6; // RGBA
  ihdr[10] = 0;
  ihdr[11] = 0;
  ihdr[12] = 0;

  const idat = zlib.deflateSync(raw);
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    pngChunk('IDAT', idat),
    pngChunk('IEND', Buffer.alloc(0)),
  ]);
}

function pngChunk(type: string, data: Buffer): Buffer {
  const typeBuf = Buffer.from(type, 'ascii');
  const lenBuf = Buffer.alloc(4);
  lenBuf.writeUInt32BE(data.length, 0);

  const crcInput = Buffer.concat([typeBuf, data]);
  const crcBuf = Buffer.alloc(4);
  crcBuf.writeUInt32BE(crc32(crcInput) >>> 0, 0);

  return Buffer.concat([lenBuf, typeBuf, data, crcBuf]);
}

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

function crc32(buf: Buffer): number {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i++) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return c ^ 0xffffffff;
}
