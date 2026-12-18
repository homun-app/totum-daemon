#!/usr/bin/env node
// I controlli sui pacchetti (DA7a), per la CI: in ogni pacchetto ci sono
// l'applicazione e i cinque sidecar, eseguibili, e nient'altro dove Totum li
// mette. La riga di comando, con una o più opzioni:
//
//   node scripts/check-package.mjs --deb src-tauri/target/release/bundle/deb/Totum_0.1.0_amd64.deb
//   node scripts/check-package.mjs --appdir squashfs-root
//   node scripts/check-package.mjs --app /Volumes/Totum/Totum.app
//   node scripts/check-package.mjs --installdir "$LOCALAPPDATA/Totum"
//
// `--appdir` è l'AppImage estratta con `--appimage-extract`, senza FUSE. Sul
// `.deb` si controllano il nome, i campi di `control` e il contenuto di
// `data.tar`; su `Totum.app` anche la versione di `Info.plist`: la versione è
// quella dei quattro posti che `check-versions.mjs` confronta. Uscita 0 se
// ogni pacchetto è come atteso, 1 altrimenti, 2 per uso scorretto. Le regole
// sono pure, in `lib/package-check.mjs`, e provate da `check-package.test.mjs`.

import { basename, join } from "node:path";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { readDeb } from "./lib/deb.mjs";
import { listDirectory, readText } from "./lib/listing.mjs";
import {
  checkAppDir,
  checkAppBundle,
  checkDeb,
  checkInstallDir,
  debName,
  fromArchive,
} from "./lib/package-check.mjs";
import { commonVersion } from "./lib/versions.mjs";

const USAGE = `Uso: node scripts/check-package.mjs (--deb <pacchetto> | --appdir <cartella> | --app <Totum.app> | --installdir <cartella>)...
  --deb <pacchetto>        il .deb: nome, campi di control e contenuto di data.tar
  --appdir <cartella>      l'AppImage estratta con --appimage-extract
  --app <Totum.app>        il pacchetto di macOS, per esempio dal DMG montato
  --installdir <cartella>  la cartella d'installazione di Windows`;

const OPTIONS = {
  "--deb": { name: "deb", value: true, many: true },
  "--appdir": { name: "appdir", value: true, many: true },
  "--app": { name: "app", value: true, many: true },
  "--installdir": { name: "installdir", value: true, many: true },
};

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  const targets = [
    ...options.deb,
    ...options.appdir,
    ...options.app,
    ...options.installdir,
  ];
  if (targets.length === 0) {
    throw new Failure("manca il pacchetto da controllare", 2);
  }
  if (options.rest.length > 0) {
    throw new Failure(`argomenti non compresi: ${options.rest.join(" ")}`, 2);
  }
  // La versione serve al `.deb`, per il nome e per il campo `Version`, e a
  // `Totum.app`, per `Info.plist`.
  const version = options.deb.length + options.app.length > 0 ? commonVersion() : null;
  const problems = [];
  for (const deb of options.deb) {
    if (basename(deb) !== debName(version)) {
      problems.push(`${deb}: il nome non è ${debName(version)}`);
    }
    const { entries, control } = readDeb(deb);
    for (const problem of checkDeb(fromArchive(entries), { version, control })) {
      problems.push(`${deb}: ${problem}`);
    }
  }
  for (const directory of options.appdir) {
    const bin = join(directory, "usr", "bin");
    for (const problem of checkAppDir(listDirectory(bin))) {
      problems.push(`${bin}: ${problem}`);
    }
  }
  for (const bundle of options.app) {
    const macos = join(bundle, "Contents", "MacOS");
    const plist = readText(join(bundle, "Contents", "Info.plist"));
    const checked = checkAppBundle(listDirectory(macos), { version, plist });
    for (const problem of checked) problems.push(`${bundle}: ${problem}`);
  }
  for (const directory of options.installdir) {
    for (const problem of checkInstallDir(listDirectory(directory))) {
      problems.push(`${directory}: ${problem}`);
    }
  }
  for (const problem of problems) console.error(`check-package: ${problem}`);
  if (problems.length > 0) {
    process.exitCode = 1;
    return;
  }
  console.log(`I pacchetti sono come atteso: ${targets.join(", ")}`);
}

runScript("check-package", USAGE, main);
