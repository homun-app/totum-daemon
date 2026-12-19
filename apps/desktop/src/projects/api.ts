// I comandi Tauri della pagina Projects (N6, AD-059): il processo Rust è l'unico
// che legge e scrive `projects.json` — con la libreria di `totum projects` — e
// che apre il selettore di cartelle di sistema; la webview riceve l'elenco, con
// i percorsi che restano sul computer, e gli errori tipizzati.

import { call } from "../daemon/api";
import type { DaemonView } from "../daemon/types";
import type { PickedProject, ProjectsView } from "./types";

/** L'elenco dei progetti consentiti, letto senza lock. */
export const fetchProjects = () => call<ProjectsView>("projects_list");
/** Apre il selettore di cartelle: `null` se l'utente l'ha chiuso senza scegliere. */
export const pickFolder = () => call<PickedProject | null>("projects_pick_folder");
/** Aggiunge una cartella: la conferma è già stata data nel foglio. */
export const addProject = (path: string) => call<DaemonView>("projects_add", { path });
/** Toglie un progetto: la conferma sulla riga è già stata data. */
export const removeProject = (projectId: string) =>
  call<DaemonView>("projects_remove", { projectId });
