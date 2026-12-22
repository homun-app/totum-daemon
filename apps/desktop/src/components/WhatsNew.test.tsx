import { renderToString } from "react-dom/server";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { claudeCode, connectedClaudeCode, zcode } from "../agents/fixtures";
import type { AgentRow } from "../agents/types";
import { stopped } from "../daemon/fixtures";
import i18n from "../i18n";
import { plain } from "../testutils";
import { afterUpdate, firstRun, INSTALLED_AT_MS, withoutNotes } from "../whatsnew/fixtures";
import { Connections } from "./Connections";
import { WhatsNew, NotesPanel } from "./WhatsNew";

const noop = () => {};

const handlers = {
  view: stopped,
  rows: null,
  busy: null,
  failure: null,
  error: null,
  unseen: false,
  onConnect: noop,
  onRetry: noop,
  onDismissFailure: noop,
  onNavigate: noop,
  onDismissError: noop,
};

/** La pagina con la vista delle note data. */
function page(notes: ComponentProps<typeof WhatsNew>["notes"], overrides: Partial<ComponentProps<typeof WhatsNew>> = {}) {
  return plain(renderToString(<WhatsNew {...handlers} notes={notes} today={TODAY} {...overrides} />));
}

/** Il pomeriggio del giorno dell'installazione delle fixture. */
const TODAY = INSTALLED_AT_MS + 9 * 60 * 60 * 1000;

/** ZCode non è installato su questo computer. */
const missingZCode: AgentRow = { ...zcode, found: null, connect: [] };

