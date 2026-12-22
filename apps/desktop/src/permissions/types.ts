// I permessi di un telefono come li sceglie l'utente (AD-071): lo specchio
// di `PermissionChoice` del processo Rust (`src-tauri/src/permissions.rs`), gli
// stessi due interruttori del foglio di pairing e di «Edit permissions».

export type PermissionChoice = {
  /** «See and answer my agents»: il telefono vede le sessioni dell'hub e
   * decide approvazioni e domande, fino alla classe `high`. */
  seeAndAnswer: boolean;
  /** «Also let this phone start new sessions»: l'azione `startSession`. */
  startSessions: boolean;
};
