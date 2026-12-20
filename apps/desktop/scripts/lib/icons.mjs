// Le icone dell'applicazione desktop (DA1). Il logo di Totum è la mascotte
// dell'interfaccia: `src-tauri/icons/source/totum.svg` la mette nella griglia
// delle icone di macOS ed è la sorgente dell'icona dell'applicazione,
// `source/tray-template.svg` è l'immagine template della barra dei menu di
// macOS. Qui si leggono i sorgenti, si decodificano i PNG che la CLI di Tauri
// scrive e si controllano le icone: `make-icons.mjs` appena le ha rese, le
// prove su quelle impegnate. Senza dipendenze: zlib di Node.

import { join } from "node:path";
import { crc32, inflateSync } from "node:zlib";

import { Failure } from "./cli.mjs";
import { iconsDir } from "./workspace.mjs";

// I sorgenti, in `source/`, e i due file che `make-icons.mjs` scrive.
const sourceDir = join(iconsDir, "source");
export const logoSource = join(sourceDir, "totum.svg");
export const templateSource = join(sourceDir, "tray-template.svg");
export const appIcon = join(iconsDir, "app-icon.png");
export const trayTemplate = join(iconsDir, "tray-template.rgba");

// `app-icon.png` è il quadrato da cui `tauri icon` scrive il set di
// piattaforma. `tray-template.rgba` è RGBA grezzo — quattro byte per pixel,
// righe dall'alto in basso —: `src-tauri/src/tray/mod.rs` lo incorpora con
// `TEMPLATE_SIZE`, cioè 22 punti a 2x, e una sola immagine vale per ogni
// scala, perché il sistema la riduce dove basta.
export const APP_ICON_SIZE = 1024;
export const TRAY_TEMPLATE_SIZE = 44;

// Le icone che `tauri icon` scrive da `app-icon.png` e la misura di ciascuna:
// `tauri.conf.json` ne elenca tre e i pacchetti dei tre sistemi leggono le
// altre — le icone hicolor del `.deb` e dell'AppImage, i loghi di Windows.
export const PLATFORM_ICONS = Object.freeze({
  "32x32.png": 32,
  "64x64.png": 64,
  "128x128.png": 128,
  "128x128@2x.png": 256,
  "icon.png": 512,
  "Square30x30Logo.png": 30,
  "Square44x44Logo.png": 44,
  "Square71x71Logo.png": 71,
  "Square89x89Logo.png": 89,
  "Square107x107Logo.png": 107,
  "Square142x142Logo.png": 142,
  "Square150x150Logo.png": 150,
  "Square284x284Logo.png": 284,
  "Square310x310Logo.png": 310,
  "StoreLogo.png": 50,
});

// Le voci dell'`.ico`, dalla più piccola: il sistema sceglie quella della sua
// misura — la barra, la barra delle applicazioni, il menu Start.
export const ICO_SIZES = Object.freeze([16, 24, 32, 48, 64, 256]);

const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

// I tipi di colore di un PNG a 8 bit che si leggono: RGB e RGBA.
const CHANNELS = { 2: 3, 6: 4 };

const isPng = (data) => data.length >= 8 && data.subarray(0, 8).equals(PNG_SIGNATURE);

// Il colore di `#rrggbb`: `[r, g, b]`.
export function rgb(hex) {
  if (!/^#[0-9a-fA-F]{6}$/.test(hex)) {
    throw new Failure(`"${hex}" non è un colore #rrggbb`);
  }
  return [1, 3, 5].map((at) => Number.parseInt(hex.slice(at, at + 2), 16));
}

