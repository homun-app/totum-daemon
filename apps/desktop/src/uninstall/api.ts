// I comandi Tauri della disinstallazione (DA6): il processo Rust esegue i
// passi e ne annuncia lo stato con un evento; dal menu dell'icona chiede alla
// finestra di aprire il foglio con un altro evento. La webview non dà al
// processo nessun percorso.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "../daemon/api";
import type { StepProgress, UninstallChoices, UninstallPlan, UninstallProgress, UninstallStep } from "./types";

export const REQUEST_EVENT = "uninstall-requested";
export const PROGRESS_EVENT = "uninstall-progress";

export const fetchUninstallPlan = () => call<UninstallPlan>("uninstall_plan");
/** Esegue i passi scelti da `from` in poi, o dal primo. */
export const runUninstall = (choices: UninstallChoices, from: UninstallStep | null) =>
  call<UninstallProgress>("uninstall_run", { choices, from });
/** Mostra il pacchetto di Totum nel Finder (macOS). */
export const revealInFinder = () => call<void>("reveal_in_finder");

/** Il menu dell'icona ha chiesto il foglio della disinstallazione. */
export function onUninstallRequested(handler: () => void): Promise<UnlistenFn> {
  return listen(REQUEST_EVENT, () => handler());
}

/** Lo stato di un passo è cambiato. */
export function onUninstallProgress(handler: (step: StepProgress) => void): Promise<UnlistenFn> {
  return listen<StepProgress>(PROGRESS_EVENT, (event) => handler(event.payload));
}
