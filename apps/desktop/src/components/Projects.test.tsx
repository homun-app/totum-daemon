import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { running, stopped } from "../daemon/fixtures";
import i18n from "../i18n";
import {
  empty,
  full,
  inside,
  listed,
  outside,
  pickedInside,
  pickedOutside,
  pickedTwoAgents,
  twoAgents,
} from "../projects/fixtures";
import type { PickedProject, ProjectView, ProjectsView } from "../projects/types";
import { plain } from "../testutils";
import { ProjectDialog } from "./ProjectDialog";
import { ProjectRow, Projects, type ProjectsProps } from "./Projects";

const noop = () => {};

const handlers = {
  view: null,
  picked: null,
  busy: null,
  daemonBusy: false,
  error: null,
  notice: null,
  onAdd: noop,
  onConfirmAdd: noop,
  onCancelAdd: noop,
  onRemove: noop,
  onStart: noop,
  onNavigate: noop,
  onDismissError: noop,
};

/** La pagina con l'elenco dato. */
function page(projects: ProjectsView | null, overrides: Partial<ProjectsProps> = {}) {
  return plain(renderToString(<Projects projects={projects} {...handlers} {...overrides} />));
}

/** Il foglio di conferma di un'aggiunta. */
function sheet(picked: PickedProject, runningDaemon = true, busy = false) {
  return plain(
    renderToString(
      <ProjectDialog
        picked={picked}
        running={runningDaemon}
        busy={busy}
        onConfirm={noop}
        onCancel={noop}
      />,
    ),
  );
}

/** Una riga dell'elenco; col daemon in esecuzione, a meno che non si dica. */
function row(project: ProjectView, confirming = false, busy = false, running = true) {
  return plain(
    renderToString(
      <ProjectRow
        project={project}
        confirming={confirming}
        running={running}
        busy={busy}
        onRemove={noop}
        onConfirm={noop}
        onCancel={noop}
      />,
    ),
  );
}

