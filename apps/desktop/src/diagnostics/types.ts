// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/diagnostics`):
// la stessa forma in camelCase, tenuta a mano allineata. Ogni dettaglio è un
// valore tipizzato con un numero finito di casi: è ciò che la pagina traduce
// con i file di lingua, e mai un testo del daemon.

import type { ErrorKind } from "../daemon/types";
import type { UnavailableReason } from "../autostart/types";

/** Lo stato di un controllo: il segno davanti alla riga. */
export type DiagnosticsStatus = "ok" | "note" | "warning" | "failure";

export type Check<T> = { status: DiagnosticsStatus; detail: T };

export type DaemonDetail =
  | { state: "running" }
  | { state: "starting" }
  | { state: "stopping" }
  | { state: "stopped" }
  /** L'account non ha mai fatto girare il daemon. */
  | { state: "notSetUp" }
  /** L'ultimo avvio non è riuscito, per la categoria data. */
  | { state: "wontStart"; kind: ErrorKind }
  /** L'endpoint c'è ma non dà uno stato chiaro. */
  | { state: "error"; kind: ErrorKind };

export type AdminChannelDetail =
  | { state: "reachable" }
  | { state: "daemonStopped" }
  | { state: "notSetUp" }
  | { state: "foreignAccount" }
  | { state: "unreachable"; kind: ErrorKind }
  | { state: "unsupported" };

export type StateFolderDetail =
  | { state: "ownerOnly" }
  | { state: "notSetUp" }
  | { state: "wrongProtections" }
  | { state: "unreadable"; kind: ErrorKind };

export type PhoneChannelDetail =
  | { state: "listening"; port: number }
  | { state: "off" }
  /** A daemon fermo `channel.json` dice che all'avvio ascolterà. */
  | { state: "configured"; port: number }
  | { state: "notReported" }
  | { state: "unreadable"; kind: ErrorKind };

export type AgentsDetail =
  | { state: "count"; ready: number; total: number; retrying: number }
  | { state: "none" }
  | { state: "notRunning" };

export type LoginDetail =
  | { state: "on" }
  | { state: "partial" }
  | { state: "requiresApproval" }
  | { state: "off" }
  | { state: "unavailable"; reason: UnavailableReason }
  | { state: "unreadable"; kind: ErrorKind };

/** I sei controlli, nell'ordine in cui la pagina li elenca. */
export type Checks = {
  daemon: Check<DaemonDetail>;
  adminChannel: Check<AdminChannelDetail>;
  stateFolder: Check<StateFolderDetail>;
  phoneChannel: Check<PhoneChannelDetail>;
  agents: Check<AgentsDetail>;
  login: Check<LoginDetail>;
};

/** Il problema più grave fra i controlli. */
export type Headline =
  | { problem: "none" }
  | { problem: "daemonStopped" }
  | { problem: "daemonWontStart"; kind: ErrorKind }
  | { problem: "daemonError"; kind: ErrorKind }
  | { problem: "agentBackoff"; retrying: number }
  | { problem: "stateProtections" };

/** Un adapter del riepilogo dell'hub: il nome della tabella chiusa. */
export type AdapterSummary = {
  name: string;
  state: "starting" | "ready" | "backoff";
  consecutiveFailures: number;
};

/** L'arresto inatteso più recente; `cause` nullo se il daemon non lasciò un
 * motivo. */
export type UnexpectedStop = {
  atMs: number;
  cause: "fatal" | "journal" | "channelBind" | null;
};

export type DiagnosticsView = {
  checkedAtMs: number;
  appVersion: string;
  /** `null` se il daemon non risponde. */
  daemonVersion: string | null;
  system: { os: string; arch: string };
  checks: Checks;
  headline: Headline;
  adapters: AdapterSummary[];
  logAvailable: boolean;
  unexpectedStop: UnexpectedStop | null;
};

/** Il filtro della tabella: il livello minimo chiesto al daemon. */
export type LogFilter = "all" | "warnings" | "errors";

/** Un record del log: tempo, livello, codice e identificativi opachi. */
export type LogRecordView = {
  timestampMs: number;
  level: string;
  code: string;
  adapter?: string;
  controller?: string;
  session?: string;
  request?: string;
  project?: string;
};

export type LogView = {
  /** Falso quando il log non si è potuto leggere. */
  available: boolean;
  records: LogRecordView[];
  truncated: boolean;
  fromDaemon: boolean;
};
