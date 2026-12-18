#!/usr/bin/env node
// Icone segnaposto dell'applicazione desktop (DA1), senza dipendenze.
// `pnpm icons` esegue tre passi:
//   1. scrive src-tauri/icons/app-icon.png (1024x1024, cerchio con la lettera T)
//      e src-tauri/icons/tray-template.rgba (44x44 pixel, nero su trasparente:
//      immagine template dell'icona nella barra dei menu di macOS, 22 pt a 2x);
//   2. esegue `tauri icon` sull'icona dell'applicazione per il set di piattaforma;
//   3. rimuove i set iOS e Android, che `tauri icon` scrive sempre e che
//      un'applicazione soltanto desktop non usa.
// Il PNG dei segnaposto è codificato a mano (zlib di Node); i bordi sono
// antialiasati per sovracampionamento.
//
// L'immagine template non è un PNG: il processo Rust la incorpora come RGBA
// grezzo (4 byte per pixel, in righe dall'alto in basso), perché tauri legge i
// PNG soltanto con la feature `image-png`, che l'applicazione non accende.

import { deflateSync } from "node:zlib";
import { execFileSync } from "node:child_process";
import { mkdirSync, readdirSync, rmdirSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const projectDir = join(dirname(fileURLToPath(import.meta.url)), "..");
const iconsDir = join(projectDir, "src-tauri", "icons");
const appIcon = join(iconsDir, "app-icon.png");
const trayTemplate = join(iconsDir, "tray-template.rgba");

const TRAY_TEMPLATE_SIZE = 44;
const SUPERSAMPLING = 4;

// Geometria in coordinate unitarie (u verso destra, v verso il basso).
const DISC_RADIUS = 0.46;
const T_BAR = { u0: 0.2, u1: 0.8, v0: 0.25, v1: 0.39 };
const T_STEM = { u0: 0.43, u1: 0.57, v0: 0.25, v1: 0.77 };

const inDisc = (u, v) => (u - 0.5) ** 2 + (v - 0.5) ** 2 <= DISC_RADIUS ** 2;
const inRect = ({ u0, u1, v0, v1 }) => (u, v) => u >= u0 && u <= u1 && v >= v0 && v <= v1;
const inBar = inRect(T_BAR);
const inStem = inRect(T_STEM);

// Copertura di una forma per ogni pixel di un canvas n x n: frazione dei
// sottocampioni che cadono dentro la forma.
function coverage(n, inside) {
  const s = SUPERSAMPLING;
  const alpha = new Float32Array(n * n);
  for (let y = 0; y < n; y += 1) {
    for (let x = 0; x < n; x += 1) {
      let hits = 0;
      for (let j = 0; j < s; j += 1) {
        for (let i = 0; i < s; i += 1) {
          const u = (x + (i + 0.5) / s) / n;
          const v = (y + (j + 0.5) / s) / n;
          if (inside(u, v)) hits += 1;
        }
      }
      alpha[y * n + x] = hits / (s * s);
    }
  }
  return alpha;
}

// Compone gli strati, nell'ordine, sopra il trasparente; uno strato senza
// colore cancella ciò che sta sotto (buco).
function paint(n, layers) {
  const px = new Float32Array(n * n * 4);
  for (const { inside, color } of layers) {
    const srcA = coverage(n, inside);
    for (let p = 0; p < n * n; p += 1) {
      const i = p * 4;
      const outA = color ? srcA[p] + px[i + 3] * (1 - srcA[p]) : px[i + 3] * (1 - srcA[p]);
      for (let c = 0; c < 3; c += 1) {
        px[i + c] = color
          ? (color[c] * srcA[p] + px[i + c] * px[i + 3] * (1 - srcA[p])) / outA
          : px[i + c];
      }
      px[i + 3] = outA;
    }
  }
  return Uint8Array.from(px, (unit) => Math.round(unit * 255));
}

const CRC_TABLE = new Int32Array(256);
for (let n = 0; n < 256; n += 1) {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  CRC_TABLE[n] = c;
}

function crc32(buf) {
  let c = -1;
  for (const byte of buf) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
}

function chunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const typeBuf = Buffer.from(type, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([typeBuf, data])));
  return Buffer.concat([length, typeBuf, data, crc]);
}

// PNG a 8 bit, RGBA, senza interlacciamento, filtro 0 su ogni riga.
function encodePng(n, rgba) {
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(n, 0);
  ihdr.writeUInt32BE(n, 4);
  ihdr.set([8, 6, 0, 0, 0], 8);
  const raw = Buffer.alloc(n * (1 + n * 4));
  for (let y = 0; y < n; y += 1) {
    raw.set(rgba.subarray(y * n * 4, (y + 1) * n * 4), y * (1 + n * 4) + 1);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// 1. Icone segnaposto.
const APP_DISC = [0x24, 0x29, 0x36].map((channel) => channel / 255);
const WHITE = [1, 1, 1];
const BLACK = [0, 0, 0];
const cutout = (inside) => ({ inside, color: null });

mkdirSync(iconsDir, { recursive: true });
writeFileSync(
  appIcon,
  encodePng(1024, paint(1024, [
    { inside: inDisc, color: APP_DISC },
    { inside: inBar, color: WHITE },
    { inside: inStem, color: WHITE },
  ])),
);
writeFileSync(
  trayTemplate,
  paint(TRAY_TEMPLATE_SIZE, [
    { inside: inDisc, color: BLACK },
    cutout(inBar),
    cutout(inStem),
  ]),
);
console.log(`Icone segnaposto scritte in ${iconsDir}`);

// 2. Set di piattaforma con `tauri icon`, attraverso il pnpm che ha lanciato
//    lo script (`npm_execpath`), così da non dipendere dalla shell.
const pnpm = process.env.npm_execpath;
if (!pnpm) {
  console.error("Esegui lo script con `pnpm icons`, così da avere pnpm e la CLI di Tauri a portata.");
  process.exit(1);
}
execFileSync(process.execPath, [pnpm, "exec", "tauri", "icon", appIcon], {
  cwd: projectDir,
  stdio: "inherit",
});

// 3. Via i set mobili, che contengono anche due XML: si rimuove soltanto
//    ciò che `tauri icon` ha appena scritto nelle due cartelle.
function removeTree(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) removeTree(join(dir, entry.name));
    else unlinkSync(join(dir, entry.name));
  }
  rmdirSync(dir);
}
for (const mobile of ["ios", "android"]) {
  removeTree(join(iconsDir, mobile));
}
console.log("Set di icone pronto in src-tauri/icons");