// Un'immagine decodificata: `width`, `height` e i pixel, RGBA grezzo.
//
// Legge i PNG a 8 bit, RGB oppure RGBA, non interlacciati, con i cinque filtri
// della specifica: tutto ciò che la CLI di Tauri scrive. Ogni blocco è
// controllato nel suo CRC.
export function decodePng(png) {
  if (!isPng(png)) throw new Failure("non è un PNG");
  let width = 0;
  let height = 0;
  let channels = 0;
  let ended = false;
  const blocks = [];
  for (let offset = 8; offset + 12 <= png.length; ) {
    const length = png.readUInt32BE(offset);
    const end = offset + 8 + length;
    if (end + 4 > png.length) throw new Failure("PNG: un blocco finisce oltre il file");
    const type = png.toString("latin1", offset + 4, offset + 8);
    const data = png.subarray(offset + 8, end);
    if (crc32(png.subarray(offset + 4, end)) !== png.readUInt32BE(end)) {
      throw new Failure(`PNG: il CRC del blocco ${type} non corrisponde`);
    }
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      channels = CHANNELS[data[9]];
      const depth = data[8];
      const interlaced = data[12];
      if (depth !== 8 || interlaced !== 0 || channels === undefined || width === 0 || height === 0) {
        throw new Failure("PNG: non è a 8 bit, RGB o RGBA e non interlacciato");
      }
    } else if (type === "IDAT") blocks.push(data);
    else if (type === "IEND") {
      ended = true;
      break;
    }
    offset = end + 4;
  }
  if (!ended) throw new Failure("PNG: il file finisce senza il blocco IEND");
  if (channels === 0) throw new Failure("PNG: manca il blocco IHDR");
  const stride = width * channels;
  let raw;
  try {
    raw = inflateSync(Buffer.concat(blocks));
  } catch {
    throw new Failure("PNG: i pixel non si decomprimono");
  }
  if (raw.length !== (stride + 1) * height) {
    throw new Failure("PNG: i pixel sono meno di quanti l'intestazione dichiara");
  }
  const rgba = Buffer.alloc(width * height * 4);
  let above = Buffer.alloc(stride);
  for (let y = 0; y < height; y += 1) {
    const line = Buffer.from(raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
    unfilter(raw[y * (stride + 1)], line, above, channels);
    for (let x = 0; x < width; x += 1) {
      const from = x * channels;
      const to = (y * width + x) * 4;
      rgba[to] = line[from];
      rgba[to + 1] = line[from + 1];
      rgba[to + 2] = line[from + 2];
      rgba[to + 3] = channels === 4 ? line[from + 3] : 255;
    }
    above = line;
  }
  return { width, height, rgba };
}

// Invertisce sulla riga il filtro che ne precede il primo byte (la specifica
// PNG, filtri da 0 a 4): `above` è la riga già ricostruita che sta sopra e
// `channels` i byte per pixel.
function unfilter(type, line, above, channels) {
  for (let i = 0; i < line.length; i += 1) {
    const left = i >= channels ? line[i - channels] : 0;
    const up = above[i];
    const corner = i >= channels ? above[i - channels] : 0;
    let prediction = 0;
    switch (type) {
      case 1:
        prediction = left;
        break;
      case 2:
        prediction = up;
        break;
      case 3:
        prediction = (left + up) >> 1;
        break;
      case 4: {
        // Paeth: il più vicino dei tre alla stima `left + up - corner`.
        const estimate = left + up - corner;
        const toLeft = Math.abs(estimate - left);
        const toUp = Math.abs(estimate - up);
        const toCorner = Math.abs(estimate - corner);
        prediction = toLeft <= toUp && toLeft <= toCorner ? left : toUp <= toCorner ? up : corner;
        break;
      }
      case 0:
        break;
      default:
        throw new Failure(`PNG: il filtro ${type} non esiste`);
    }
    line[i] = (line[i] + prediction) & 0xff;
  }
}

// Le immagini PNG dentro un `.ico` oppure un `.icns`, ciascuna come `{ name,
// png }`: la misura come nome nell'`.ico`, il tipo ICNS nel `.icns`. La CLI di
// Tauri scrive le prime come PNG e `iconutil` — è lui che compone l'`.icns` su
// macOS — le seconde da 32 pixel in su; le due grezze a 16 e 32 pixel
// dell'`.icns`, con le loro maschere, qui non si leggono.
export function embeddedPngs(file) {
  const images = [];
  if (file.length >= 8 && file.toString("latin1", 0, 4) === "icns") {
    for (let offset = 8; offset + 8 <= file.length; ) {
      const length = file.readUInt32BE(offset + 4);
      if (length < 8) throw new Failure("ICNS: un blocco senza lunghezza");
      const data = file.subarray(offset + 8, offset + length);
      if (isPng(data)) {
        images.push({ name: file.toString("latin1", offset, offset + 4), png: data });
      }
      offset += length;
    }
    return images;
  }
  if (file.length >= 6 && file.readUInt16LE(0) === 0 && file.readUInt16LE(2) === 1) {
    const count = file.readUInt16LE(4);
    for (let index = 0; index < count; index += 1) {
      const entry = 6 + 16 * index;
      const start = file.readUInt32LE(entry + 12);
      const data = file.subarray(start, start + file.readUInt32LE(entry + 8));
      const side = [file[entry] || 256, file[entry + 1] || 256];
      if (isPng(data)) images.push({ name: side.join("x"), png: data });
    }
    return images;
  }
  throw new Failure("non è un .ico né un .icns");
}

// Gli attributi di un elemento di un sorgente SVG oppure JSX: i numeri come
// numeri, il resto — `d`, `fill`, `className` — come testo.
function element(tag) {
  const attributes = {};
  for (const [, key, value] of tag.matchAll(/([\w:-]+)="([^"]*)"/g)) {
    attributes[key] = /^-?\d+(?:\.\d+)?$/.test(value) ? Number(value) : value;
  }
  return attributes;
}

