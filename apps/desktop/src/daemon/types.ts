// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/daemon`):
// la stessa forma in camelCase, tenuta a mano allineata a `daemon::view`.

import type { AgentStep } from "../agents/types";
import type { PairingReason } from "../pairing/types";

/** Categoria di un errore: l'interfaccia la traduce in un'etichetta. */
export type ErrorKind =
  | "stateAbsent"
  | "foreignServer"
  | "invalidResponse"
  | "timeout"
  | "transport"
  | "platform"
  | "unsupported"
  | "notRunning"
  | "binaryMissing"
  | "spawnFailed"
  | "exitedBeforeReady"
  | "notReady"
  | "stillRunning"
  | "unknownController"
  | "unsupportedController"
  | "unavailable"
  | "pairing"
  | "elevated"
  | "notInitialized"
  | "stateLocked"
  | "channelConfig"
  | "restartFailed"
  | "resetFailed"
  | "agentBinaryMissing"
  | "agentNotFound"
  | "agentUnsupported"
  | "hookSocketPath"
  | "adaptersConfig"
  | "marketplace"
  | "pluginCommand"
  | "autostart"
  | "autostartForeign"
  /** DA6: il log del daemon non si può leggere. */
  | "logUnavailable"
  /** DA6: il registro dei telefoni non è utilizzabile. */
  | "registry"
  /** DA6: la disinstallazione non ha potuto togliere un file. */
  | "uninstall"
  /** N6: l'elenco dei progetti non è leggibile, o la cartella non è stata accettata. */
  | "projectsConfig"
  /** DA7e: l'elemento di avvio del daemon non è nel pacchetto. */
  | "agentMissing"
  /** DA7e: l'utente ha spento Totum fra gli elementi di accesso di sistema. */
  | "autostartApproval"
  /** DA7e: la firma del pacchetto non è valida per il servizio di accesso. */
  | "agentSignature"
  /** AD-071: un ampliamento dei permessi senza la conferma esplicita. */
  | "confirmationRequired"
  /** Al posto del collegamento a `totum` c'è qualche cosa d'altro. */
  | "cliToolOccupied"
  | "internal";

export type DaemonView =
  | { state: "stopped" }
  | { state: "starting" }
  | { state: "stopping" }
  | {
      state: "running";
      hubVersion: string;
      identity: IdentityView;
      /** `null` quando il rapporto non porta il riepilogo dell'hub. */
      hub: HubView | null;
      /** `null` quando il rapporto non dichiara il canale. */
      channel: ChannelView | null;
      /** L'identificativo di build del daemon (AD-072): l'impronta del suo
       * eseguibile; `null` quando il rapporto non lo dichiara. */
      buildId: string | null;
    }
  | { state: "error"; kind: ErrorKind; message: string };

export type IdentityView =
  | { state: "notInitialized" }
  | { state: "present"; fingerprint: string };

export type ChannelView = { state: "off" } | { state: "listening"; port: number };

export type HubView = {
  state: "running" | "faulted";
  adapters: AdapterView[];
  sessions: SessionCounts;
};

export type AdapterView = {
  name: string;
  state: "starting" | "ready" | "backoff";
  /** Avvii dell'host: avanza a ogni avvio, zero prima del primo. */
  generation: number;
  consecutiveFailures: number;
};

/** Gli otto stati visivi di una sessione; `input` è la domanda. */
export type SessionState =
  | "approval"
  | "error"
  | "input"
  | "working"
  | "completed"
  | "paused"
  | "offline"
  | "unknown";

export type SessionCounts = {
  total: number;
  ended: number;
  /** Solo gli stati con conteggio maggiore di zero. */
  byState: { state: SessionState; count: number }[];
};

/** Le azioni concesse a un telefono fuori da una richiesta dell'agente (N2):
 * oggi il solo `startSession`. */
export type ControllerAction = "startSession";

export type ControllerEntry = {
  controllerId: string;
  name: string;
  /** `pending` (AD-070): associato, in attesa del primo contatto del telefono. */
  state: "active" | "pending" | "revoked";
  maxClass: "low" | "medium" | "high";
  /** `hub`, `project:<id>` oppure `session:<id>`. */
  destinations: string[];
  destinationCount: number;
  kinds: ("approval" | "input")[];
  actions: ControllerAction[];
  fingerprint: string | null;
  firstContactMs: number | null;
  /** Quando una voce `pending` viene revocata se il telefono non si presenta;
   * `null` negli altri stati. */
  pendingExpiresAtMs: number | null;
  /** Il controller di prova locale: non è un telefono e non si revoca qui. */
  localTest: boolean;
};

export type ControllerList = {
  grantRevision: number;
  controllers: ControllerEntry[];
  truncated: boolean;
};

export type ControllerRevoked = {
  controllerId: string;
  changed: boolean;
  grantRevision: number;
};

/** L'esito di un cambiamento a caldo (AD-071): i permessi o il nome di un
 * telefono. `changed` è falso se erano già quelli. */
export type ControllerChanged = ControllerRevoked;

/** Errore tipizzato di un comando: l'etichetta viene da `kind` — per un
 * rifiuto del pairing dal suo `reason` — e il messaggio è un dettaglio tecnico. */
export type CommandError = {
  kind: ErrorKind;
  message: string;
  reason?: PairingReason | null;
  /** Il passo di un collegamento o di uno scollegamento che non è riuscito
   * (DA4b): quando c'è, la riga dell'agente lo nomina e offre «Try again». */
  step?: AgentStep | null;
};
