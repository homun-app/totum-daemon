// I comandi Tauri degli agenti (DA4b): il processo Rust è l'unico che guarda
// il computer e parla con `claude`; la webview riceve le righe e gli errori
// tipizzati, con il passo che non è riuscito.

import { call } from "../daemon/api";
import type { DaemonView } from "../daemon/types";
import type { AgentId, AgentsView } from "./types";

/** Le righe degli agenti: dove sono gli strumenti e che cosa cambierebbe. */
export const scanAgents = () => call<AgentsView>("agents_scan");
/** Collega un agente: la conferma è già stata data dal foglio. */
export const connectAgent = (agent: AgentId) => call<DaemonView>("agents_connect", { agent });
/** Scollega un agente: la conferma è già stata data dal foglio. */
export const disconnectAgent = (agent: AgentId) =>
  call<DaemonView>("agents_disconnect", { agent });
