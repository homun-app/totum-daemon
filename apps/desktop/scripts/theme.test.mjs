// I colori del tema, misurati: i token del marchio sono quelli del sito
// (homun.app/totum) e giungono a pulsanti, mascotte, indicatori, interruttori
// e collegamenti; il contrasto del testo è almeno AA (4,5:1) in entrambi i
// temi, su ogni superficie dove quel testo sta, calcolato e non visto; e del
// terracotta che era l'accento resta soltanto il colore di Claude Code, che è
// il colore di Claude Code e non un accento di Totum.

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { composite, contrast, deltaEok, oklchToHex, parseColor } from "./lib/color.mjs";
import { appDir } from "./lib/workspace.mjs";

const css = readFileSync(join(appDir, "src", "styles.css"), "utf8");
const LIGHT = ":root";
const DARK = ':root[data-theme="dark"]';

/** Il blocco di un selettore: dalla sua apertura alla prima chiusura. */
function block(selector) {
  const start = css.indexOf(`${selector} {`);
  assert.notEqual(start, -1, `${selector} manca da styles.css`);
  return css.slice(start, css.indexOf("}", start));
}

/** I token di un blocco, nome e valore così com'è scritti. */
function declarations(text) {
  return new Map(
    [...text.matchAll(/(--[a-z0-9-]+):\s*([^;]+);/g)].map((match) => [match[1], match[2]]),
  );
}

/** Un tema: i token del tema chiaro con sopra quelli del blocco dato, con
 * `var(--x)` risolto sul tema stesso. */
function theme(selector) {
  const light = declarations(block(LIGHT));
  const own = selector === LIGHT ? light : new Map([...light, ...declarations(block(selector))]);
  const resolve = (name, seen = new Set()) => {
    const value = own.get(name);
    assert.notEqual(value, undefined, `${name} manca dal tema ${selector}`);
    const reference = /^var\((--[a-z0-9-]+)\)$/.exec(value.trim());
    if (reference === null) {
      return value;
    }
    assert.ok(!seen.has(name), `${name} si riferisce a se stesso`);
    return resolve(reference[1], new Set([...seen, name]));
  };
  return { selector, resolve, color: (name) => parseColor(resolve(name)) };
}

/** Il colore di un fondo del tema: se trasparente, composito sulle schede. */
function background(current, name) {
  const back = current.color(name);
  return back.alpha < 1 ? composite(back, current.color("--color-surface").rgb) : back.rgb;
}

/** Il colore di un testo del tema: se trasparente, composito sul suo fondo. */
function foreground(current, name, behind) {
  const front = current.color(name);
  return front.alpha < 1 ? composite(front, behind) : front.rgb;
}

/** Le regole di un selettore, per vedere quale token usa. */
function rule(selector) {
  const start = css.indexOf(`\n${selector} {`);
  assert.notEqual(start, -1, `${selector} manca da styles.css`);
  return css.slice(start, css.indexOf("}", start));
}

test("la conversione da OKLCH è quella di OKLab e il contrasto quello della WCAG", () => {
  // I riferimenti sono esterni al foglio di stile: il bianco e il nero, il
  // rosso dello sRGB in OKLCH (Björn Ottosson) e i due grigi noti per il
  // contrasto — `#767676` è il grigio più chiaro che ancora arriva ad AA sul
  // bianco, `#595959` è esattamente 7:1.
  assert.equal(oklchToHex(1, 0, 0), "#ffffff");
  assert.equal(oklchToHex(0, 0, 0), "#000000");
  assert.equal(oklchToHex(0.627955, 0.257683, 29.2338), "#ff0000");
  const white = [255, 255, 255];
  const black = [0, 0, 0];
  assert.equal(contrast(white, black).toFixed(2), "21.00");
  assert.equal(contrast(parseColor("#767676").rgb, white).toFixed(2), "4.54");
  assert.equal(contrast(parseColor("#595959").rgb, white).toFixed(1), "7.0");
  // Le forme dei token, compresa l'alfa.
  assert.deepEqual(parseColor("rgba(0, 0, 0, 0.32)"), { rgb: [0, 0, 0], alpha: 0.32 });
  assert.deepEqual(parseColor("rgb(12, 34, 56)"), parseColor("#0c2238"));
  assert.deepEqual(parseColor("rgb(12 34 56)"), parseColor("#0c2238"));
  assert.deepEqual(parseColor("oklch(65% .16 70)").rgb.map(Math.round), parseColor("#cb7a00").rgb);
  assert.equal(parseColor("oklch(29% 0.02 264 / 0.11)").alpha, 0.11);
  assert.throws(() => parseColor("hsl(10 20% 30%)"), /forma che non si conosce/);
  assert.throws(() => parseColor("#fff"), /sei cifre/);
  // Un colore trasparente sul fondo, e due lime che si distinguono.
  assert.deepEqual(composite({ rgb: [0, 0, 0], alpha: 0.5 }, white), [127.5, 127.5, 127.5]);
  assert.ok(deltaEok(parseColor("#e5f630").rgb, parseColor("#e5f630").rgb) < 0.001);
  assert.ok(deltaEok(parseColor("#e5f630").rgb, parseColor("#c3f820").rgb) > 0.02);
});