// La mascotte in un sorgente — `totum.svg`, `tray-template.svg` oppure la
// funzione `Mascot` di `Icons.tsx` —: il primo percorso, che è il corpo, e gli
// occhi aperti, cioè i rettangoli verticali: quelli chiusi, quando il daemon
// è fermo, sono bassi. Dove l'elemento manca, `null`.
export function mascot(source) {
  const path = /<path\s[^>]*>/.exec(source);
  const eyes = [...source.matchAll(/<rect\s[^>]*>/g)]
    .map((match) => element(match[0]))
    .filter((rect) => rect.height > rect.width);
  return { body: path === null ? null : element(path[0]), eyes };
}

// La forma della mascotte in un sorgente, per confrontarla fra interfaccia,
// logo e template: il percorso del corpo e, per ogni occhio, posizione, misure
// e raggio.
export function shape(drawing) {
  return [
    drawing.body?.d ?? null,
    drawing.eyes.map((eye) => [eye.x, eye.y, eye.width, eye.height, eye.rx]),
  ];
}

// Un sorgente dell'icona — `totum.svg` oppure `tray-template.svg` —: la
// mascotte con i suoi colori e la finestra in cui sta, cioè il `viewBox`
// (l'origine e la misura, in unità del quadrato di 64). Un `Failure` dice
// cosa manca.
export function artwork(svg) {
  const drawing = mascot(svg);
  const box = /viewBox="([^"]+)"/.exec(svg);
  const viewBox = box === null ? null : box[1].split(/[\s,]+/).map(Number);
  const parts = drawing.body === null ? [] : [drawing.body, ...drawing.eyes];
  if (parts.length !== 3 || viewBox?.length !== 4 || viewBox.some(Number.isNaN)) {
    throw new Failure("il sorgente non ha il corpo, i due occhi e il viewBox");
  }
  if (parts.some((part) => typeof part.fill !== "string")) {
    throw new Failure("un elemento del sorgente non ha il colore");
  }
  return { viewBox, body: drawing.body, eyes: drawing.eyes };
}

// Il punto dell'immagine, in pixel, di un punto del quadrato della mascotte:
// `size` è il lato dell'immagine.
export function place(viewBox, size) {
  const [x, y, width, height] = viewBox;
  return (u, v) => [(u - x) * (size / width), (v - y) * (size / height)];
}

// Il pixel `[r, g, b, a]` di un'immagine RGBA in `x`, `y` interi.
function pixel(image, x, y) {
  const at = (y * image.width + x) * 4;
  return [...image.rgba.subarray(at, at + 4)];
}

// Se l'immagine ha un pixel di quel colore, opaco.
function hasColor(image, [r, g, b]) {
  for (let at = 0; at + 3 < image.rgba.length; at += 4) {
    const [red, green, blue, alpha] = image.rgba.subarray(at, at + 4);
    if (alpha === 255 && red === r && green === g && blue === b) return true;
  }
  return false;
}

// Il rettangolo dei pixel con alfa almeno della metà — il corpo disegnato —:
// `{ left, top, width, height }`, oppure `null` se non ce n'è.
function opaqueBounds(image) {
  let left = image.width;
  let top = image.height;
  let right = -1;
  let bottom = -1;
  for (let at = 0; at < image.rgba.length; at += 4) {
    if (image.rgba[at + 3] < 128) continue;
    const index = at / 4;
    const x = index % image.width;
    const y = Math.floor(index / image.width);
    left = Math.min(left, x);
    top = Math.min(top, y);
    right = Math.max(right, x);
    bottom = Math.max(bottom, y);
  }
  return right < left
    ? null
    : { left, top, width: right - left + 1, height: bottom - top + 1 };
}

// I punti del quadrato della mascotte che sono corpo attorno agli occhi:
// sotto di loro, a sinistra e tra i due.
const BODY_POINTS = [
  [32, 44],
  [16, 32],
  [32, 28.5],
];

// I centri degli occhi, come punti del quadrato della mascotte.
export const eyePoints = (art) =>
  art.eyes.map((eye) => [eye.x + eye.width / 2, eye.y + eye.height / 2]);

// Il rettangolo che il corpo occupa in un'immagine di lato `size`: il
// percorso va da 9 a 55 in entrambe le direzioni del quadrato.
export function bodyBounds(viewBox, size) {
  const at = place(viewBox, size);
  const [left, top] = at(9, 9);
  const [right, bottom] = at(55, 55);
  return { left, top, width: right - left, height: bottom - top };
}

const same = (a, b) => a.length === b.length && a.every((value, index) => value === b[index]);

const hex = (values) => `#${values.map((value) => value.toString(16).padStart(2, "0")).join("")}`;

function sizeProblems(image, size) {
  return image.width === size && image.height === size
    ? []
    : [`l'immagine è ${image.width}×${image.height}, non ${size}×${size}`];
}

