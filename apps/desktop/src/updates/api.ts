// I comandi Tauri degli aggiornamenti (DA7d) e il suo evento: il processo Rust
// è l'unico a parlare col plugin di Tauri; la webview riceve la vista e chiama i
// comandi. Un fallimento è già nella vista che i comandi restituiscono — con la
// sua categoria —, così un rifiuto è soltanto del canale verso il processo.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "../daemon/api";
import type { UpdateView } from "./types";

export const UPDATE_EVENT = "update-state";

/** L'ultima vista, senza parlare con la rete. */
export const fetchUpdate = () => call<UpdateView>("update_status");
/** «Check now»: cerca sul canale e, col download automatico, scarica. */
export const checkUpdates = () => call<UpdateView>("update_check");
/** «Download»: scarica e verifica l'aggiornamento trovato. */
export const downloadUpdate = () => call<UpdateView>("update_download");
/** «Restart to update»: ferma il daemon, installa e riavvia. */
export const installUpdate = () => call<UpdateView>("update_install");

export function onUpdateState(handler: (view: UpdateView) => void): Promise<UnlistenFn> {
  return listen<UpdateView>(UPDATE_EVENT, (event) => handler(event.payload));
}
