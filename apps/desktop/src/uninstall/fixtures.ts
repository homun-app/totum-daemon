// Fixture della disinstallazione per le prove: gli stessi documenti che il
// processo Rust invia alla webview, con dati inventati di prova.

import { DEFAULT_CHOICES } from "./format";
import type { StepProgress, UninstallProgress } from "./types";

/** Il piano con due telefoni associati, su macOS. */
export const plan = { phones: 2, programRemoval: "trash" } as const;

/** Il piano su Windows, col registro illeggibile: il disinstallatore dell'installer. */
export const installerPlan = { phones: null, programRemoval: "uninstaller" } as const;

/** Il piano con il pacchetto Debian di Linux: l'ultimo passo è `sudo apt remove`. */
export const packagePlan = { phones: null, programRemoval: "package" } as const;

/** Il piano con l'AppImage di Linux: l'ultimo passo è cancellare il file. */
export const appImagePlan = { phones: 1, programRemoval: "appImage" } as const;

const error = { kind: "agentNotFound", message: "claude" } as const;

function step(step: StepProgress["step"], state: StepProgress["state"], extra: Partial<StepProgress> = {}): StepProgress {
  return { step, state, ...extra };
}

/** I sei passi in attesa, prima che cominci. */
export const pending: UninstallProgress = {
  finished: false,
  steps: [
    step("phones", "pending"),
    step("stop", "pending"),
    step("hooks", "pending"),
    step("login", "pending"),
    step("identity", "pending"),
    step("settings", "pending"),
  ],
};

/** I telefoni sono stati scollegati e il daemon è fermo; gli hook girano. */
export const halfway: UninstallProgress = {
  finished: false,
  steps: [
    step("phones", "done", { count: 2 }),
    step("stop", "done"),
    step("hooks", "running"),
    step("login", "pending"),
    step("identity", "pending"),
    step("settings", "pending"),
  ],
};

/** Gli hook non si sono tolti: `claude` non è sul computer. */
export const stopped: UninstallProgress = {
  finished: false,
  steps: [
    step("phones", "done", { count: 2 }),
    step("stop", "done"),
    step("hooks", "failed", { error }),
    step("login", "pending"),
    step("identity", "pending"),
    step("settings", "pending"),
  ],
};

/** Dopo «Try again»: concluso, ma il conteggio dei telefoni l'aveva dato la
 * prima esecuzione. */
export const resumed: UninstallProgress = {
  finished: true,
  steps: [
    step("phones", "done"),
    step("stop", "done"),
    step("hooks", "done"),
    step("login", "done"),
    step("identity", "done"),
    step("settings", "done"),
  ],
};

/** Tutto concluso in una volta, con le preferenze tenute. */
export const completed: UninstallProgress = {
  finished: true,
  steps: [
    step("phones", "done", { count: 2 }),
    step("stop", "done"),
    step("hooks", "done"),
    step("login", "done"),
    step("identity", "done"),
  ],
};

export const choices = DEFAULT_CHOICES;
