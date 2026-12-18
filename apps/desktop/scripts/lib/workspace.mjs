// I percorsi fissi del repository, ricavati dalla posizione di questa cartella
// (`apps/desktop/scripts/lib`): nessuno script dipende dalla cartella da cui
// viene avviato. Condivisi da `stage-sidecars.mjs`, `package.mjs`,
// `check-versions.mjs`, `check-package.mjs` e dalle loro prove (DA7a).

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
// L'overlay di configurazione che vale soltanto per `tauri build`, relativo
// all'applicazione, da dove la CLI di Tauri lo legge.
export const packageConfig = "src-tauri/tauri.package.conf.json";
// Il punto d'ingresso della CLI di Tauri, come lo installa `pnpm install`.
export const tauriCli = join(appDir, "node_modules", "@tauri-apps", "cli", "tauri.js");