/** Quante volte compare un testo. */
function count(html: string, needle: string): number {
  return html.split(needle).length - 1;
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("pagina What's new", () => {
  it("prima della lettura attende, con il titolo e la barra laterale", () => {
    const html = page(null);
    expect(html).toContain(">What's new</h1>");
    expect(html).toContain("Reading the release notes…");
    expect(html).not.toContain("New integrations");
    expect(html).not.toContain("Release notes for this version aren't included.");
    // Connections, Agents, What's new, Diagnostics, Settings: What's new in rilievo.
    expect(html.indexOf(">Agents</button>")).toBeLessThan(html.indexOf(">What's new</button>"));
    expect(html.indexOf(">What's new</button>")).toBeLessThan(html.indexOf(">Diagnostics</button>"));
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html.indexOf('aria-current="page"')).toBeLessThan(html.indexOf(">What's new</button>"));
    // Non vista: il puntino; già vista: niente.
    expect(html).not.toContain("nav__dot");
    expect(page(null, { unseen: true })).toContain('class="nav nav--active nav--unseen"');
  });

  it("alla prima esecuzione mostra il riassunto, le schede e le note della versione installata", () => {
    const html = page(firstRun, { rows: [claudeCode, missingZCode] });
    // Il riassunto della versione installata, non un conteggio.
    expect(html).toContain(firstRun.summary ?? "§");
    expect(html).not.toContain("since your last update");
    // Le due sezioni con le loro didascalie, e le schede.
    expect(html.indexOf("New integrations")).toBeLessThan(html.indexOf("Claude Code"));
    expect(html.indexOf("New features")).toBeGreaterThan(html.indexOf("Claude Code"));
    expect(html.indexOf("New features")).toBeLessThan(html.indexOf("Pair a phone from the menu bar"));
    expect(html).toContain("Diagnostics you can share");
    // Le correzioni stanno nelle note, non fra le schede.
    expect(count(html, "Clearer message when the phone port is busy")).toBe(1);
    // Le note della versione installata: il numero, quando, e una riga per voce.
    expect(html.indexOf("Release notes")).toBeGreaterThan(html.indexOf("New integrations"));
    expect(html).toContain("Totum 0.1.0");
    expect(html).toContain("installed today");
    // Senza versioni precedenti non c'è nulla da scoprire.
    expect(html).not.toContain("All release notes");
    expect(html).toContain("Nothing turns on by itself. New integrations and features wait here until you choose.");
    // Nessun interruttore: niente si accende da solo.
    expect(html).not.toContain('class="switch"');
    expect(html).not.toContain("Tell me about new integrations");
  });

  it("la data dell'installazione: oggi oppure il giorno", () => {
    expect(page(firstRun, { today: INSTALLED_AT_MS + 9 * 60 * 60 * 1000 })).toContain("installed today");
    // Il giorno dopo, alla mezzanotte passata da un minuto.
    const nextDay = Date.UTC(2026, 11, 20, 0, 0, 1);
    expect(page(firstRun, { today: nextDay })).toContain("installed Dec 19, 2026");
    expect(page(firstRun, { today: nextDay })).not.toContain("installed today");
    // Senza data il numero resta solo.
    expect(page(withoutNotes, { rows: [] })).not.toContain("installed");
  });

  it("le integrazioni hanno tre stati: trovata con «Connect…», collegata, supportata", () => {
    const html = page(firstRun, { rows: [claudeCode, missingZCode] });
    expect(html).toContain("Found on this computer");
    expect(count(html, ">Connect…</button>")).toBe(1);
    expect(html.indexOf(">Connect…</button>")).toBeGreaterThan(html.indexOf("Claude Code"));
    expect(html).toContain("Supported");
    expect(html).toContain("It isn't installed on this computer.");
    // ZCode, non installato, non ha il pulsante: uno in tutto.
    expect(html).not.toContain(">Connected<");

    const connected = page(firstRun, { rows: [connectedClaudeCode, missingZCode] });
    expect(count(connected, ">Connected</span>")).toBe(1);
    expect(connected.indexOf(">Connected</span>")).toBeGreaterThan(connected.indexOf("Claude Code"));
    expect(connected.indexOf(">Connected</span>")).toBeLessThan(connected.indexOf("ZCode"));
    // Collegato Claude Code: niente pulsante per lui, e niente pillola «trovato».
    expect(connected).not.toContain(">Connect…</button>");
    expect(connected).not.toContain("Found on this computer");

    // Prima che le righe siano lette niente pillola né pulsante.
    const unread = page(firstRun, { rows: null });
    expect(unread).not.toContain("Found on this computer");
    expect(unread).not.toContain(">Connect…</button>");
    expect(unread).toContain("Claude Code");
  });

  it("un'integrazione senza agente è una scheda senza stato né pulsante", () => {
    const html = page(afterUpdate, { rows: [claudeCode] });
    expect(html).toContain("OpenCode");
    expect(html).toContain(">O</span>");
    // La scheda di OpenCode: nessuna pillola, nessun pulsante.
    const start = html.indexOf("OpenCode");
    const end = html.indexOf("</article>", start);
    const card = html.slice(start, end);
    expect(card).not.toContain('class="tag');
    expect(card).not.toContain("<button");
    expect(html).not.toContain(">Connect…</button>");
  });

  it("dopo un aggiornamento conta dall'ultima versione vista", () => {
    const html = page(afterUpdate, { rows: [claudeCode] });
    expect(html).toContain("1 new integration, 1 new feature and 2 fixes since your last update.");
    expect(html).toContain("Totum 0.2.0");
    expect(html).toContain("installed Dec 20, 2026");
    // Le versioni precedenti si scoprono soltanto a richiesta.
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain(">All release notes</button>");
    expect(html).not.toContain("Totum 0.1.0");
    expect(html).not.toContain("Totum 0.0.9");
  });

  it("senza note per questa versione la pagina lo dice", () => {
    const html = page(withoutNotes, { rows: [claudeCode] });
    expect(html).toContain("Release notes for this version aren't included.");
    // Niente sezioni né schede: la colonna di sinistra è vuota.
    expect(html).not.toContain('id="whatsnew-integrations"');
    expect(html).not.toContain('id="whatsnew-features"');
    expect(html).not.toContain('class="newCard');
    expect(html).not.toContain("whatsnew__lead");
    // Le versioni precedenti restano.
    expect(html).toContain(">All release notes</button>");
  });

  it("un passo del collegamento che non è riuscito sta sulla scheda, con «Try again»", () => {
    const html = page(firstRun, {
      rows: [claudeCode],
      failure: {
        agent: "claude-code",
        action: "connect",
        error: { kind: "agentNotFound", message: "claude: not found on this computer", step: "plugin" },
      },
    });
    expect(html).toContain('role="alert"');
    expect(html).toContain("This step didn't complete: the Claude Code plugin");
    expect(html).toContain("claude: not found on this computer");
    expect(count(html, ">Try again</button>")).toBe(1);
    expect(html.indexOf('role="alert"')).toBeGreaterThan(html.indexOf("Claude Code"));
    // Uno scollegamento non riuscito sulla pagina Agents non è di questa pagina.
    const other = page(firstRun, {
      rows: [claudeCode],
      failure: {
        agent: "claude-code",
        action: "disconnect",
        error: { kind: "agentNotFound", message: "claude", step: "plugin" },
      },
    });
    expect(other).not.toContain('role="alert"');
    expect(other).not.toContain("Try again");
  });

  it("«Connect…» attende durante un'azione lunga e senza radice di stato", () => {
    const busy = page(firstRun, {
      rows: [claudeCode, missingZCode],
      busy: { agent: "claude-code", action: "connect" },
    });
    expect(busy).toContain('class="button button--small button--primary" disabled="">Connecting…</button>');
    const unset = page(firstRun, {
      rows: [claudeCode, missingZCode],
      view: { state: "error", kind: "stateAbsent", message: "/stato" },
    });
    expect(count(unset, 'class="button button--small button--primary" disabled="">Connect…</button>')).toBe(1);
  });

  it("un errore della pagina va nell'avviso", () => {
    const html = page(firstRun, {
      error: { kind: "internal", message: "the task did not complete" },
    });
    expect(html).toContain("Something went wrong");
    expect(html).toContain("the task did not complete");
  });
});