test("i token del marchio sono quelli del sito", () => {
  for (const selector of [LIGHT, DARK]) {
    const current = theme(selector);
    // `--brand-totum-bright`, `--brand-totum`, `--signal-amber` e
    // `--destructive`, come il sito li scrive.
    assert.equal(current.resolve("--brand-totum-bright"), "oklch(91% 0.22 124)");
    assert.equal(current.resolve("--brand-totum"), "oklch(50% 0.145 124)");
    assert.equal(current.resolve("--signal-amber"), "oklch(65% 0.16 70)");
    assert.equal(current.resolve("--destructive"), "oklch(56% 0.2 24)");
  }
  // L'esadecimale è la loro conversione in sRGB.
  const light = theme(LIGHT);
  assert.deepEqual(light.color("--brand-totum-bright").rgb.map(Math.round), [195, 248, 32]);
  assert.deepEqual(light.color("--brand-totum").rgb.map(Math.round), [82, 111, 0]);
  assert.deepEqual(light.color("--signal-amber").rgb.map(Math.round), [203, 122, 0]);
  assert.deepEqual(light.color("--destructive").rgb.map(Math.round), [208, 43, 52]);
});

test("il marchio arriva a pulsanti, mascotte, indicatori, interruttori e collegamenti", () => {
  const light = theme(LIGHT);
  const dark = theme(DARK);
  // Nel tema chiaro l'accento è il lime del sito e ciò che si legge
  // dell'accento — i collegamenti — è il verde del sito: il lime su un fondo
  // chiaro non si legge.
  assert.deepEqual(light.color("--color-accent").rgb, light.color("--brand-totum-bright").rgb);
  assert.deepEqual(light.color("--color-accent-text").rgb, light.color("--brand-totum").rgb);
  // Nel tema scuro l'accento resta il lime della bozza, lime su nero come
  // nell'app del telefono.
  assert.deepEqual(dark.color("--color-accent").rgb, parseColor("#e5f630").rgb);
  // Sopra il lime c'è l'inchiostro scuro, mai il bianco: il bianco sul lime
  // del sito è 1,25:1.
  assert.ok(contrast([255, 255, 255], light.color("--color-accent").rgb) < 1.5);
  for (const current of [light, dark]) {
    assert.ok(
      contrast(current.color("--color-on-accent").rgb, current.color("--color-accent").rgb) >= 4.5,
    );
  }
  // Gli elementi leggono i token, non un colore scritto a mano.
  for (const [selector, token] of [
    [".button--primary", "var\\(--color-accent\\)"],
    [".button--primary", "var\\(--color-on-accent\\)"],
    [".mascot__eye", "var\\(--color-on-accent\\)"],
    [".welcome__dot--active", "var\\(--color-accent\\)"],
    [".switch:checked", "var\\(--color-accent\\)"],
    [".linkbutton--accent", "var\\(--color-accent-text\\)"],
    // I glifi e le linee dell'accento su un fondo chiaro: si leggono come i
    // collegamenti.
    [".pairing__ring", "var\\(--color-accent-text\\)"],
    [".setup__tile", "var\\(--color-accent-text\\)"],
    [".agentRow--connectable", "var\\(--color-accent-text\\)"],
  ]) {
    assert.match(rule(selector), new RegExp(token), `${selector} non usa ${token}`);
  }
});

