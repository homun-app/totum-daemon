// `src-tauri/linux/prerm` (DA7f), lo script con cui il pacchetto Debian porta
// via dal pacchetto la disinstallazione dell'account: qui il testo del
// repository e le tre righe che una prova porta altrove. Lo script non ha
// opzioni né variabili per cambiare percorsi — corre come root, da dpkg —,
// quindi la prova legge il testo vero e sostituisce la radice delle cartelle
// di runtime, il percorso del programma e le cartelle di `systemctl`, come il
// `claude` finto dei flussi sostituisce il percorso del suo registro.

import { readFileSync } from "node:fs";
import { join } from "node:path";

import { PRERM_SOURCE } from "./package-check.mjs";
import { tauriDir } from "./workspace.mjs";

// Ciò che lo script scrive quando i dati dell'account restano.
export const NOTICE =
  "Totum keeps this account's data (phones, identity, hooks in Claude Code). Use Totum › Settings › Uninstall Totum before removing the package.";

// Le righe dello script che la prova sostituisce, esatte.
export const RUNTIME_ROOT_LINE = "runtime_root=/run/user";
export const APP_LINE = "app=/usr/bin/totum-desktop";
export const SYSTEMCTL_DIRS_LINE = 'systemctl_dirs="/usr/bin /bin"';

// Il testo dello script del repository, con la radice delle cartelle di
// runtime, il programma e le cartelle di `systemctl` dove la prova li ha
// messi.
export function prermText({ runtimeRoot, app, systemctlDirs }) {
  const source = readFileSync(join(tauriDir, PRERM_SOURCE), "utf8");
  for (const line of [RUNTIME_ROOT_LINE, APP_LINE, SYSTEMCTL_DIRS_LINE]) {
    if (!source.includes(`${line}\n`)) {
      throw new Error(`prerm: manca la riga che la prova sostituisce: ${line}`);
    }
  }
  return source
    .replace(RUNTIME_ROOT_LINE, `runtime_root=${runtimeRoot}`)
    .replace(APP_LINE, `app=${app}`)
    .replace(SYSTEMCTL_DIRS_LINE, `systemctl_dirs="${systemctlDirs}"`);
}
