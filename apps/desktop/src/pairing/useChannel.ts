// Accendere il canale del telefono dal pairing (dal 21 dicembre 2026, dal
// feedback sul primo DMG): con un clic, dal riquadro del canale spento, lo
// stesso percorso delle impostazioni di DA4 — `set_channel`: il daemon è
// fermato se è in esecuzione, `channel.json` è scritto come `totum channel
// enable --confirm` e il daemon è riavviato —, senza un'altra conferma: il
// riquadro ha già detto che il daemon riavvia. L'avanzamento lo dice la vista
// del daemon, che il chiamante ha già; un errore resta qui, e il pulsante
// ritenta. Non c'è un comando di amministrazione per accendere il canale e
// non serve: il listener si apre all'avvio del daemon, prima del journal e
// dell'hub (D13 P5), e `channel.json` si scrive sotto il lock che il daemon
// tiene per tutta la vita (D3 P5), quindi anche dal daemon il cambio
// vorrebbe il riavvio.

import { useCallback, useState } from "react";
import { toCommandError } from "../daemon/api";
import type { CommandError } from "../daemon/types";
import { setChannel } from "../settings/api";

export type ChannelTurning = {
  /** L'ascolto sta cambiando: il pulsante attende e la riga dice cosa fa il
   * daemon. */
  busy: boolean;
  /** L'ascolto non si è acceso: lo dice il riquadro. */
  error: CommandError | null;
  /** «Turn on phone channel». */
  turnOn: () => void;
};

export function useChannel(): ChannelTurning {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<CommandError | null>(null);

  const turnOn = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      await setChannel(true);
    } catch (failure: unknown) {
      setError(toCommandError(failure));
    } finally {
      setBusy(false);
    }
  }, []);

  return { busy, error, turnOn: () => void turnOn() };
}