test("il testo ha contrasto AA in entrambi i temi, su ogni superficie dove sta", () => {
  // Il testo sopra un fondo: 4,5:1 (WCAG 2.2, 1.4.3). Le superfici sono quelle
  // del tema — le schede, la finestra, la barra laterale, i fogli — e le tinte
  // appena accennate dove un testo colorato sta dentro.
  const text = [
    ["--color-text", ["--color-surface", "--color-background", "--color-sidebar", "--color-raised"]],
    ["--color-text-high", ["--color-surface", "--color-sidebar", "--color-raised"]],
    [
      "--color-text-secondary",
      ["--color-surface", "--color-background", "--color-sidebar", "--color-raised"],
    ],
    [
      "--color-text-muted",
      ["--color-surface", "--color-background", "--color-sidebar", "--color-raised"],
    ],
    ["--color-accent-text", ["--color-surface", "--color-background", "--color-accent-soft"]],
    ["--color-attention-text", ["--color-surface", "--color-background", "--color-attention-soft"]],
    ["--color-running", ["--color-surface", "--color-raised", "--color-running-soft"]],
    ["--color-question", ["--color-surface"]],
    ["--color-error", ["--color-surface", "--color-error-soft"]],
    ["--color-danger", ["--color-surface", "--color-raised", "--color-danger-soft"]],
    ["--color-on-accent", ["--color-accent"]],
    // Il bianco sopra il rosso pieno della revoca e della disinstallazione.
    ["#ffffff", ["--color-danger-fill"]],
  ];
  for (const selector of [LIGHT, DARK]) {
    const current = theme(selector);
    for (const [name, surfaces] of text) {
      for (const surface of surfaces) {
        const behind = background(current, surface);
        const front =
          name === "#ffffff" ? parseColor(name).rgb : foreground(current, name, behind);
        const ratio = contrast(front, behind);
        assert.ok(ratio >= 4.5, `${selector}: ${name} su ${surface} è ${ratio.toFixed(2)}:1`);
      }
    }
  }
});

test("del terracotta resta soltanto il colore di Claude Code", () => {
  // `#D97757` è l'arancio di Claude Code (Anthropic): la piastrella
  // dell'agente lo porta come ogni agente porta il suo. Non è un accento di
  // Totum, e sta in un token suo.
  assert.match(block(LIGHT), /--agent-claude-code:\s*#d97757;/);
  assert.match(rule(".agentTile[data-agent=\"claude-code\"]"), /var\(--agent-claude-code\)/);
  assert.equal((css.match(/d97757/gi) ?? []).length, 1, "#d97757: solo il token di Claude Code");
  assert.equal((css.match(/b4532f/gi) ?? []).length, 0);
  assert.equal((css.match(/217,\s*119,\s*87/gi) ?? []).length, 0);
});

test("il piè del benvenuto è fisso: la finestra non scorre, scorre il contenuto sopra", () => {
  // Le regole del piè fisso (il feedback del 21 dicembre 2026): la finestra ha
  // l'altezza della pagina e non la oltrepassa, il piè non si restringe mai,
  // l'area che scorre è quella con `overflow-y: auto`, e le sfumature si
  // accendono soltanto con contenuto nascosto.
  for (const selector of [".welcome", ".pairing"]) {
    assert.match(block(selector), /height: 100%;/, selector);
    assert.match(block(selector), /overflow: hidden;/, selector);
  }
  for (const selector of [".welcome__footer", ".pairing__bar"]) {
    assert.match(block(selector), /flex: none;/, selector);
  }
  assert.match(block(".scrollArea__page"), /overflow-y: auto;/);
  assert.match(block(".scrollArea__fade"), /opacity: 0;/);
  assert.match(block(".scrollArea--more .scrollArea__fade--below"), /opacity: 1;/);
  assert.match(block(".scrollArea--before .scrollArea__fade--above"), /opacity: 1;/);
});
