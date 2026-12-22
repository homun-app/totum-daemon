// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/pairing`):
// la stessa forma in camelCase, tenuta a mano allineata a `pairing::view` e a
// `pairing::mod`. La webview non riceve mai l'URI del QR: soltanto il disegno.

/** Motivo di un rifiuto o di una conclusione della finestra di pairing (D12). */
export type PairingReason =
  | "alreadyOpen"
  | "unavailable"
  | "noWindow"
  | "wrongPhase"
  | "pairingMismatch"
  | "expired"
  | "localConfirmation"
  | "controller"
  | "attempts"
  | "linkLost"
  | "internal"
  /** AD-070: il telefono porta la chiave di una voce già attiva. */
  | "alreadyPaired"
  /** AD-070: la finestra è stata annullata da questo computer. */
  | "cancelled";

/** Come si è chiusa una finestra senza associazione. */
export type EndPhase = "expired" | "cancelled" | "failed" | "interrupted";

/** Il telefono che aspetta la conferma locale. */
export type PendingView = {
  name: string;
  /** Impronta della chiave, 16 esadecimali. */
  fingerprint: string;
  /** Codice di verifica di otto cifre, senza spazi. */
  code: string;
  controllerId: string;
};

/** Il telefono già attivo che porta la stessa chiave di quello che si stava
 * associando (AD-070): la finestra è finita e il foglio offre di revocarlo. */
export type PairingConflict = {
  controllerId: string;
  name: string;
};

export type PairingView =
  | { state: "listening"; pairingId: string; expiresAtMs: number }
  | {
      state: "awaitingConfirmation";
      pairingId: string;
      expiresAtMs: number;
      pending: PendingView;
    }
  | { state: "committing"; pairingId: string; name: string | null }
  | { state: "confirmed"; pairingId: string; name: string | null }
  | {
      state: "ended";
      phase: EndPhase;
      reason: PairingReason | null;
      name: string | null;
      /** La voce attiva con la stessa chiave (AD-070), soltanto con
       * `reason: "alreadyPaired"`. */
      conflict?: PairingConflict | null;
    };

/** La finestra appena aperta: il QR è un SVG, l'URI resta nel processo Rust. */
export type PairingOpenedView = {
  pairingId: string;
  qrSvg: string;
  /** Codice breve di sei cifre, senza spazi. */
  shortCode: string;
  /** Millisecondi dall'epoca Unix. */
  expiresAtMs: number;
  /** Porta del canale TLS dichiarata dal QR; `null` con il canale spento. */
  channelPort: number | null;
};

/** L'esito di una decisione locale, com'è nel contratto. */
export type PairingDecisionView = {
  accepted: boolean;
  reason: PairingReason | null;
};
