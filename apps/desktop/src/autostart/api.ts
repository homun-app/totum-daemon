// I comandi Tauri dell'avvio al login (DA5): il processo Rust registra il
// daemon con le primitive della libreria e l'applicazione con il meccanismo
// del sistema; la webview riceve lo stato e gli errori tipizzati.

import { call } from "../daemon/api";
import type { AutostartView } from "./types";

/** Le due registrazioni, lette ora dal sistema. */
export const fetchAutostart = () => call<AutostartView>("autostart_status");
/** Accende o spegne: accendere rifà ciò che manca, spegnere toglie entrambe. */
export const changeAutostart = (enabled: boolean) =>
  call<AutostartView>("autostart_set", { enabled });
/** Apre gli elementi di accesso nelle impostazioni di sistema. */
export const openLoginItems = () => call<void>("autostart_open_login_items");
