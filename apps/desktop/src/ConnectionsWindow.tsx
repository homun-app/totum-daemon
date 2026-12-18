// La finestra Connections: il contenitore che collega il componente
// presentazionale allo stato del daemon e ai comandi del processo Rust.

import { Connections } from "./components/Connections";
import { useDaemon } from "./daemon/useDaemon";
import { showPairingWindow } from "./pairing/api";

export function ConnectionsWindow() {
  const daemon = useDaemon();
  return (
    <Connections
      view={daemon.view}
      controllers={daemon.controllers}
      controllersError={daemon.controllersError}
      busy={daemon.busy !== null}
      error={daemon.error}
      onStart={() => void daemon.start()}
      onStop={() => void daemon.stop()}
      onRestart={() => void daemon.restart()}
      onPair={() => void showPairingWindow()}
      onRevoke={daemon.revoke}
      onDismissError={daemon.dismissError}
    />
  );
}
