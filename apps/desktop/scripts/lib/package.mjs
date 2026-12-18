// `pnpm package` (DA7a): prepara i sidecar e poi esegue `tauri build` con
// l'overlay `src-tauri/tauri.package.conf.json` — i sidecar come `externalBin`
// e i pacchetti di ogni sistema —, che la configurazione di base non vede.
// L'overlay sta fuori da `tauri.conf.json` perché il build script di Tauri
// copia i sidecar a ogni compilazione, anche per `tauri dev` e `cargo test`,
// e fallisce se un file dell'elenco manca. La riga di comando è `package.mjs`.

import { existsSync } from "node:fs";
import { join } from "node:path";

import { Failure } from "./cli.mjs";
import { UNIVERSAL_TARGET, bundlesOf, platformOf } from "./sidecars.mjs";
import { execute, hostTriple, stage } from "./stage.mjs";
import { appDir, packageConfig, tauriCli } from "./workspace.mjs";

// Il target del pacchetto quando non è dato: su macOS quello universale —
// un solo DMG per Apple Silicon e Intel —, altrove quello della macchina.
export function defaultTarget(platform, host) {
  return platform === "darwin" ? UNIVERSAL_TARGET : host;
}

// Le opzioni della riga di comando di `pnpm package`.
export const PACKAGE_OPTIONS = Object.freeze({
  "--target": { name: "target", value: true },
  "--debug": { name: "debug" },
});

// Ciò che `pnpm package` deve fare, dalle opzioni della sua riga di comando:
// il target — quello chiesto, oppure quello del sistema —, se è stato chiesto,
// il profilo e gli argomenti che seguono `--`, che vanno a `tauri build`.
// `host` è il triple della macchina.
export function packagePlan(options, { host, platform = process.platform }) {
  const explicit = options.target !== undefined;
  return {
    target: options.target ?? defaultTarget(platform, host),
    host,
    explicit,
    debug: options.debug,
    rest: options.rest,
  };
}

// Il target da passare a `tauri build`: quello chiesto, oppure uno diverso
// da quello della macchina — l'universale di macOS —. Quando coincide con la
// macchina la CLI lo sa da sola e i prodotti restano in `target/<profilo>/`.
export function buildTarget({ target, host, explicit }) {
  return explicit || target !== host ? target : null;
}

// Gli argomenti di `tauri build`: l'overlay, i pacchetti del sistema, il
// target quando non è quello della macchina, il profilo e poi tutto ciò che
// segue `--`.
export function tauriBuildArguments({ target, debug, bundles, rest = [] }) {
  const args = ["build", "--config", packageConfig, "--bundles", bundles.join(",")];
  if (target !== null) args.push("--target", target);
  if (debug) args.push("--debug");
  args.push(...rest);
  return args;
}

// Costruisce il pacchetto per un target di Tauri: lo staging dei sidecar e
// poi `tauri build` dalla cartella dell'applicazione, con l'uscita collegata
// al terminale. `host` è il triple della macchina e `explicit` dice se il
// target è stato chiesto.
export function buildPackage({
  target,
  host,
  explicit,
  debug = false,
  rest = [],
  log = console.log,
}) {
  const bundles = bundlesOf(platformOf(target));
  if (bundles === null) {
    throw new Failure(`"${target}" non è un target di macOS, Linux o Windows`, 2);
  }
  if (!existsSync(tauriCli)) {
    throw new Failure(
      "la CLI di Tauri non è installata: esegui `pnpm install --frozen-lockfile` in apps/desktop",
    );
  }
  if (!existsSync(join(appDir, packageConfig))) {
    throw new Failure(`manca ${packageConfig}`);
  }
  const profile = debug ? "debug" : "release";
  log(`Pacchetto di ${target} (${bundles.join(", ")}), con i sidecar in modalità ${profile}`);
  stage({ target, profile, log });
  execute(
    process.execPath,
    [
      tauriCli,
      ...tauriBuildArguments({
        target: buildTarget({ target, host, explicit }),
        debug,
        bundles,
        rest,
      }),
    ],
    { cwd: appDir },
  );
}