describe("colonna delle note", () => {
  it("con le versioni precedenti scoperte le elenca dal più recente e offre «Show less»", () => {
    const html = plain(
      renderToString(
        <NotesPanel notes={afterUpdate} expanded today={INSTALLED_AT_MS} locale="en" onToggle={noop} />,
      ),
    );
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain(">Show less</button>");
    expect(html.indexOf("Totum 0.1.0")).toBeLessThan(html.indexOf("Totum 0.0.9"));
    expect(html.indexOf("Totum 0.2.0")).toBeLessThan(html.indexOf("Totum 0.1.0"));
    // Le date dei rilasci, e le voci di ciascuna.
    expect(html).toContain("Dec 19, 2026");
    expect(html).toContain("Dec 1, 2026");
    expect(html).toContain("Start at login after an update");
    // La nota dal bordo tratteggiato resta in fondo.
    expect(html.indexOf("Nothing turns on by itself")).toBeGreaterThan(html.indexOf("Totum 0.0.9"));
  });

  it("senza versioni precedenti non c'è comando", () => {
    const html = plain(
      renderToString(<NotesPanel notes={firstRun} expanded={false} locale="en" onToggle={noop} />),
    );
    expect(html).not.toContain("<button");
    expect(html).toContain("Totum 0.1.0");
  });
});

describe("puntino sulla voce della barra laterale", () => {
  const connections = {
    busy: false,
    error: null,
    controllersError: null,
    onStart: noop,
    onStop: noop,
    onRestart: noop,
    onPair: noop,
    onRevoke: async () => true,
    onSetPermissions: async () => true,
    onRename: async () => true,
    onNavigate: noop,
    onDismissError: noop,
  };

  it("c'è finché la pagina non è vista, in ogni pagina, e sparisce quando è vista", () => {
    const waiting = plain(
      renderToString(<Connections view={stopped} controllers={null} unseen {...connections} />),
    );
    expect(waiting).toContain('class="nav nav--unseen"');
    expect(count(waiting, 'class="nav__dot"')).toBe(1);
    expect(waiting.indexOf('class="nav__dot"')).toBeGreaterThan(waiting.indexOf(">What's new"));
    // Soltanto la voce di What's new lo porta: le altre cinque no.
    expect(count(waiting, "nav--unseen")).toBe(1);
    expect(waiting.match(/class="nav( nav--[a-z]+)*"/g)).toHaveLength(6);

    const seen = plain(
      renderToString(<Connections view={stopped} controllers={null} {...connections} />),
    );
    expect(seen).toContain(">What's new</button>");
    expect(seen).not.toContain("nav__dot");
    expect(seen).not.toContain("nav--unseen");
  });
});

describe("pagina What's new in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = page(firstRun, { rows: [claudeCode, missingZCode] });
    for (const text of [
      ">Novità</h1>",
      ">Novità</button>",
      ">Connessioni</button>",
      "Nuove integrazioni",
      "Nuove funzioni",
      "Trovato su questo computer",
      "Supportato",
      "Non è installato su questo computer.",
      ">Collega…</button>",
      "Note di rilascio",
      "Totum 0.1.0",
      "installato oggi",
      "Niente si accende da solo. Le nuove integrazioni e le nuove funzioni aspettano qui finché non le scegli.",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain(">What's new</h1>");
    expect(html).not.toContain(">Connect…</button>");
    // Il giorno dopo quello dell'installazione: la data, non «oggi».
    const updated = page(afterUpdate, { rows: [claudeCode], today: INSTALLED_AT_MS + 2 * 86_400_000 });
    expect(updated).toContain("1 nuova integrazione, 1 nuova funzione e 2 correzioni dal tuo ultimo aggiornamento.");
    expect(updated).toContain("installato il 20 dic 2026");
    expect(updated).toContain(">Tutte le note di rilascio</button>");
  });
});
