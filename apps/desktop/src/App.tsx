// La finestra popover: il contenitore che collega il componente
// presentazionale allo stato del daemon, alle preferenze dell'applicazione,
// agli aggiornamenti (DA7d) e ai comandi del processo Rust. La finestra è
// trasparente e alta quanto la scheda (AD-069): la misura è di `usePopoverFit`.

import { useRef, useState } from "react";
import { Popover } from "./components/Popover";
import { openConnections, quitApp, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemon } from "./daemon/useDaemon";
import { usePopoverFit } from "./popover/fit";
import { showPairingWindow } from "./pairing/api";
import { showPage } from "./navigation";
import { useSettings } from "./settings/useSettings";
import { useUpdate } from "./updates/useUpdate";

export default function App() {
  const daemon = useDaemon();
  // Gli aggiornamenti arrivano dal processo con un evento per volta.
  const update = useUpdate();
  // Le preferenze arrivano dal processo: la lingua e l'aspetto cambiano in
  // tutte le finestre con lo stesso evento.
  useSettings();
  // Gli errori dei comandi che non passano dal `useDaemon`: aprire
  // Connections, aprire le impostazioni, uscire e — da DA7d — installare un
  // aggiornamento, che passa dal `useUpdate`.
  const [commandError, setCommandError] = useState<CommandError | null>(null);
  // La scheda del popover: se ne dichiara l'altezza al processo, che porta
  // la finestra a quella misura.
  const sheet = useRef<HTMLElement>(null);
  usePopoverFit(sheet);

  return (
    <Popover
      ref={sheet}
      view={daemon.view}
      controllers={daemon.controllers?.controllers ?? null}
      busy={daemon.busy !== null || update.view?.state === "installing"}
      error={daemon.error ?? commandError ?? update.error}
      update={update.view}
      onInstallUpdate={() => void update.install()}
      onStart={() => void daemon.start()}
      onPair={() => {
        setCommandError(null);
        showPairingWindow().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onConnections={() => {
        setCommandError(null);
        openConnections().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onSettings={() => {
        setCommandError(null);
        showPage("settings").catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onQuit={() => {
        quitApp().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onDismissError={() => {
        setCommandError(null);
        update.dismissError();
        daemon.dismissError();
      }}
    />
  );
}