/** Quante volte compare un testo. */
function count(html: string, needle: string): number {
  return html.split(needle).length - 1;
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("pagina Projects", () => {
  it("prima della lettura non mostra l'elenco, e la barra laterale ha sei pagine", () => {
    const html = page(null);
    expect(html).toContain(">Projects</h1>");
    expect(html).toContain(
      "Folders phones can start agents in. The phone picks one of these folders and never sees the path.",
    );
    expect(html).toContain("Reading the projects…");
    expect(html).toContain(">Add…</button>");
    expect(html).not.toContain(">Remove</button>");
    expect(html).not.toContain("/Users/fabio");
    // La barra laterale: Connections, Agents, Projects, What's new, Diagnostics
    // e Settings, con Projects in rilievo.
    expect(html.indexOf(">Connections</button>")).toBeLessThan(html.indexOf(">Agents</button>"));
    expect(html.indexOf(">Agents</button>")).toBeLessThan(html.indexOf(">Projects</button>"));
    expect(html.indexOf(">Projects</button>")).toBeLessThan(html.indexOf(">What's new</button>"));
    expect(html.indexOf(">What's new</button>")).toBeLessThan(html.indexOf(">Diagnostics</button>"));
    expect(html.indexOf(">Diagnostics</button>")).toBeLessThan(html.indexOf(">Settings</button>"));
    expect(html).toMatch(/class="nav nav--active" aria-current="page">/);
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html.indexOf('aria-current="page"')).toBeLessThan(html.indexOf(">Projects</button>"));
    expect(html).toContain('aria-label="Pages"');
  });

  it("la sezione è un blocco con titolo e nota, come le tabelle di Connections", () => {
    // Come «Phones» e «Agents» di Connections: un titolo di sezione, la nota
    // accanto e la tabella sotto; la colonna delle azioni ha il nome
    // dell'azione, nascosto.
    const html = page(listed);
    expect(html).toContain('<section class="block" aria-labelledby="projects-on-this-computer">');
    expect(html).toContain('<h2 class="block__title" id="projects-on-this-computer">Allowed folders</h2>');
    expect(html).toContain(
      '<span class="block__note">The path stays on this computer: phones see only the name.</span>',
    );
    expect(html.indexOf("Allowed folders</h2>")).toBeLessThan(html.indexOf('<table class="table">'));
    expect(html).toContain('<span class="visually-hidden">Remove</span>');
    expect(html).not.toContain(">Actions</span>");
    expect(html).not.toContain("agents__caption");
  });

  it("l'elenco mostra nome e cartella, con «Remove» e l'avviso per una cartella fuori dalla radice osservata", () => {
    const html = page(listed);
    // Il nome e il percorso, che sul computer dell'utente si può vedere.
    expect(html).toContain("totum-daemon");
    expect(html).toContain("/Users/fabio/Projects/totum-daemon");
    expect(html).toContain("notes");
    expect(html).toContain("/Volumes/Shared/notes");
    expect(count(html, ">Remove</button>")).toBe(2);
    expect(count(html, ">Add…</button>")).toBe(1);
    // L'avviso sta sulla riga della cartella fuori, con l'agente e la radice;
    // la cartella dentro non lo ha.
    expect(html).toContain(
      "Claude Code can't start from this folder: it only sees /Users/fabio.",
    );
    expect(count(html, "can't start from this folder")).toBe(1);
    expect(html.indexOf("totum-daemon")).toBeLessThan(
      html.indexOf("Claude Code can't start from this folder"),
    );
    // Il percorso resta nell'applicazione.
    expect(html).toContain("The path stays on this computer: phones see only the name.");
    expect(html).not.toContain("Reading the projects");
  });

  it("un agente che Totum non nomina resta col suo nome, e più agenti sono una riga ciascuno", () => {
    const gemini: ProjectView = {
      ...outside,
      outside: [{ agent: "gemini-cli", root: "/Users/fabio" }],
    };
    const html = page({ projects: [gemini], limit: 64 });
    expect(html).toContain("gemini-cli can't start from this folder: it only sees /Users/fabio.");
    const both = page({ projects: [twoAgents], limit: 64 });
    expect(both).toContain("Claude Code can't start from this folder: it only sees /Users/fabio.");
    expect(both).toContain("ZCode can't start from this folder: it only sees /Users/fabio.");
    expect(
      both.indexOf("Claude Code can't start from this folder") <
        both.indexOf("ZCode can't start from this folder"),
    ).toBe(true);
  });

  it("senza progetti la pagina lo dice nella tabella, e al limite «Add…» è spento", () => {
    const emptyPage = page(empty);
    expect(emptyPage).toContain("No projects yet.");
    expect(emptyPage).toContain("Add a folder to let phones start an agent in it.");
    // Come le tabelle di Connections e Diagnostics: la riga vuota sta nella
    // tabella, nel colore delle note.
    expect(emptyPage).toContain('<tr class="table__row table__row--muted"><td colSpan="3">');
    expect(emptyPage).toContain(">Add…</button>");
    expect(emptyPage).not.toContain(">Remove</button>");
    // Sessantaquattro progetti: l'elenco è pieno.
    const fullPage = page(full);
    expect(count(fullPage, ">Remove</button>")).toBe(64);
    expect(fullPage).toContain("The list is full: remove a project before adding another.");
    expect(fullPage).toContain('class="button button--primary" disabled="">Add…</button>');
  });

  it("con il daemon fermo l'elenco si legge lo stesso; senza radice di stato «Add…» è spento", () => {
    const halted = page(listed, { view: stopped });
    expect(halted).toContain("The daemon is not running.");
    expect(count(halted, ">Start daemon</button>")).toBe(1);
    expect(halted).toContain(">Add…</button>");
    expect(count(halted, ">Remove</button>")).toBe(2);
    // La lettura è in corso o non riuscita: l'elenco non c'è.
    const unset = page(empty, { view: { state: "error", kind: "stateAbsent", message: "/stato" } });
    expect(count(unset, ">Start daemon</button>")).toBe(1);
    expect(unset).toContain("Start the daemon once before adding a project.");
    expect(count(unset, 'class="button button--primary" disabled="">Add…</button>')).toBe(1);
  });

  it("un'azione lunga si vede e spegne le azioni", () => {
    const adding = page(listed, { busy: { action: "add" } });
    expect(adding).toContain('class="button button--primary" disabled="">Adding…</button>');
    expect(count(adding, 'disabled="">Remove</button>')).toBe(2);
    // La rimozione si vede sulla sua riga e spegne anche «Add…».
    const removing = page(listed, { busy: { action: "remove", projectId: inside.projectId } });
    expect(removing).toContain(">Removing…</button>");
    expect(removing).toContain('class="button button--primary" disabled="">Add…</button>');
    expect(count(removing, 'disabled="">Remove</button>')).toBe(1);
  });

  it("un errore va nell'avviso della pagina, e una cartella già in elenco in una nota", () => {
    const html = page(listed, {
      error: { kind: "projectsConfig", message: "progetti non validi: revisione nulla" },
    });
    expect(html).toContain('role="alert"');
    expect(html).toContain("The project list can't be used");
    expect(html).toContain("progetti non validi: revisione nulla");
    const notice = page(listed, { notice: { name: "totum-daemon" } });
    expect(notice).toContain('role="status"');
    expect(notice).toContain("“totum-daemon” is already in the list.");
    expect(notice).not.toContain('role="dialog"');
  });
});

