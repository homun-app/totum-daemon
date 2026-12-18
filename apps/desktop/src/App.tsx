// La finestra popover: il contenitore che collega il componente presentazionale
// allo stato del daemon e ai comandi del processo Rust.

import { useState } from "react";
import { Popover } from "./components/Popover";
import { openConnections, quitApp, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemon } from "./daemon/useDaemon";
import { showPairingWindow } from "./pairing/api";

export default function App() {
  const daemon = useDaemon();
  // Gli errori dei due comandi che non passano dal `useDaemon`: aprire
  // Connections e uscire.
  const [commandError, setCommandError] = useState<CommandError | null>(null);

  return (
    <Popover
      view={daemon.view}
      controllers={daemon.controllers?.controllers ?? null}
      busy={daemon.busy !== null}
      error={daemon.error ?? commandError}
      onStart={() => void daemon.start()}
      onPair={() => {
        setCommandError(null);
        showPairingWindow().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onConnections={() => {
        setCommandError(null);
        openConnections().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onQuit={() => {
        quitApp().catch((failure: unknown) => setCommandError(toCommandError(failure)));
      }}
      onDismissError={() => {
        setCommandError(null);
        daemon.dismissError();
      }}
    />
  );
}
