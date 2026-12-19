// I comandi Tauri della pagina «What's new» (DA7c): il processo Rust legge le
// note di rilascio dalle risorse del pacchetto e segna la versione in esecuzione
// come vista quando la pagina si apre. La pagina non ha altri permessi: per
// «Connect…» riusa i comandi degli agenti (DA4b).

import { call } from "../daemon/api";
import type { WhatsNewView } from "./types";

/** Le note della versione installata e delle precedenti, nella lingua dell'interfaccia. */
export const fetchWhatsNew = () => call<WhatsNewView>("whats_new_view");
/** La pagina è stata aperta: la versione in esecuzione diventa quella nota e
 * il puntino della barra laterale sparisce. */
export const markWhatsNewSeen = () => call<void>("whats_new_seen");
