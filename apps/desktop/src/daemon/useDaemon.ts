// Lo stato del daemon nella webview: una vista che cambia soltanto quando il
// processo Rust emette `daemon-status`, i controller ricaricati quando la
// vista cambia e all'apertura della finestra, e le azioni. Nessun polling:
// chi osserva il daemon, ogni due secondi, è il processo Rust.

import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import {
  fetchControllers,
  fetchStatus,
  onDaemonStatus,
  onWindowShown,
  restartDaemon,
  revokePhone,
  startDaemon,
  stopDaemon,
  toCommandError,
  type DaemonAction,
} from "./api";
import type { CommandError, ControllerList, DaemonView } from "./types";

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
  refreshControllers: () => Promise<void>;
  dismissError: () => void;
};

/** La fase di una vista: cambia da `stopped` a `running`, non quando
 * cambiano i conteggi. */
export function phase(view: DaemonView | null): string {
  if (view === null) {
    return "unknown";
  }
  return view.state === "error" ? `error:${view.kind}` : view.state;
}

export function useDaemon(): DaemonState {
  const [view, setView] = useState<DaemonView | null>(null);
  const [controllers, setControllers] = useState<ControllerList | null>(null);
  const [controllersError, setControllersError] = useState<CommandError | null>(null);
  const [busy, setBusy] = useState<DaemonAction | null>(null);
  const [error, setError] = useState<CommandError | null>(null);
  const latest = useRef<DaemonView | null>(null);
  // Una risposta di `list_controllers` vale soltanto se nel frattempo non ne
  // è partita un'altra.
  const ticket = useRef(0);

  const accept = useCallback((next: DaemonView) => {
    // L'errore di un'azione si riferisce a una fase: quando la fase cambia,
    // non ha più senso tenerlo sotto gli occhi.
    if (phase(latest.current) !== phase(next)) {
      setError(null);
    }
    latest.current = next;
    setView(next);
  }, []);

  const refreshControllers = useCallback(async () => {
    const current = latest.current;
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
  }, []);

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
    const failed = (failure: unknown) => setError(toCommandError(failure));
    const read = () => {
      fetchStatus().then(accept, failed);
    };

    read();
    onDaemonStatus(accept).then(keep, (failure: unknown) => console.error(failure));
    // Una finestra appena mostrata ricarica ciò che le serve.
    onWindowShown(() => {
      read();
      void refreshControllers();
    }).then(keep, (failure: unknown) => console.error(failure));
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [accept, refreshControllers]);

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
    refreshControllers,
    dismissError,
  };
}
