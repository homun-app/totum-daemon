// La finestra di pairing: il contenitore che collega il componente allo stato
// del daemon, alla finestra del pairing e ai comandi del processo Rust.
//
// Il pairing si apre da qui, una volta per richiesta: quando il daemon è in
// esecuzione col canale del telefono acceso; lo stato segue dal thread che la
// osserva (`usePairing`). Col canale spento la finestra lo accende da sé, con
// un clic (`useChannel`), e col daemon fermo lo avvia: nessun comando da
// terminale. Chiudere la finestra — anche con Escape — lo dice al processo,
// che decide se il rifiuto è dovuto.
//
// Dal 22 dicembre 2026 (AD-070) una finestra aperta altrove non blocca: il
// riquadro offre di annullarla e aprire una nuova; e il conflitto con un
// telefono già attivo offre «Revoke and pair again» — la revoca di D14, poi un
// codice nuovo.

import { useCallback, useEffect, useState } from "react";
import { startDaemon, openConnections, revokePhone, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { closePairing } from "./pairing/api";
import { useChannel } from "./pairing/useChannel";
import { usePairing } from "./pairing/usePairing";
import { Pairing } from "./components/Pairing";
import { useSettings } from "./settings/useSettings";

export function PairingWindow() {
  // Le preferenze arrivano dal processo: la lingua e l'aspetto cambiano in
  // tutte le finestre con lo stesso evento.
  useSettings();
  const pairing = usePairing(true);
  const [commandError, setCommandError] = useState<CommandError | null>(null);
  // Col canale del telefono spento la finestra lo accende da sé (DA4), con un
  // clic; col daemon fermo lo avvia dallo stesso percorso del popover.
  const channel = useChannel();

  // Escape chiude la finestra: in ascolto la lascia vivere sul daemon, in
  // conferma è «Decline», come il pulsante.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        void closePairing().catch((failure: unknown) =>
          setCommandError(toCommandError(failure)),
        );
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const close = useCallback(
    () =>
      void closePairing().catch((failure: unknown) =>
        setCommandError(toCommandError(failure)),
      ),
    [],
  );

  const openConnectionsThenClose = useCallback(() => {
    void openConnections()
      .then(() => closePairing())
      .catch((failure: unknown) => setCommandError(toCommandError(failure)));
  }, []);

  // «Revoke and pair again» (AD-070): la revoca applicata dal daemon, poi una
  // finestra nuova. La revoca non dice «fatto» finché il daemon non l'ha
  // applicata: l'errore resta nel riquadro.
  const revokeAndPair = useCallback(
    (controllerId: string) => {
      setCommandError(null);
      void revokePhone(controllerId)
        .then(() => pairing.newCode())
        .catch((failure: unknown) => setCommandError(toCommandError(failure)));
    },
    [pairing],
  );

  return (
    <Pairing
      daemon={pairing.view}
      opened={pairing.opened}
      status={pairing.status}
      busy={pairing.busy}
      error={commandError ?? pairing.error}
      now={pairing.now}
      totalMs={pairing.totalMs}
      onAccept={pairing.accept}
      onDecline={pairing.decline}
      onNewCode={pairing.newCode}
      onClose={close}
      onOpenConnections={openConnectionsThenClose}
      onReplace={pairing.replace}
      onRevokeAndPair={revokeAndPair}
      onEnableChannel={channel.turnOn}
      channelBusy={channel.busy}
      channelError={channel.error}
      onStart={() => void startDaemon().catch((failure: unknown) => setCommandError(toCommandError(failure)))}
    />
  );
}
