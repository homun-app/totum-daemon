#!/usr/bin/env node
// Le icone dell'applicazione desktop (DA1) dal logo, che è la mascotte di
// Totum: i sorgenti stanno in `src-tauri/icons/source/`. `pnpm icons` esegue
// quattro passi:
//   1. la CLI di Tauri rende `totum.svg` — la mascotte nella griglia delle
//      icone di macOS — a 1024×1024 e lo script scrive
//      `src-tauri/icons/app-icon.png`;
//   2. la CLI rende `tray-template.svg` a 44×44 e lo script scrive
//      `src-tauri/icons/tray-template.rgba`, l'immagine template della barra
//      dei menu di macOS: nera, con il solo canale alfa, in RGBA grezzo;
//   3. `tauri icon` scrive il set di piattaforma da `app-icon.png`: i PNG,
//      `icon.icns`, `icon.ico` e i loghi di Windows;
//   4. i set iOS e Android, che `tauri icon` scrive sempre e un'applicazione
//      soltanto desktop non usa, vengono rimossi.
//
// Il renderizzatore è quello della CLI di Tauri (resvg), già fra le dipendenze
// di sviluppo: nessuno strumento di sistema. Ogni immagine resa è controllata
// prima di essere scritta — misura, colori, trasparenza e posto del corpo —
// con le funzioni di `lib/icons.mjs`, che `make-icons.test.mjs` riusa sulle
// icone impegnate. Il template non è un PNG perché tauri legge i PNG soltanto
// con la feature `image-png`, che l'applicazione non accende.

import { copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import {
  APP_ICON_SIZE,
  TRAY_TEMPLATE_SIZE,
  appIcon,
  artwork,
  artworkProblems,
  decodePng,
  logoSource,
  templateOf,
  templateProblems,
  templateSource,
  trayTemplate,
} from "./lib/icons.mjs";
import { execute } from "./lib/stage.mjs";
import { appDir, iconsDir, tauriCli } from "./lib/workspace.mjs";

const USAGE = `Uso: pnpm icons
Scrive le icone di src-tauri/icons/ dai sorgenti di src-tauri/icons/source/:
app-icon.png, tray-template.rgba e il set di piattaforma di tauri icon.`;

// Rende un sorgente al lato dato con la CLI di Tauri, nella cartella data, e
// restituisce l'immagine: `tauri icon --png <lato>` scrive `<lato>x<lato>.png`.
function render(folder, source, size) {
  const file = join(folder, `${size}x${size}.png`);
  const args = [tauriCli, "icon", "--png", String(size), "--output", folder, source];
  execute(process.execPath, args, { cwd: appDir });
  return { png: file, ...decodePng(readFileSync(file)) };
}

// L'immagine resa da un sorgente, oppure un `Failure` che dice quale sorgente,
// a quale misura e con quali difetti.
function checked(image, art, source, size, problemsOf) {
  const problems = problemsOf(image, art, size);
  if (problems.length > 0) {
    throw new Failure(
      [
        `${relative(appDir, source)} reso a ${size}×${size}:`,
        ...problems.map((problem) => `  ${problem}`),
      ].join("\n"),
    );
  }
  return image;
}

function main(argv) {
  if (parseArguments(argv, {}).help) {
    showUsage(USAGE);
    return;
  }
  if (!existsSync(tauriCli)) {
    throw new Failure(
      "la CLI di Tauri non è installata: esegui `pnpm install --frozen-lockfile` in apps/desktop",
    );
  }
  const logo = artwork(readFileSync(logoSource, "utf8"));
  const template = artwork(readFileSync(templateSource, "utf8"));
  const folder = mkdtempSync(join(tmpdir(), "totum-icons-"));
  try {
    // 1. L'icona dell'applicazione e 2. l'immagine template della barra dei
    //    menu — nera, con il solo canale alfa dell'immagine resa —: rese e
    //    controllate entrambe prima di scriverne una, così un sorgente che non
    //    è quello atteso non lascia le icone a metà.
    const rendered = render(folder, logoSource, APP_ICON_SIZE);
    const icon = checked(rendered, logo, logoSource, APP_ICON_SIZE, artworkProblems);
    const tray = checked(
      render(folder, templateSource, TRAY_TEMPLATE_SIZE),
      template,
      templateSource,
      TRAY_TEMPLATE_SIZE,
      templateProblems,
    );
    copyFileSync(icon.png, appIcon);
    writeFileSync(trayTemplate, templateOf(tray));

    // 3. Il set di piattaforma, dall'icona dell'applicazione.
    execute(process.execPath, [tauriCli, "icon", appIcon], { cwd: appDir });
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }

  // 4. Via i set mobili, che contengono anche due XML.
  for (const mobile of ["ios", "android"]) {
    rmSync(join(iconsDir, mobile), { recursive: true, force: true });
  }
  console.log(
    `Icone scritte in ${relative(appDir, iconsDir)}: ${relative(appDir, appIcon)}, ` +
      `il set di piattaforma e ${relative(appDir, trayTemplate)}`,
  );
}

runScript("make-icons", USAGE, main);
