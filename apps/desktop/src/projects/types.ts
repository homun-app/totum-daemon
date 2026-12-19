// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/projects`):
// la stessa forma in camelCase, tenuta a mano allineata.

/** Un agente che da una cartella non può partire, con la radice che osserva
 * (com'è scritta nella sua voce di `adapters.json`). */
export type Outside = { agent: string; root: string };

/** Una riga dell'elenco: l'etichetta che il telefono vede e il percorso, che
 * resta sul computer dell'utente. */
export type ProjectView = {
  projectId: string;
  label: string;
  path: string;
  outside: Outside[];
};

export type ProjectsView = { projects: ProjectView[]; limit: number };

/** Una cartella scelta col selettore di sistema e risolta dal processo Rust:
 * è ciò che il foglio di conferma mostra prima di aggiungerla. */
export type PickedProject = {
  path: string;
  label: string;
  listed: boolean;
  outside: Outside[];
};
