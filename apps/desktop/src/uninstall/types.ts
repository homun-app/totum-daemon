// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/uninstall`):
// la stessa forma in camelCase, tenuta a mano allineata.

import type { CommandError } from "../daemon/types";

/** Un passo della disinstallazione, nell'ordine in cui avviene. */
export type UninstallStep = "phones" | "stop" | "hooks" | "login" | "identity" | "settings";

/** Ciò che l'utente ha spuntato nel foglio. */
export type UninstallChoices = {
  unpairPhones: boolean;
  removeHooks: boolean;
  deleteIdentity: boolean;
  keepSettings: boolean;
};

export type StepState = "pending" | "running" | "done" | "failed";

/** Lo stato di un passo, con quanti telefoni ha scollegato oppure l'errore che
 * lo ha fermato. */
export type StepProgress = {
  step: UninstallStep;
  state: StepState;
  count?: number;
  error?: CommandError;
};

/** L'avanzamento: i passi selezionati, nell'ordine. */
export type UninstallProgress = {
  steps: StepProgress[];
  finished: boolean;
};

/** Come si tolgono i file del programma, e lo dice la schermata finale: nel
 * Cestino su macOS; con il disinstallatore dell'installer su Windows, da
 * «Apps › Installed apps»; su Linux con il pacchetto Debian, `sudo apt remove
 * totum`, oppure cancellando il file, per l'AppImage. */
export type ProgramRemoval = "trash" | "uninstaller" | "package" | "appImage";

export type UninstallPlan = {
  /** `null` se il registro non si è potuto leggere. */
  phones: number | null;
  programRemoval: ProgramRemoval;
};
