#!/usr/bin/env node
// I controlli sui pacchetti (DA7a), per la CI: in ogni pacchetto ci sono
// l'applicazione e i cinque sidecar, eseguibili, e nient'altro dove Totum li
// mette; e, dove `resource_dir()` li cerca su quel sistema, le note di rilascio
// (DA7c). La riga di comando, con una o più opzioni:
//
//   node scripts/check-package.mjs --deb src-tauri/target/release/bundle/deb/Totum_0.1.0_amd64.deb
//   node scripts/check-package.mjs --appdir squashfs-root
//   node scripts/check-package.mjs --app /Volumes/Totum/Totum.app
//   node scripts/check-package.mjs --installdir "$LOCALAPPDATA/Totum"
//
// `--appdir` è l'AppImage estratta con `--appimage-extract`, senza FUSE: la
// si elenca per intero e si controllano i sei eseguibili, le note di rilascio,
// lo scheletro della radice e di `usr` e che fuori dalle regole stia soltanto
// ciò che il bundler e linuxdeploy vi mettono. Sul `.deb` si controllano il
// nome, i campi di `control` e il contenuto di `data.tar`: gli eseguibili, le
// note di rilascio e soltanto ciò che il bundler scrive da sé — il file
// `.desktop`, le icone e il plugin di GStreamer. Su `Totum.app` anche la
// versione di `Info.plist`: la versione è quella dei quattro posti che
// `check-versions.mjs` confronta. Uscita 0 se ogni pacchetto è come atteso, 1
// altrimenti, 2 per uso scorretto. Con più pacchetti i problemi si dicono
// tutti, di tutti. Le regole sono pure, in `lib/package-check.mjs`, e provate
// da `check-package.test.mjs`.

import { basename, join } from "node:path";

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { readDeb } from "./lib/deb.mjs";
import { listDirectory, listTree, readText } from "./lib/listing.mjs";
import {
  RELEASE_NOTES_DIRECTORY,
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
  --appdir <cartella>      l'AppImage estratta con --appimage-extract (squashfs-root)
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
    // L'albero intero: le risorse stanno dove il `.deb` le mette, ed è da lì
    // che l'AppImage gira — il controllo delle note è dentro `checkAppDir`.
    for (const problem of checkAppDir(listTree(directory))) {
      problems.push(`${directory}: ${problem}`);
    }
  }
  for (const bundle of options.app) {
    const macos = join(bundle, "Contents", "MacOS");
    const notes = join(bundle, "Contents", "Resources", RELEASE_NOTES_DIRECTORY);
    const plist = readText(join(bundle, "Contents", "Info.plist"));
    const checked = checkAppBundle(listDirectory(macos), {
      version,
      plist,
      notes: listDirectory(notes),
    });
    for (const problem of checked) problems.push(`${bundle}: ${problem}`);
  }
  for (const directory of options.installdir) {
    const checked = checkInstallDir(
      listDirectory(directory),
      listDirectory(join(directory, RELEASE_NOTES_DIRECTORY)),
    );
    for (const problem of checked) problems.push(`${directory}: ${problem}`);
  }
  for (const problem of problems) console.error(`check-package: ${problem}`);
  if (problems.length > 0) {
    process.exitCode = 1;
    return;
  }
  console.log(`I pacchetti sono come atteso: ${targets.join(", ")}`);
}

runScript("check-package", USAGE, main);
