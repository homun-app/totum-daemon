// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/updater`):
// la stessa forma in camelCase, tenuta a mano allineata. Una sola vista, emessa
// dal processo con `update-state` soltanto quando cambia: ciò che il manifest
// porta dell'aggiornamento è la versione e la data, mai le note.

/** Il canale degli aggiornamenti, scelto nelle impostazioni. */
export type Channel = "stable" | "beta";

/** Perché da qui non si controlla. */
export type UnavailableReason =
  | "notInstalled"
  | "diskImage"
  | "translocated"
  | "notApplications"
  | "noKey";

/** La categoria di un fallimento: l'interfaccia la traduce in una frase. */
export type UpdateErrorKind =
  | "network"
  | "unverified"
  | "daemonNotStopped"
  | "installFailed"
  | "authentication"
  | "unsupported"
  | "internal";

/** Un aggiornamento del manifest. */
export type Release = { version: string; date: string | null };

/** Che cosa si può rifare dopo un errore. */
export type Next =
  | { action: "download"; update: Release }
  | { action: "install"; update: Release };

type Current = {
  currentVersion: string;
  channel: Channel;
  /** Quando è riuscito l'ultimo controllo; `null` se non c'è mai stato. */
  checkedAtMs: number | null;
};

/** Lo stato degli aggiornamenti, come lo vede la webview. */
export type UpdateView =
  | { state: "unavailable"; reason: UnavailableReason; currentVersion: string }
  | ({ state: "idle" } & Current)
  | ({ state: "checking" } & Current)
  | ({ state: "available" } & Current & { update: Release })
  | ({
      state: "downloading";
    } & Current & {
      update: Release;
      receivedBytes: number;
      /** `null` se il server non dichiara la dimensione. */
      totalBytes: number | null;
    })
  | ({ state: "ready" } & Current & { update: Release })
  | ({ state: "installing" } & Current & { update: Release })
  | ({
      state: "error";
    } & Current & {
      kind: UpdateErrorKind;
      message: string;
      /** Che cosa si può rifare da qui, se qualcosa c'è. */
      next: Next | null;
    });

/** Le preferenze sugli aggiornamenti: il canale e il download automatico. */
export type UpdatePreferences = { channel: Channel; autoDownload: boolean };
