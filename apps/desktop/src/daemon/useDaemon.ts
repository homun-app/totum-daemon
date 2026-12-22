// Lo stato del daemon nella webview: una vista che cambia soltanto quando il
// processo Rust emette `daemon-status`, i controller ricaricati quando la
// vista cambia, all'apertura della finestra e dopo un pairing, e le azioni.
// Nessun polling: chi osserva il daemon, ogni due secondi, è il processo Rust.

import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  fetchControllers,
  fetchStatus,
  onDaemonStatus,
  onWindowShown,
  renameController,
  restartDaemon,
  revokePhone,
  setControllerPermissions,
  startDaemon,
  stopDaemon,
  toCommandError,
  type DaemonAction,
} from "./api";
import type { CommandError, ControllerList, DaemonView } from "./types";
import { onControllersChanged } from "../pairing/api";
import type { PermissionChoice } from "../permissions/types";

/** La fase di una vista: cambia da `stopped` a `running`, non quando
 * cambiano i conteggi. */
export function phase(view: DaemonView | null): string {
  if (view === null) {
    return "unknown";
  }
  return view.state === "error" ? `error:${view.kind}` : view.state;
}

export type DaemonState = {
  /** L'ultima vista; `null` finché il processo non ha risposto. */
  view: DaemonView | null;
  /** I controller, soltanto con il daemon in esecuzione. */
  controllers: ControllerList | null;
  controllersError: CommandError | null;
  /** L'azione in corso, o `null`. */
  busy: DaemonAction | null;
  /** L'errore dell'ultima azione, o `null`. */
  error: CommandError | null;
  start: () => Promise<void>;
  stop: () => Promise<void>;
  restart: () => Promise<void>;
  /** Vero se la revoca è stata applicata o lo era già. */
  revoke: (controllerId: string) => Promise<boolean>;
  /** Cambia i permessi di un telefono a caldo (AD-071), senza fermare il
   * daemon: vero se l'hub li ha applicati. */
  setPermissions: (controllerId: string, choice: PermissionChoice) => Promise<boolean>;
  /** Cambia il nome di un telefono (AD-071), a caldo: vero se è scritto. */
  rename: (controllerId: string, name: string) => Promise<boolean>;
  refreshControllers: () => Promise<void>;
  dismissError: () => void;
};

export type DaemonViewState = {
  /** L'ultima vista; `null` finché il processo non ha risposto. */
  view: DaemonView | null;
};

/** La vista del daemon dal processo Rust: una lettura all'apertura, l'evento
 * che arriva soltanto sui cambiamenti e una lettura ogni volta che la finestra
 * viene mostrata. È ciò che basta a una finestra che non agisce sul daemon. */
