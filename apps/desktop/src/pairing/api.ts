// I comandi Tauri della finestra di pairing e i suoi eventi: il QR arriva come
// SVG già disegnato, lo stato della finestra dal thread che la segue e gli
// errori di un rifiuto col loro motivo. La webview non apre il pairing se il
// daemon non è in esecuzione o se il canale è spento: lo decide il processo.

import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { call } from "../daemon/api";
import type { PermissionChoice } from "../permissions/types";
import type { PairingDecisionView, PairingOpenedView, PairingView } from "./types";

export const STATUS_EVENT = "pairing-status";
export const CONTROLLERS_EVENT = "controllers-changed";

/** Apre la finestra `pairing` dell'applicazione, una sola alla volta. */
export const showPairingWindow = () => call<void>("open_pairing");
/** Apre la finestra di pairing sul daemon: QR, codice breve, scadenza, porta. */
export const pairingOpen = () => call<PairingOpenedView>("pairing_open");
/** L'ultima vista della finestra, anche dopo la sua conclusione. */
export const pairingStatus = () => call<PairingView | null>("pairing_status");
/** Vero se la finestra è visibile: lo si chiede al caricamento della pagina. */
export const pairingWindowVisible = () => call<boolean>("pairing_window_visible");
/** La decisione locale, coi permessi con cui l'associazione nasce (AD-071):
 * la scelta è obbligatoria con la conferma, ignorata col rifiuto. */
export const pairingConfirm = (pairingId: string, accepted: boolean, choice?: PermissionChoice) =>
  call<PairingDecisionView>("pairing_confirm", { pairingId, accepted, choice });
/** Annulla dal computer la finestra orfana e ne apre una nuova (AD-070): la via
 * d'uscita da «una finestra di pairing è già aperta». */
export const pairingReplace = () => call<PairingOpenedView>("pairing_replace");
/** Chiude la finestra: in ascolto la lascia vivere sul daemon, in conferma è «Decline». */
export const closePairing = () => call<void>("close_pairing");

export function onPairingStatus(handler: (view: PairingView) => void): Promise<UnlistenFn> {
  return listen<PairingView>(STATUS_EVENT, (event) => handler(event.payload));
}

/** La finestra di pairing si è conclusa: i controller possono essere cambiati. */
export function onControllersChanged(handler: () => void): Promise<UnlistenFn> {
  return listen(CONTROLLERS_EVENT, () => handler());
}
