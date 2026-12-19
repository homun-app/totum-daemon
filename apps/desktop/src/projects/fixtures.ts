// Fixture dei progetti per le prove: gli stessi documenti che il processo Rust
// invia alla webview, con dati inventati di prova.

import type { PickedProject, ProjectView, ProjectsView } from "./types";

const HOME = "/Users/fabio";

export const LIMIT = 64;

/** Una cartella sotto la radice osservata: nessun avviso. */
export const inside: ProjectView = {
  projectId: "prj.5e1d9c4b7a3028f6",
  label: "totum-daemon",
  path: "/Users/fabio/Projects/totum-daemon",
  outside: [],
};

/** Una cartella fuori dalla radice che Claude Code osserva. */
export const outside: ProjectView = {
  projectId: "prj.0b1c2d3e4f506172",
  label: "notes",
  path: "/Volumes/Shared/notes",
  outside: [{ agent: "claude-code", root: HOME }],
};

/** Una cartella fuori dalla radice di due agenti. */
export const twoAgents: ProjectView = {
  ...outside,
  outside: [
    { agent: "claude-code", root: HOME },
    { agent: "zcode", root: HOME },
  ],
};

export const empty: ProjectsView = { projects: [], limit: LIMIT };

export const listed: ProjectsView = { projects: [inside, outside], limit: LIMIT };

/** L'elenco pieno: sessantaquattro progetti. */
export const full: ProjectsView = {
  projects: Array.from({ length: LIMIT }, (_, index) => ({
    ...inside,
    projectId: `prj.${index.toString(16).padStart(16, "0")}`,
    label: `progetto-${index}`,
    path: `/Users/fabio/Projects/progetto-${index}`,
  })),
  limit: LIMIT,
};

/** Una cartella scelta e risolta, dentro la radice. */
export const pickedInside: PickedProject = {
  path: "/Users/fabio/Projects/totum-daemon",
  label: "totum-daemon",
  listed: false,
  outside: [],
};

export const pickedOutside: PickedProject = {
  path: "/Volumes/Shared/notes",
  label: "notes",
  listed: false,
  outside: [{ agent: "claude-code", root: HOME }],
};

export const pickedTwoAgents: PickedProject = {
  ...pickedOutside,
  outside: [
    { agent: "claude-code", root: HOME },
    { agent: "zcode", root: HOME },
  ],
};