function useDaemonStream(): DaemonViewState & {
  /** Una vista nuova dal processo: la fase che cambia porta via l'errore. */
  accept: (view: DaemonView) => void;
  /** L'ultima vista letta, anche prima che React la renderizzi. */
  latest: () => DaemonView | null;
} {
  const [view, setView] = useState<DaemonView | null>(null);
  const current = useRef<DaemonView | null>(null);

  const accept = useCallback((next: DaemonView) => {
    current.current = next;
    setView(next);
  }, []);

  useEffect(() => {
    let disposed = false;
    const unlistens: UnlistenFn[] = [];
    const keep = (unlisten: UnlistenFn) => {
      if (disposed) {
        unlisten();
      } else {
        unlistens.push(unlisten);
      }
    };
    const failed = (failure: unknown) => console.error(failure);
    const read = () => {
      fetchStatus().then(accept, failed);
    };

    read();
    onDaemonStatus(accept).then(keep, failed);
    // Una finestra appena mostrata rilegge lo stato: il processo l'ha appena
    // osservato di nuovo.
    onWindowShown(read).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [accept]);

  const latest = useCallback(() => current.current, []);
  return { view, accept, latest };
}

/** La sola vista del daemon: per la finestra di pairing, che lo guarda ma non
 * lo governa. */
export function useDaemonView(): DaemonViewState {
  const { view } = useDaemonStream();
  return { view };
}

export function useDaemon(): DaemonState {
  const { view, accept, latest } = useDaemonStream();
  const [controllers, setControllers] = useState<ControllerList | null>(null);
  const [controllersError, setControllersError] = useState<CommandError | null>(null);
  const [busy, setBusy] = useState<DaemonAction | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  // Una risposta di `list_controllers` vale soltanto se nel frattempo non ne
  // è partita un'altra.
  const ticket = useRef(0);

  // L'errore di un'azione si riferisce a una fase: quando la fase cambia, non
  // ha più senso tenerlo sotto gli occhi.
  useEffect(() => {
    setError(null);
  }, [phase(view)]);

  const refreshControllers = useCallback(async () => {
    const current = latest();
    const request = ++ticket.current;
    if (current === null || current.state !== "running") {
      setControllers(null);
      setControllersError(null);
      return;
    }
    try {
      const list = await fetchControllers();
      if (request !== ticket.current) {
        return;
      }
      setControllers(list);
      setControllersError(null);
    } catch (failure: unknown) {
      if (request !== ticket.current) {
        return;
      }
      setControllers(null);
      setControllersError(toCommandError(failure));
    }
  }, [latest]);

  const run = useCallback(
    async (action: DaemonAction, job: () => Promise<DaemonView>) => {
      setBusy(action);
      setError(null);
      try {
        accept(await job());
      } catch (failure: unknown) {
        setError(toCommandError(failure));
      } finally {
        setBusy(null);
      }
    },
    [accept],
  );

  const start = useCallback(() => run("start", startDaemon), [run]);
  const stop = useCallback(() => run("stop", stopDaemon), [run]);
  const restart = useCallback(() => run("restart", restartDaemon), [run]);

  const revoke = useCallback(
    async (controllerId: string) => {
      setBusy("revoke");
      setError(null);
      try {
        await revokePhone(controllerId);
        // Una revoca non cambia la vista: l'elenco lo si ricarica da qui.
        await refreshControllers();
        return true;
      } catch (failure: unknown) {
        setError(toCommandError(failure));
        return false;
      } finally {
        setBusy(null);
      }
    },
    [refreshControllers],
  );

  const dismissError = useCallback(() => setError(null), []);

  // I permessi e il nome si cambiano a caldo (AD-071): il thread dell'hub
  // scrive il registro e applica il cambio, il daemon non si ferma e la vista
  // non cambia — l'elenco lo si ricarica dall'esito.
  const change = useCallback(
    async (action: DaemonAction, job: () => Promise<unknown>) => {
      setBusy(action);
      setError(null);
      try {
        await job();
        await refreshControllers();
        return true;
      } catch (failure: unknown) {
        setError(toCommandError(failure));
        return false;
      } finally {
        setBusy(null);
      }
    },
    [refreshControllers],
  );

  const setPermissions = useCallback(
    (controllerId: string, choice: PermissionChoice) =>
      change("permissions", () => setControllerPermissions(controllerId, choice)),
    [change],
  );

  const rename = useCallback(
    (controllerId: string, name: string) =>
      change("rename", () => renameController(controllerId, name)),
    [change],
  );

  useEffect(() => {
    let disposed = false;
    const unlistens: UnlistenFn[] = [];
    const keep = (unlisten: UnlistenFn) => {
      if (disposed) {
        unlisten();
      } else {
        unlistens.push(unlisten);
      }
    };
    const failed = (failure: unknown) => console.error(failure);
    const reload = () => {
      void refreshControllers();
    };

    // Una finestra appena mostrata ricarica ciò che le serve, e dopo un
    // pairing l'elenco dei telefoni può essere cambiato senza che la vista
    // del daemon cambi: lo dice il processo.
    onWindowShown(reload).then(keep, failed);
    onControllersChanged(reload).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [refreshControllers]);

  // I controller seguono la vista: l'evento arriva soltanto sui cambiamenti.
  useEffect(() => {
    void refreshControllers();
  }, [view, refreshControllers]);

  return {
    view,
    controllers,
    controllersError,
    busy,
    error,
    start,
    stop,
    restart,
    revoke,
    setPermissions,
    rename,
    refreshControllers,
    dismissError,
  };
}
