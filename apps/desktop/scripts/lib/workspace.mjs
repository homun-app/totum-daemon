// I percorsi fissi del repository, ricavati dalla posizione di questa cartella
// (`apps/desktop/scripts/lib`): nessuno script dipende dalla cartella da cui
// viene avviato. Condivisi da `stage-sidecars.mjs`, `package.mjs`,
// `check-versions.mjs`, `check-package.mjs`, `release-artifacts.mjs`,
// `make-icons.mjs` e dalle loro prove (DA7a, DA7b).

import { fileURLToPath } from "node:url";
import { join, resolve } from "node:path";

const here = fileURLToPath(new URL(".", import.meta.url));

// `apps/desktop/`
export const appDir = resolve(here, "..", "..");
// `apps/desktop/src-tauri/`
export const tauriDir = join(appDir, "src-tauri");
// La radice del repository, quella del workspace del daemon.
export const repoDir = resolve(appDir, "..", "..");

// Dove `stage-sidecars.mjs` mette i sidecar e dove Tauri li cerca.
export const binariesDir = join(tauriDir, "binaries");
// Le icone dell'applicazione — `bundle.icon` di `tauri.conf.json` legge qui —
// e, in `source/`, i loro sorgenti, da cui `make-icons.mjs` le scrive.
export const iconsDir = join(tauriDir, "icons");
// L'overlay di configurazione che vale soltanto per `tauri build`, relativo
// all'applicazione, da dove la CLI di Tauri lo legge.
export const packageConfig = "src-tauri/tauri.package.conf.json";
// L'overlay del rilascio (DA7b), che si fonde con quello: accende gli artefatti
// firmati dell'updater, che esigono la chiave segreta, e che la CI dei
// pacchetti e `pnpm package` — senza segreti — non vanno a leggere.
export const releaseConfig = "src-tauri/tauri.release.conf.json";
// Il punto d'ingresso della CLI di Tauri, come lo installa `pnpm install`.
export const tauriCli = join(appDir, "node_modules", "@tauri-apps", "cli", "tauri.js");
