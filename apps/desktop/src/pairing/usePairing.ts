// La finestra di pairing del daemon come stato dell'interfaccia (DA3, DA5):
// il contenuto di `PairingWindow` e del terzo passo del benvenuto.
//
// Il pairing si apre da qui, una volta per richiesta: quando il daemon è in
// esecuzione col canale del telefono acceso. Lo stato della finestra arriva
// poi dal thread che la segue; il conto alla rovescia è soltanto l'orologio
// locale. La finestra di pairing usa `resume` per ritrovare, quando torna
// visibile, quella seguita dal processo; il benvenuto no: comincia da una
// richiesta nuova.

import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onWindowShown, toCommandError } from "../daemon/api";
import type { CommandError, DaemonView } from "../daemon/types";
import { useDaemonView } from "../daemon/useDaemon";
import {
  onPairingStatus,
  pairingConfirm,
  pairingOpen,
  pairingStatus,
  pairingWindowVisible,
} from "./api";
import type { PermissionChoice } from "../permissions/types";
import { isTerminal } from "./format";
import type { PairingOpenedView, PairingView } from "./types";

type Busy = "opening" | "deciding" | null;

/** L'orologio del conto alla rovescia: avanza di un secondo finché serve. */
function useNow(running: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!running) {
      return;
    }
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [running]);
  return now;
}

export type PairingController = {
  /** La vista del daemon: decide se il pairing può aprirsi. */
  view: DaemonView | null;
  /** La finestra aperta; `null` finché il processo non l'ha aperta. */
  opened: PairingOpenedView | null;
  /** L'ultima vista della finestra, dal thread che la segue. */
  status: PairingView | null;
  /** Una decisione è in corso, o è stata data e la finestra non l'ha ancora registrata. */
  busy: boolean;
  error: CommandError | null;
  now: number;
  /** Quanto durava la finestra all'apertura: l'anello del conto alla rovescia. */
  totalMs: number;
  /** «Codes match, connect», coi permessi scelti nel foglio (AD-071). */
  accept: (choice: PermissionChoice) => void;
  /** «Decline». */
  decline: () => void;
  /** «New code»: una finestra nuova, un codice nuovo. */
  newCode: () => void;
};

export function usePairing(resume: boolean): PairingController {
  const { view } = useDaemonView();
  const [opened, setOpened] = useState<PairingOpenedView | null>(null);
  const [status, setStatus] = useState<PairingView | null>(null);
  const [busy, setBusy] = useState<Busy>(null);
  // La decisione è stata consegnata e la finestra non l'ha ancora registrata:
  // i pulsanti restano spenti, così una seconda pressione non arriva al daemon.
  const [decided, setDecided] = useState(false);
  const [error, setError] = useState<CommandError | null>(null);
  const [totalMs, setTotalMs] = useState(0);
  // Ogni richiesta di aprire il pairing: una nuova finestra, un nuovo codice.
  const [request, setRequest] = useState(0);
  const opening = useRef(false);
  const attempted = useRef(false);
  const latest = useRef({ view, opened });
  latest.current = { view, opened };
  const now = useNow(opened !== null && status !== null && !isTerminal(status));

  const open = useCallback(async () => {
    if (opening.current) {
      return;
    }
    opening.current = true;
    attempted.current = true;
    setBusy("opening");
    setError(null);
    setOpened(null);
    setStatus(null);
    setDecided(false);
    try {
      const next = await pairingOpen();
      setOpened(next);
      setStatus({ state: "listening", pairingId: next.pairingId, expiresAtMs: next.expiresAtMs });
      setTotalMs(Math.max(0, next.expiresAtMs - Date.now()));
    } catch (failure: unknown) {
      setError(toCommandError(failure));
    } finally {
      opening.current = false;
      setBusy(null);
    }
  }, []);

  // Il pairing si apre da solo, una volta per richiesta, appena il daemon è in
  // esecuzione col canale acceso: con il canale spento la finestra aspetta.
  const ready = view !== null && view.state === "running" && view.channel?.state !== "off";
  useEffect(() => {
    if (ready && !attempted.current) {
      void open();
    }
  }, [ready, request, open]);

  // La fase della finestra cambia: la decisione consegnata è stata registrata.
  useEffect(() => {
    setDecided(false);
  }, [status?.state]);

  const failed = useCallback((failure: unknown) => setError(toCommandError(failure)), []);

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
    onPairingStatus(setStatus).then(keep, failed);
    if (resume) {
      // La finestra torna visibile: quella seguita dal processo è ancora viva
      // e questa pagina la mostra di nuovo, oppure è una richiesta nuova.
      const shown = async () => {
        let current: PairingView | null;
        try {
          current = await pairingStatus();
        } catch (failure: unknown) {
          setError(toCommandError(failure));
          return;
        }
        if (disposed) {
          return;
        }
        setStatus(current);
        if (current === null || isTerminal(current) || latest.current.opened === null) {
          attempted.current = false;
          setOpened(null);
          setError(null);
          setDecided(false);
          setRequest((count) => count + 1);
        }
      };
      onWindowShown(() => void shown()).then(keep, failed);
      // Una finestra mostrata prima che questa pagina fosse caricata avrebbe
      // perso l'evento: si chiede al processo se è visibile.
      pairingWindowVisible()
        .then((visible) => {
          if (visible) {
            void shown();
          }
        })
        .catch(failed);
    }
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [failed, resume]);

  const decide = useCallback(
    async (accepted: boolean, choice?: PermissionChoice) => {
      if (status === null || status.state !== "awaitingConfirmation" || busy !== null) {
        return;
      }
      setBusy("deciding");
      setError(null);
      try {
        await pairingConfirm(status.pairingId, accepted, choice);
        setDecided(true);
      } catch (failure: unknown) {
        setError(toCommandError(failure));
      } finally {
        setBusy(null);
      }
    },
    [status, busy],
  );

  return {
    view,
    opened,
    status,
    busy: busy !== null || decided,
    error,
    now,
    totalMs,
    accept: (choice) => void decide(true, choice),
    decline: () => void decide(false),
    newCode: () => void open(),
  };
}
