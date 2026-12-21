// I colori di `src/styles.css` letti e misurati: la conversione da OKLCH —
// la forma in cui il sito scrive i suoi token — al sRGB, il contrasto WCAG e
// la composizione di un colore trasparente su un fondo. Le prove del tema
// (`theme.test.mjs`) e quelle delle icone (`make-icons.test.mjs`) ne misurano
// i token: il contrasto del testo si verifica con un calcolo, mai a occhio.
// Senza dipendenze.

// La matrice da OKLab a sRGB lineare e quella inversa, da Björn Ottosson
// (https://bottosson.github.io/posts/oklab/); la gamma è quella dello sRGB.
const LINEAR_TO_SRGB = [
  [4.0767416621, -3.3077115913, 0.2309699292],
  [-1.2684380046, 2.6097574011, -0.3413193965],
  [-0.0041960863, -0.7034186147, 1.707614701],
];
const SRGB_TO_LINEAR = [
  [0.4122214708, 0.5363325363, 0.0514459929],
  [0.2119034982, 0.6806995451, 0.1073969566],
  [0.0883024619, 0.2817188376, 0.6299787005],
];

const clamp01 = (value) => Math.min(1, Math.max(0, value));
const compress = (value) => (value <= 0.0031308 ? 12.92 * value : 1.055 * value ** (1 / 2.4) - 0.055);

/**
 * OKLCH — luce da 0 a 1, croma, tonalità in gradi — in sRGB a 8 bit, tre
 * valori da 0 a 255 prima dell'arrotondamento. Fuori gamut i valori restano
 * fuori: chi misura decide.
 */
export function oklchToRgb(lightness, chroma, hue) {
  const radians = (hue * Math.PI) / 180;
  const a = chroma * Math.cos(radians);
  const b = chroma * Math.sin(radians);
  const l = (lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (lightness - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return LINEAR_TO_SRGB.map(([rl, rm, rs]) => 255 * compress(clamp01(rl * l + rm * m + rs * s)));
}

/** Il sRGB a 8 bit di OKLCH, arrotondato, come `#rrggbb`. */
export function oklchToHex(lightness, chroma, hue) {
  return rgbToHex(oklchToRgb(lightness, chroma, hue).map(Math.round));
}

export function hexToRgb(hex) {
  const match = /^#([0-9a-f]{6})$/i.exec(hex.trim());
  if (match === null) {
    throw new Error(`non è un colore a sei cifre: ${hex}`);
  }
  return [0, 2, 4].map((at) => Number.parseInt(match[1].slice(at, at + 2), 16));
}

export function rgbToHex([red, green, blue]) {
  return `#${[red, green, blue].map((value) => value.toString(16).padStart(2, "0")).join("")}`;
}

/**
 * Un colore del foglio di stile nelle forme che i token usano — `#rrggbb`,
 * `rgb(r, g, b)` e `rgba(r, g, b, a)`, `oklch(L C H)` e `oklch(L C H / a)`,
 * con la luce in percentuale o da 0 a 1 — in `{ rgb, alpha }`. Una forma che
 * non si conosce è un errore, così un token nuovo che si scrive in un altro
 * modo lo dice invece di misurare un colore inventato.
 */
export function parseColor(text) {
  const value = text.trim().toLowerCase();
  if (value.startsWith("#")) {
    return { rgb: hexToRgb(value), alpha: 1 };
  }
  const rgba = /^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)\s*(?:[,/]\s*([\d.]+)\s*)?\)$/.exec(value);
  if (rgba !== null) {
    return {
      rgb: [Number(rgba[1]), Number(rgba[2]), Number(rgba[3])],
      alpha: rgba[4] === undefined ? 1 : Number(rgba[4]),
    };
  }
  const oklch = /^oklch\(\s*([\d.]+)%?\s+([\d.]+)\s+([\d.]+)\s*(?:\/\s*([\d.]+)\s*)?\)$/.exec(value);
  if (oklch !== null) {
    const light = Number(oklch[1]);
    return {
      rgb: oklchToRgb(light > 1 ? light / 100 : light, Number(oklch[2]), Number(oklch[3])),
      alpha: oklch[4] === undefined ? 1 : Number(oklch[4]),
    };
  }
  throw new Error(`colore in una forma che non si conosce: ${text}`);
}

/** Un colore trasparente composito su un fondo opaco: il colore che si vede. */
export function composite({ rgb, alpha }, background) {
  return rgb.map((channel, index) => channel * alpha + background[index] * (1 - alpha));
}

/** La luminanza relativa WCAG di un sRGB a 8 bit, anche fuori da 0–255. */
export function luminance([red, green, blue]) {
  const channel = (value) => {
    const scaled = value / 255;
    return scaled <= 0.03928 ? scaled / 12.92 : ((scaled + 0.055) / 1.055) ** 2.4;
  };
  const [r, g, b] = [red, green, blue].map(channel);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** Il rapporto di contrasto WCAG 2.x fra due sRGB: da 1 a 21. */
export function contrast(first, second) {
  const [lighter, darker] = [luminance(first), luminance(second)].sort((a, b) => b - a);
  return (lighter + 0.05) / (darker + 0.05);
}

/** La distanza fra due sRGB in OKLab, ΔEOK: sotto 0,02 due lime sono lo
 * stesso lime; sopra, si distinguono. */
export function deltaEok(first, second) {
  const lab = ([red, green, blue]) => {
    const [r, g, b] = [red, green, blue].map((value) => {
      const scaled = value / 255;
      return scaled <= 0.04045 ? scaled / 12.92 : ((scaled + 0.055) / 1.055) ** 2.4;
    });
    const l = Math.cbrt(SRGB_TO_LINEAR[0][0] * r + SRGB_TO_LINEAR[0][1] * g + SRGB_TO_LINEAR[0][2] * b);
    const m = Math.cbrt(SRGB_TO_LINEAR[1][0] * r + SRGB_TO_LINEAR[1][1] * g + SRGB_TO_LINEAR[1][2] * b);
    const s = Math.cbrt(SRGB_TO_LINEAR[2][0] * r + SRGB_TO_LINEAR[2][1] * g + SRGB_TO_LINEAR[2][2] * b);
    return [
      0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
      1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
      0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ];
  };
  return Math.hypot(...lab(first).map((value, index) => value - lab(second)[index]));
}
