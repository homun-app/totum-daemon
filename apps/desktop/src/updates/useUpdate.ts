// Lo stato degli aggiornamenti nella webview (DA7d): una vista letta
// all'apertura, l'evento `update-state` che arriva soltanto sui cambiamenti e
// le azioni. Il processo Rust è l'unico a parlare con la rete: qui non c'è
// polling. Un fallimento è già nella vista, con la sua categoria; un rifiuto
// del comando è del canale verso il processo e resta un errore della finestra.

import { useCallback, useEffect, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onWindowShown, toCommandError } from "../daemon/api";
import type { CommandError } from "../daemon/types";
import { checkUpdates, downloadUpdate, fetchUpdate, installUpdate, onUpdateState } from "./api";
import type { UpdateView } from "./types";

export type UpdateState = {
  /** L'ultima vista; `null` finché il processo non ha risposto. */
  view: UpdateView | null;
  /** L'errore di un comando verso il processo. */
  error: CommandError | null;
  check: () => Promise<void>;
  download: () => Promise<void>;
  install: () => Promise<void>;
  dismissError: () => void;
};

export function useUpdate(): UpdateState {
  const [view, setView] = useState<UpdateView | null>(null);
  const [error, setError] = useState<CommandError | null>(null);

  const accept = useCallback((next: UpdateView) => {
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
      fetchUpdate().then(accept, failed);
    };

    read();
    onUpdateState(accept).then(keep, failed);
    // Una finestra appena mostrata rilegge la vista: un evento arrivato
    // mentre era nascosta l'ha comunque aggiornata, ma nulla costa rileggere.
    onWindowShown(read).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [accept]);

  const run = useCallback(
    async (job: () => Promise<UpdateView>) => {
      setError(null);
      try {
        accept(await job());
      } catch (failure: unknown) {
        setError(toCommandError(failure));
      }
    },
    [accept],
  );

  const check = useCallback(() => run(checkUpdates), [run]);
  const download = useCallback(() => run(downloadUpdate), [run]);
  const install = useCallback(() => run(installUpdate), [run]);
  const dismissError = useCallback(() => setError(null), []);

  return { view, error, check, download, install, dismissError };
}
