// La finestra di pairing: il contenitore che collega il componente allo stato
// del daemon, alla finestra del pairing e ai comandi del processo Rust.
//
// Il pairing si apre da qui, una volta per richiesta: quando il daemon è in
// esecuzione col canale del telefono acceso. Lo stato della finestra arriva
// poi dal thread che la segue; il conto alla rovescia è soltanto l'orologio
// locale. Chiudere la finestra — anche con Escape — lo dice al processo, che
// decide se il rifiuto è dovuto.

import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { onWindowShown, openConnections, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemonView } from "./daemon/useDaemon";
import {
  closePairing,
  onPairingStatus,
  pairingConfirm,
  pairingOpen,
  pairingStatus,
  pairingWindowVisible,
} from "./pairing/api";
import { isTerminal } from "./pairing/format";
import type { PairingOpenedView, PairingView } from "./pairing/types";
import { Pairing } from "./components/Pairing";
import { useSettings } from "./settings/useSettings";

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

export function PairingWindow() {
  const { view } = useDaemonView();
  // Le preferenze arrivano dal processo: la lingua e l'aspetto cambiano in
  // tutte le finestre con lo stesso evento.
  useSettings();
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
    // La finestra torna visibile: quella seguita dal processo è ancora viva e
    // questa pagina la mostra di nuovo, oppure è una richiesta nuova.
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

    onPairingStatus(setStatus).then(keep, failed);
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
    // Escape chiude la finestra: in ascolto la lascia vivere sul daemon, in
    // conferma è «Decline», come il pulsante.
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        void closePairing().catch(failed);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      disposed = true;
      window.removeEventListener("keydown", onKey);
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [failed]);

  const decide = useCallback(
    async (accepted: boolean) => {
      if (status === null || status.state !== "awaitingConfirmation" || busy !== null) {
        return;
      }
      setBusy("deciding");
      setError(null);
      try {
        await pairingConfirm(status.pairingId, accepted);
        setDecided(true);
      } catch (failure: unknown) {
        setError(toCommandError(failure));
      } finally {
        setBusy(null);
      }
    },
    [status, busy],
  );

  const close = useCallback(() => void closePairing().catch(failed), [failed]);

  const openConnectionsThenClose = useCallback(() => {
    void openConnections()
      .then(() => closePairing())
      .catch(failed);
  }, [failed]);

  return (
    <Pairing
      daemon={view}
      opened={opened}
      status={status}
      busy={busy !== null || decided}
      error={error}
      now={now}
      totalMs={totalMs}
      onAccept={() => void decide(true)}
      onDecline={() => void decide(false)}
      onNewCode={() => void open()}
      onClose={close}
      onOpenConnections={openConnectionsThenClose}
    />
  );
}
