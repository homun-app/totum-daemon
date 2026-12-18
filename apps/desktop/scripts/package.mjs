#!/usr/bin/env node
// Il pacchetto dell'applicazione (DA7a): prepara i sidecar (`stage-sidecars`)
// e poi esegue `tauri build` con l'overlay `src-tauri/tauri.package.conf.json`
// e i pacchetti del sistema. La riga di comando:
//
//   pnpm package                                   # il pacchetto del sistema
//   pnpm package -- --target universal-apple-darwin
//   pnpm package -- --debug                        # i binari di debug
//   pnpm package -- --no-bundle                    # altri argomenti di tauri build
//
// Senza `--target`, su macOS il pacchetto è universale (`universal-apple-darwin`:
// servono i target `aarch64-apple-darwin` e `x86_64-apple-darwin` di rustup),
// su Linux e su Windows è quello della macchina. I prodotti stanno in
// `src-tauri/target/<profilo>/bundle/`, o in `src-tauri/target/<target>/<profilo>/bundle/`
// con `--target`. La logica sta in `lib/package.mjs`.

import { Failure, parseArguments, runScript, showUsage } from "./lib/cli.mjs";
import { buildPackage, defaultTarget } from "./lib/package.mjs";
import { hostTriple } from "./lib/stage.mjs";

const USAGE = `Uso: pnpm package [-- --target <triple>] [-- --debug] [-- <argomenti di tauri build>]
Costruisce il pacchetto del sistema: i sidecar con stage-sidecars.mjs, poi
\`tauri build\` con l'overlay src-tauri/tauri.package.conf.json.
Su macOS il DMG è universale; su Linux il .deb e l'AppImage; su Windows
l'installer NSIS per l'utente corrente.
  --target <triple>  un solo target (con universal-apple-darwin, solo macOS,
                     i binari di due architetture uniti con lipo)
  --debug            i binari e i pacchetti di debug`;

const OPTIONS = {
  "--target": { name: "target", value: true },
  "--debug": { name: "debug" },
};

function main(argv, usage) {
  const options = parseArguments(argv, OPTIONS);
  if (options.help) {
    showUsage(usage);
    return;
  }
  const host = hostTriple();
  const explicit = options.target !== undefined;
  const target = options.target ?? defaultTarget(process.platform, host);
  buildPackage({ target, host, explicit, debug: options.debug, rest: options.rest });
}

runScript("package", USAGE, main);