describe("riga di un progetto", () => {
  it("ha «Remove», che chiede conferma sulla riga; da fermo dice che vale dal prossimo avvio", () => {
    const plainRow = row(inside);
    expect(plainRow).toContain(">Remove</button>");
    expect(plainRow).not.toContain("Remove this folder?");
    expect(plainRow).not.toContain("The daemon restarts");
    expect(plainRow).not.toContain("next time the daemon starts");
    const asked = row(inside, true);
    expect(asked).toContain("Remove this folder?");
    expect(asked).toContain('class="button button--small button--danger">Remove</button>');
    expect(asked).toContain(">Cancel</button>");
    // Da N7, con il daemon in esecuzione la modifica ha effetto subito: la
    // riga non parla di riavvio.
    expect(asked).not.toContain("The daemon restarts");
    expect(asked).not.toContain("next time the daemon starts");
    // Da fermo la riga dice che vale dal prossimo avvio.
    const halted = row(inside, true, false, false);
    expect(halted).toContain("It applies the next time the daemon starts.");
    expect(halted).not.toContain("reconnect");
    // Un'azione in corso spegne i pulsanti.
    const busy = row(inside, false, true);
    expect(busy).toContain('class="button button--small" disabled="">Remove</button>');
    const askedBusy = row(inside, true, true);
    expect(askedBusy).toContain('class="button button--small button--danger" disabled="">Remove</button>');
    expect(askedBusy).toContain('class="button button--small" disabled="">Cancel</button>');
  });
});

describe("foglio di conferma di un'aggiunta", () => {
  it("nomina la cartella e il percorso esatto, e da acceso non parla di riavvio", () => {
    const html = sheet(pickedInside);
    expect(html).toContain('role="dialog"');
    expect(html).toContain("Add “totum-daemon”?");
    expect(html).toContain(
      "Phones that can start sessions can start an agent in this folder.",
    );
    expect(html).toContain("/Users/fabio/Projects/totum-daemon");
    expect(html).toContain(">Add</button>");
    expect(html).toContain(">Cancel</button>");
    expect(html).not.toContain("can't start from this folder");
    // Da N7, con il daemon in esecuzione la modifica ha effetto subito: nel
    // foglio non c'è nulla sul riavvio.
    expect(html).not.toContain("The daemon restarts");
    expect(html).not.toContain("next time the daemon starts");
    expect(html).not.toContain("↺");
  });

  it("avvisa che un agente non può partire da una cartella fuori dalla sua radice", () => {
    const html = sheet(pickedOutside);
    expect(html).toContain("Add “notes”?");
    expect(html).toContain(
      "Claude Code can't start from this folder: it only sees /Users/fabio.",
    );
    const both = sheet(pickedTwoAgents);
    expect(both).toContain("Claude Code can't start from this folder");
    expect(both).toContain("ZCode can't start from this folder");
  });

  it("con il daemon fermo vale dal prossimo avvio", () => {
    const html = sheet(pickedInside, false);
    expect(html).toContain("It applies the next time the daemon starts.");
    expect(html).not.toContain("reconnect");
  });

  it("un'azione in corso tiene i pulsanti spenti e lo dice", () => {
    const html = sheet(pickedInside, true, true);
    expect(html).toContain('class="button button--primary" disabled="">Adding…</button>');
    expect(html).toContain('class="button" disabled="">Cancel</button>');
  });
});

describe("pagina Projects in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = page(listed, { view: stopped });
    for (const text of [
      ">Progetti</h1>",
      ">Connessioni</button>",
      ">Agenti</button>",
      ">Progetti</button>",
      ">Novità</button>",
      ">Diagnostica</button>",
      ">Impostazioni</button>",
      "Le cartelle da cui i telefoni possono avviare agenti.",
      "/Volumes/Shared/notes",
      "Claude Code non può avviare da questa cartella: vede soltanto /Users/fabio.",
      "Il percorso resta su questo computer: i telefoni vedono soltanto il nome.",
      ">Aggiungi…</button>",
      ">Rimuovi</button>",
      "Il daemon non è in esecuzione.",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain(">Add…</button>");
    expect(html).not.toContain(">Settings</button>");

    const asked = row(outside, true);
    expect(asked).toContain("Rimuovere questa cartella?");
    expect(asked).toContain(">Annulla</button>");
    expect(asked).not.toContain("riavvia");
    const haltedRow = row(outside, true, false, false);
    expect(haltedRow).toContain("Si applica al prossimo avvio del daemon.");

    const dialog = sheet(pickedOutside);
    for (const text of [
      "Aggiungere “notes”?",
      "I telefoni che possono avviare sessioni possono avviare un agente in questa cartella.",
      "Claude Code non può avviare da questa cartella: vede soltanto /Users/fabio.",
      ">Aggiungi</button>",
      ">Annulla</button>",
    ]) {
      expect(dialog, text).toContain(text);
    }
    expect(dialog).not.toContain("riavvia");
    const halted = sheet(pickedInside, false);
    expect(halted).toContain("Si applica al prossimo avvio del daemon.");
  });

  it("rende l'avviso di un errore nell'altra lingua", async () => {
    await i18n.changeLanguage("it");
    const html = page(listed, {
      view: running(),
      error: { kind: "projectsConfig", message: "x" },
    });
    expect(html).toContain("L'elenco dei progetti non è utilizzabile");
  });
});
