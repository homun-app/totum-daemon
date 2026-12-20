// Prove delle icone dell'applicazione desktop (DA1): il lettore dei PNG, i
// controlli di `lib/icons.mjs` e, sul repository vero, che il logo è la
// mascotte dell'interfaccia — stessa forma nell'interfaccia, nel logo e nel
// template della barra dei menu —, che ne ha i colori del tema, che sta nella
// griglia delle icone di macOS e che tutte le icone impegnate vengono da lì.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import test from "node:test";

import { Failure } from "./lib/cli.mjs";
import {
  APP_ICON_SIZE,
  ICO_SIZES,
  PLATFORM_ICONS,
  TRAY_TEMPLATE_SIZE,
  appIcon,
  artwork,
  artworkProblems,
  bodyBounds,
  decodePng,
  embeddedPngs,
  eyePoints,
  logoSource,
  mascot,
  place,
  rgb,
  setProblems,
  shape,
  templateOf,
  templateProblems,
  trayTemplate,
  templateSource,
} from "./lib/icons.mjs";
import { appDir, iconsDir } from "./lib/workspace.mjs";

const read = (file) => readFileSync(file);
const text = (file) => readFileSync(file, "utf8");
const logo = artwork(text(logoSource));
const template = artwork(text(templateSource));

// Un PNG a 8 bit, non interlacciato, con il filtro dato su ogni riga, RGB
// oppure RGBA: il contrario del lettore, per provarlo sui cinque filtri.
function pngOf({ width, height, rgba }, { filter = 0, alpha = true } = {}) {
  const channels = alpha ? 4 : 3;
  const stride = width * channels;
  const raw = Buffer.alloc((stride + 1) * height);
  let above = Buffer.alloc(stride);
  for (let y = 0; y < height; y += 1) {
    const line = Buffer.alloc(stride);
    for (let x = 0; x < width; x += 1) {
      for (let c = 0; c < channels; c += 1) line[x * channels + c] = rgba[(y * width + x) * 4 + c];
    }
    raw[y * (stride + 1)] = filter;
    for (let i = 0; i < stride; i += 1) {
      const left = i >= channels ? line[i - channels] : 0;
      const up = above[i];
      const corner = i >= channels ? above[i - channels] : 0;
      const estimate = left + up - corner;
      const distances = [
        Math.abs(estimate - left),
        Math.abs(estimate - up),
        Math.abs(estimate - corner),
      ];
      const paeth = [left, up, corner][distances.indexOf(Math.min(...distances))];
      const predictions = [0, left, up, (left + up) >> 1, paeth];
      raw[y * (stride + 1) + 1 + i] = (line[i] - predictions[filter]) & 0xff;
    }
    above = line;
  }
  const chunk = (type, data) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(data.length);
    const sum = Buffer.alloc(4);
    const name = Buffer.from(type, "latin1");
    sum.writeUInt32BE(crc32(Buffer.concat([name, data])));
    return Buffer.concat([length, name, data, sum]);
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, alpha ? 6 : 2, 0, 0, 0], 8);
  return Buffer.concat([
    read(appIcon).subarray(0, 8),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

// Un'immagine piccola con valori tutti diversi, da un generatore deterministico.
function sample(width = 13, height = 9) {
  const rgba = Buffer.alloc(width * height * 4);
  let state = 42;
  for (let at = 0; at < rgba.length; at += 1) {
    state = (state * 1103515245 + 12345) & 0x7fffffff;
    rgba[at] = state >>> 23;
  }
  return { width, height, rgba };
}

// Una copia dell'immagine con alcuni pixel cambiati: `paint` riceve la copia
// dei pixel.
function tamper(image, paint) {
  const copy = { ...image, rgba: Buffer.from(image.rgba) };
  paint(copy.rgba);
  return copy;
}

test("il lettore riporta i pixel di un PNG con ciascuno dei cinque filtri", () => {
  const image = sample();
  for (let filter = 0; filter <= 4; filter += 1) {
    const decoded = decodePng(pngOf(image, { filter }));
    assert.deepEqual([decoded.width, decoded.height], [image.width, image.height], `filtro ${filter}`);
    assert.deepEqual(decoded.rgba, image.rgba, `filtro ${filter}`);
  }
  // Senza alfa ogni pixel è opaco.
  const opaque = sample(5, 4);
  for (let at = 3; at < opaque.rgba.length; at += 4) opaque.rgba[at] = 255;
  assert.deepEqual(decodePng(pngOf(opaque, { filter: 2, alpha: false })).rgba, opaque.rgba);
});

test("il lettore rifiuta ciò che non è un PNG che sa leggere", () => {
  assert.throws(() => decodePng(Buffer.from("GIF89a")), Failure);
  const png = pngOf(sample(3, 3));
  const corrupt = Buffer.from(png);
  corrupt[corrupt.length - 1] ^= 0xff;
  assert.throws(() => decodePng(corrupt), /CRC del blocco IEND/);
  assert.throws(
    () => decodePng(Buffer.concat([png.subarray(0, 43), png.subarray(48)])),
    /CRC del blocco IDAT/,
  );
  // Un blocco interrotto e un file senza la fine.
  assert.throws(() => decodePng(png.subarray(0, 48)), /blocco finisce oltre il file/);
  assert.throws(() => decodePng(png.subarray(0, png.length - 6)), /senza il blocco IEND/);
  assert.throws(() => embeddedPngs(Buffer.from("nessuna icona")), /non è un \.ico/);
  assert.throws(() => rgb("#e5f63"), /non è un colore/);
  // Un `.ico` senza voci.
  assert.deepEqual(embeddedPngs(Buffer.from([0, 0, 1, 0, 0, 0])), []);
});

test("la mascotte è la stessa nell'interfaccia, nel logo e nel template", () => {
  // La funzione `Mascot` di `Icons.tsx`, dalla sua dichiarazione a quella che
  // segue: il primo percorso è il corpo e, fra i rettangoli, gli occhi aperti
  // sono quelli verticali — chiusi, quando il daemon è fermo, sono bassi.
  const icons = text(join(appDir, "src", "components", "Icons.tsx"));
  const start = icons.indexOf("export function Mascot(");
  assert.notEqual(start, -1);
  const component = icons.slice(start, icons.indexOf("\nexport ", start + 1));
  assert.deepEqual(shape(mascot(component)), shape(logo), "il logo");
  assert.deepEqual(shape(mascot(text(templateSource))), shape(logo), "il template");
  assert.deepEqual(shape(logo)[1], [
    [23, 23, 5, 11, 2.5],
    [36, 23, 5, 11, 2.5],
  ]);
  assert.deepEqual(shape(mascot("<svg></svg>")), [null, []]);
  // Gli occhi chiusi — bassi — non sono gli occhi del logo.
  assert.deepEqual(mascot('<rect x="23" y="28" width="5" height="3" rx="1.5" />').eyes, []);
});

test("il logo ha i colori del tema scuro", () => {
  // Nel blocco del tema scuro di `styles.css`: la mascotte è lime soltanto lì.
  const css = text(join(appDir, "src", "styles.css"));
  const dark = css.slice(css.indexOf(':root[data-theme="dark"] {'));
  const block = dark.slice(0, dark.indexOf("}"));
  const token = (name) => new RegExp(`--${name}:\\s*(#[0-9a-fA-F]{6})`).exec(block)?.[1].toLowerCase();
  assert.equal(logo.body.fill.toLowerCase(), token("color-accent"));
  assert.deepEqual(
    logo.eyes.map((eye) => eye.fill.toLowerCase()),
    [token("color-on-accent"), token("color-on-accent")],
  );
  // Il template è nero: il colore lo mette il sistema.
  const black = ["#000000", "#000000", "#000000"];
  assert.deepEqual([template.body.fill, ...template.eyes.map((eye) => eye.fill)], black);
  assert.throws(() => artwork('<svg viewBox="0 0 1 1"></svg>'), /non ha il corpo/);
  assert.throws(() => artwork(text(logoSource).replaceAll('fill="#0d0e09"', "")), /non ha il colore/);
});

test("il logo sta nella griglia delle icone di macOS e il template nella barra", () => {
  // Il corpo dell'icona, largo 844 dei 1024 pixel con 90 di margine per lato:
  // la misura delle icone tonde accanto al corpo di 824 delle icone a riquadro.
  const icon = bodyBounds(logo.viewBox, APP_ICON_SIZE);
  assert.deepEqual([icon.left, icon.top, icon.width, icon.height].map(Math.round), [90, 90, 844, 844]);
  // Nel template, largo 36 dei 44 pixel: 18 punti dei 22 della barra.
  const tray = bodyBounds(template.viewBox, TRAY_TEMPLATE_SIZE);
  assert.deepEqual([tray.left, tray.top, tray.width, tray.height].map(Math.round), [4, 4, 36, 36]);
});

test("le icone impegnate vengono dal logo", () => {
  // L'icona dell'applicazione, resa dal sorgente.
  const icon = decodePng(read(appIcon));
  assert.deepEqual(artworkProblems(icon, logo, APP_ICON_SIZE), []);
  // Il set di piattaforma: nella cartella ci sono l'icona dell'applicazione e
  // quelle che `tauri icon` ne ricava, con le misure che i pacchetti si aspettano.
  const pngs = readdirSync(iconsDir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && entry.name.endsWith(".png"))
    .map((entry) => entry.name);
  assert.deepEqual(pngs.sort(), ["app-icon.png", ...Object.keys(PLATFORM_ICONS)].sort());
  for (const [name, size] of Object.entries(PLATFORM_ICONS)) {
    assert.deepEqual(setProblems(decodePng(read(join(iconsDir, name))), logo, size), [], name);
  }
  // L'`.ico`: le sei voci, dalla barra al menu Start.
  const ico = embeddedPngs(read(join(iconsDir, "icon.ico")));
  const sizeOf = (entry) => Number.parseInt(entry.name, 10);
  assert.deepEqual(ico.map(sizeOf), [...ICO_SIZES]);
  for (const entry of ico) {
    assert.deepEqual(setProblems(decodePng(entry.png), logo, sizeOf(entry)), [], entry.name);
  }
  // L'`.icns`: le otto immagini PNG, da 32 a 1024 pixel, comprese quelle a 2x.
  const icns = embeddedPngs(read(join(iconsDir, "icon.icns")));
  assert.deepEqual(
    icns.map((entry) => entry.name).sort(),
    ["ic07", "ic08", "ic09", "ic10", "ic11", "ic12", "ic13", "ic14"].sort(),
  );
  for (const entry of icns) {
    const image = decodePng(entry.png);
    assert.deepEqual(setProblems(image, logo, image.width), [], entry.name);
  }
});

test("il template della barra dei menu è la mascotte nera con gli occhi come buchi", () => {
  const image = { width: TRAY_TEMPLATE_SIZE, height: TRAY_TEMPLATE_SIZE, rgba: read(trayTemplate) };
  assert.deepEqual(templateProblems(image, template, TRAY_TEMPLATE_SIZE), []);
});

test("i controlli vedono ciò che non è il logo", () => {
  const icon = decodePng(read(appIcon));
  const inIcon = place(logo.viewBox, APP_ICON_SIZE);
  // Un occhio color corpo.
  const [eye] = eyePoints(logo).map((point) => inIcon(...point).map(Math.floor));
  const painted = tamper(icon, (rgba) => {
    rgba.set([...rgb(logo.body.fill), 255], (eye[1] * icon.width + eye[0]) * 4);
  });
  assert.deepEqual(artworkProblems(painted, logo, APP_ICON_SIZE), [
    "l'occhio in 25.5,28.5 è #e5f630ff, non #0d0e09ff",
  ]);
  // Un angolo pieno, una misura sbagliata, il corpo che non arriva in alto.
  const corner = tamper(icon, (rgba) => (rgba[3] = 1));
  assert.deepEqual(artworkProblems(corner, logo, APP_ICON_SIZE), ["l'angolo non è trasparente"]);
  assert.deepEqual(artworkProblems({ ...icon, width: 512 }, logo, APP_ICON_SIZE), [
    "l'immagine è 512×1024, non 1024×1024",
  ]);
  const short = tamper(icon, (rgba) => rgba.fill(0, 0, icon.width * 4 * 120));
  assert.deepEqual(artworkProblems(short, logo, APP_ICON_SIZE), [
    "il bordo superiore del corpo è a 120",
  ]);
  // Un'immagine vuota.
  const empty = { width: 2, height: 2, rgba: Buffer.alloc(16) };
  assert.deepEqual(artworkProblems(empty, logo, 2), [
    "il corpo in 32,44 è #00000000, non #e5f630ff",
    "il corpo in 16,32 è #00000000, non #e5f630ff",
    "il corpo in 32,28.5 è #00000000, non #e5f630ff",
    "l'occhio in 25.5,28.5 è #00000000, non #0d0e09ff",
    "l'occhio in 38.5,28.5 è #00000000, non #0d0e09ff",
    "l'immagine è vuota",
  ]);
  assert.deepEqual(setProblems(empty, logo, 2), [
    "non ha il colore del corpo",
    "non ha un pixel scuro: gli occhi",
    "l'immagine è vuota",
  ]);
  assert.deepEqual(setProblems({ ...empty, width: 3 }, logo, 2), ["l'immagine è 3×2, non 2×2"]);
  // Il template: un occhio pieno, un pixel non nero, un file corto.
  const tray = { width: TRAY_TEMPLATE_SIZE, height: TRAY_TEMPLATE_SIZE, rgba: read(trayTemplate) };
  const inTray = place(template.viewBox, TRAY_TEMPLATE_SIZE);
  const [hole] = eyePoints(template).map((point) => inTray(...point).map(Math.floor));
  const filled = tamper(tray, (rgba) => {
    rgba[(hole[1] * tray.width + hole[0]) * 4 + 3] = 255;
  });
  assert.deepEqual(templateProblems(filled, template, TRAY_TEMPLATE_SIZE), [
    "l'occhio in 25.5,28.5 non è un buco",
  ]);
  const grey = tamper(tray, (rgba) => (rgba[0] = 1));
  assert.deepEqual(templateProblems(grey, template, TRAY_TEMPLATE_SIZE), ["un pixel non è nero"]);
  const truncated = { ...tray, rgba: tray.rgba.subarray(0, 100) };
  assert.deepEqual(templateProblems(truncated, template, TRAY_TEMPLATE_SIZE), [
    "il template ha 100 byte, non 7744",
  ]);
  // Il template è soltanto l'alfa dell'immagine: i colori non contano.
  const colored = { rgba: Buffer.from([255, 0, 0, 128, 0, 255, 0, 0]) };
  assert.deepEqual([...templateOf(colored)], [0, 0, 0, 128, 0, 0, 0, 0]);
});
