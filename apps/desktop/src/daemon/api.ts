// I comandi Tauri del processo Rust e l'evento della vista: l'unico ponte fra
// la webview e il daemon. Ogni errore è tipizzato: `invoke` rifiuta con il
// `CommandError` del processo, mai con una stringa.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  CommandError,
  ControllerChanged,
  ControllerList,
  ControllerRevoked,
  DaemonView,
  ErrorKind,
} from "./types";
import type { AgentStep } from "../agents/types";
import type { PairingReason } from "../pairing/types";
import type { PermissionChoice } from "../permissions/types";

export const STATUS_EVENT = "daemon-status";
export const SHOWN_EVENT = "window-shown";

/** Ciò che la webview può chiedere al processo e che attende il daemon. */
export type DaemonAction = "start" | "stop" | "restart" | "revoke" | "permissions" | "rename";

/** Invoca un comando e traduce ogni rifiuto in un `CommandError`. */
export async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error: unknown) {
    throw toCommandError(error);
  }
}

/** Un errore rifiutato da un comando, nella sua forma tipizzata. */
export function toCommandError(error: unknown): CommandError {
  if (typeof error === "object" && error !== null && "kind" in error && "message" in error) {
    const { kind, message, reason, step } = error as {
      kind: unknown;
      message: unknown;
      reason: unknown;
      step: unknown;
    };
    if (typeof kind === "string" && typeof message === "string") {
      return {
        kind: kind as ErrorKind,
        message,
        ...(typeof reason === "string" ? { reason: reason as PairingReason } : {}),
        ...(typeof step === "string" ? { step: step as AgentStep } : {}),
      };
    }
  }
  return { kind: "internal", message: String(error) };
}

export const fetchStatus = () => call<DaemonView>("daemon_status");
export const startDaemon = () => call<DaemonView>("daemon_start");
export const stopDaemon = () => call<DaemonView>("daemon_stop");
export const restartDaemon = () => call<DaemonView>("daemon_restart");
export const fetchControllers = () => call<ControllerList>("list_controllers");
export const revokePhone = (controllerId: string) =>
  call<ControllerRevoked>("revoke_controller", { controllerId });
/** Cambia i permessi di un telefono a daemon acceso (AD-071): i grant della
 * scelta sono riscritti e l'hub li applica subito, senza riavvio. La conferma
 * esplicita è già stata data nel foglio. */
export const setControllerPermissions = (controllerId: string, choice: PermissionChoice) =>
  call<ControllerChanged>("set_controller_permissions", { controllerId, choice });
/** Cambia il nome di un telefono (AD-071), a daemon acceso. */
export const renameController = (controllerId: string, name: string) =>
  call<ControllerChanged>("rename_controller", { controllerId, name });
export const openConnections = () => call<void>("open_connections");
export const quitApp = () => call<void>("quit_app");

export function onDaemonStatus(handler: (view: DaemonView) => void): Promise<UnlistenFn> {
  return listen<DaemonView>(STATUS_EVENT, (event) => handler(event.payload));
}

export function onWindowShown(handler: () => void): Promise<UnlistenFn> {
  return listen(SHOWN_EVENT, () => handler());
}