function cornerProblems(image) {
  return pixel(image, 0, 0)[3] === 0 ? [] : ["l'angolo non è trasparente"];
}

// Il corpo disegnato fuori dal rettangolo atteso, oltre la tolleranza data in
// pixel su ogni bordo.
function misplacedBounds(image, expected, tolerance) {
  const found = opaqueBounds(image);
  if (found === null) return ["l'immagine è vuota"];
  const edges = [
    ["sinistro", found.left, expected.left],
    ["superiore", found.top, expected.top],
    ["destro", found.left + found.width, expected.left + expected.width],
    ["inferiore", found.top + found.height, expected.top + expected.height],
  ];
  return edges
    .filter(([, at, wanted]) => Math.abs(at - wanted) > tolerance)
    .map(([edge, at]) => `il bordo ${edge} del corpo è a ${at}`);
}

// I difetti di un'immagine resa da un sorgente dell'icona, al lato `size`:
// la misura, l'angolo trasparente, il corpo e gli occhi col loro colore nei
// loro punti e il corpo che occupa il posto che il `viewBox` gli dà, a un
// pixel di tolleranza per lato.
export function artworkProblems(image, art, size) {
  const problems = sizeProblems(image, size);
  if (problems.length > 0) return problems;
  const at = place(art.viewBox, size);
  const body = [...rgb(art.body.fill), 255];
  const eyes = [...rgb(art.eyes[0].fill), 255];
  const colored = (point, color, what) => {
    const [x, y] = at(...point).map(Math.floor);
    const found = pixel(image, x, y);
    if (same(found, color)) return [];
    return [`${what} in ${point.join(",")} è ${hex(found)}, non ${hex(color)}`];
  };
  return [
    ...cornerProblems(image),
    ...BODY_POINTS.flatMap((point) => colored(point, body, "il corpo")),
    ...eyePoints(art).flatMap((point) => colored(point, eyes, "l'occhio")),
    ...misplacedBounds(image, bodyBounds(art.viewBox, size), 1),
  ];
}

// L'immagine template dal PNG reso da `tray-template.svg`: nera, con il solo
// canale alfa dell'immagine — una template porta soltanto la forma, e il
// sistema la ricolora.
export function templateOf(image) {
  const template = Buffer.from(image.rgba);
  for (let at = 0; at < template.length; at += 4) template.fill(0, at, at + 3);
  return template;
}

// I difetti dell'immagine template della barra dei menu, al lato `size`: nera
// su trasparente, il corpo pieno e gli occhi come buchi nei loro punti, il
// corpo al posto che il `viewBox` gli dà.
export function templateProblems(image, art, size) {
  const problems = sizeProblems(image, size);
  if (problems.length > 0) return problems;
  const bytes = size * size * 4;
  if (image.rgba.length !== bytes) {
    return [`il template ha ${image.rgba.length} byte, non ${bytes}`];
  }
  const black = image.rgba.every((value, at) => at % 4 === 3 || value === 0);
  const at = place(art.viewBox, size);
  const alpha = (point) => pixel(image, ...at(...point).map(Math.floor))[3];
  const faint = BODY_POINTS.filter((point) => alpha(point) !== 255);
  const filled = eyePoints(art).filter((point) => alpha(point) !== 0);
  return [
    ...(black ? [] : ["un pixel non è nero"]),
    ...cornerProblems(image),
    ...faint.map((point) => `il corpo in ${point.join(",")} non è pieno`),
    ...filled.map((point) => `l'occhio in ${point.join(",")} non è un buco`),
    ...misplacedBounds(image, bodyBounds(art.viewBox, size), 1),
  ];
}

// I difetti di una delle icone che `tauri icon` ricava dall'icona
// dell'applicazione, al lato `size`: ridotta, i colori non sono più esatti ai
// bordi e gli occhi, piccoli, si mescolano al corpo. Si chiede che la misura
// sia quella, l'angolo trasparente, il colore del corpo ancora intero in un
// pixel, un pixel scuro — gli occhi — e il corpo al suo posto, a un pixel e
// mezzo di tolleranza per bordo.
export function setProblems(image, art, size) {
  const problems = sizeProblems(image, size);
  if (problems.length > 0) return problems;
  const body = rgb(art.body.fill);
  const light = body.reduce((sum, value) => sum + value, 0);
  const dark = image.rgba.some((value, at) => {
    if (at % 4 !== 0 || image.rgba[at + 3] !== 255) return false;
    return value + image.rgba[at + 1] + image.rgba[at + 2] < light / 3;
  });
  return [
    ...cornerProblems(image),
    ...(hasColor(image, body) ? [] : ["non ha il colore del corpo"]),
    ...(dark ? [] : ["non ha un pixel scuro: gli occhi"]),
    ...misplacedBounds(image, bodyBounds(art.viewBox, size), 1.5),
  ];
}
