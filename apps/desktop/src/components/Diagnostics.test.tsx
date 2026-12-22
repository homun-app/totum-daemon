import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { running, stopped } from "../daemon/fixtures";
import type { DaemonView } from "../daemon/types";
import {
  diagnostics,
  errorChecks,
  healthyChecks,
  log,
  protectionsChecks,
  records,
  stoppedChecks,
  waitingChecks,
  wontStartChecks,
} from "../diagnostics/fixtures";
import type { DiagnosticsView } from "../diagnostics/types";
import { logDetail } from "../diagnostics/format";
import i18n from "../i18n";
import { plain } from "../testutils";
import {
  Diagnostics,
  HeadlineBox,
  HealthChecks,
  LogTable,
  ReportCard,
  type DiagnosticsProps,
} from "./Diagnostics";

const noop = () => {};

const handlers = {
  daemon: running(),
  diagnostics: diagnostics(waitingChecks),
  checking: false,
  log: log(),
  filter: "all" as const,
  readingLog: false,
  notice: null,
  error: null,
  onNavigate: noop,
  onRunAgain: noop,
  onFilter: noop,
  onCopy: noop,
  onExport: noop,
  onStart: noop,
  onDismissError: noop,
  onDismissNotice: noop,
};

/** La pagina con le letture date. */
function page(overrides: Partial<DiagnosticsProps> = {}) {
  return plain(renderToString(<Diagnostics {...handlers} {...overrides} />));
}

/** Quante volte compare un testo. */
function count(html: string, needle: string): number {
  return html.split(needle).length - 1;
}

/** Il riquadro del problema in evidenza, da solo. */
function box(view: DiagnosticsView, daemon: DaemonView | null = running()) {
  return plain(
    renderToString(
      <HeadlineBox view={view} daemon={daemon} onStart={noop} onAgents={noop} onExport={noop} />,
    ),
  );
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("pagina Diagnostics", () => {
  it("ha il titolo, le due azioni nell'intestazione e la barra laterale con Diagnostics in rilievo", () => {
    const html = page({ diagnostics: diagnostics(healthyChecks) });
    expect(html).toContain(">Diagnostics</h1>");
    expect(html).toContain(">Copy summary</button>");
    expect(html).toContain(">Export report…</button>");
    expect(html.indexOf(">Copy summary</button>")).toBeLessThan(html.indexOf(">Export report…</button>"));
    // Connections, Agents, What's new (DA7c), Diagnostics, Settings.
    expect(html.indexOf(">Connections</button>")).toBeLessThan(html.indexOf(">Agents</button>"));
    expect(html.indexOf(">Agents</button>")).toBeLessThan(html.indexOf(">What's new</button>"));
    expect(html.indexOf(">What's new</button>")).toBeLessThan(html.indexOf(">Diagnostics</button>"));
    expect(html.indexOf(">Diagnostics</button>")).toBeLessThan(html.indexOf(">Settings</button>"));
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html.indexOf('aria-current="page"')).toBeLessThan(html.indexOf(">Diagnostics</button>"));
    expect(html).toContain("Hub running");
  });

  it("prima della prima lettura non inventa controlli né problemi, e attende", () => {
    const html = page({ diagnostics: null, log: null, checking: true });
    expect(html).toContain("Running the checks…");
    expect(html).not.toContain("Health checks");
    expect(html).not.toContain('class="alert ');
    expect(html).toContain('disabled="">Copy summary</button>');
    expect(html).toContain(">Export report…</button>");
    // La tabella e la scheda del report ci sono già, con ciò che si sa.
    expect(html).toContain(">Log</h2>");
    expect(html).toContain("Last unexpected stop");
    expect(html).toContain("None in the retained log.");
  });

  it("i controlli: sei righe col loro segno e la loro frase, e in fondo «Checked HH:MM · Run again»", () => {
    const view = diagnostics(waitingChecks);
    const html = page({ diagnostics: view, checking: true });
    expect(html).toContain(">Health checks</h2>");
    expect(html).toContain("check__mark--ok");
    expect(html).toContain("check__mark--warning");
    expect(html).not.toContain("check__mark--failure");
    expect(html).not.toContain("check__mark--note");
    for (const text of [
      ">Daemon</span>",
      ">Admin channel</span>",
      ">State folder</span>",
      ">Phone channel</span>",
      ">Agents</span>",
      ">Start at login</span>",
      "Running</span>",
      "Same account verified</span>",
      "Owner only</span>",
      "Listening on port 7777</span>",
      "1 of 2 ready · 1 waiting to retry</span>",
      ">On</span>",
    ]) {
      expect(html, text).toContain(text);
    }
    // Nell'ordine della pagina.
    expect(html.indexOf(">Daemon</span>")).toBeLessThan(html.indexOf(">Admin channel</span>"));
    expect(html.indexOf(">Agents</span>")).toBeGreaterThan(html.indexOf(">Phone channel</span>"));
    expect(html.indexOf(">Start at login</span>")).toBeGreaterThan(html.indexOf(">Agents</span>"));
    // L'ora locale, che nella suite è UTC (`scripts/vitest-global-setup.mjs`).
    expect(html).toContain("Checked 16:21 · ");
    expect(html).toContain('class="linkbutton linkbutton--accent linkbutton--inline" disabled="">Run again</button>');
    // Il percorso della cartella di stato non si mostra.
    expect(html).not.toContain("/Users/");
    expect(html).not.toContain("Library/Application Support");
  });

  it("col daemon fermo i controlli dicono cosa non si controlla, e un guasto ha il segno rosso", () => {
    const off = page({ diagnostics: diagnostics(stoppedChecks), daemon: stopped });
    expect(count(off, "check__mark--note")).toBe(4);
    expect(count(off, "check__mark--warning")).toBe(1);
    expect(off).toContain("Not checked: the daemon is off");
    expect(off).toContain("On at the next start · port 7777");
    const broken = page({ diagnostics: diagnostics(errorChecks) });
    expect(count(broken, "check__mark--failure")).toBe(4);
    expect(broken).toContain("Can't be checked · The daemon is not answering");
    expect(broken).toContain("Can't be checked · The state folder cannot be used");
    expect(broken).toContain("Can't be checked · Start at login couldn't be set up");
  });

  it("la scheda del report dice cosa entra e cosa non entra mai, con «Last unexpected stop»", () => {
    const html = page();
    expect(html).toContain(">Export a report</h2>");
    expect(html).toContain(
      "One file to attach to a bug report: versions, the checks above, the latest log codes and the state of each agent.",
    );
    expect(html).toContain("✓");
    expect(html).toContain("Included: versions, states, log codes, counts");
    expect(html).toContain("✕");
    expect(html).toContain("Never included: prompts, transcripts, file paths, keys");
    expect(html.indexOf("Included:")).toBeLessThan(html.indexOf("Never included:"));
    expect(html).toContain(">Last unexpected stop</div>");
    // «Details» è in coda alla frase, nello stesso paragrafo.
    expect(html).toContain(">Details</button>");
    expect(html).toMatch(/safely\. <button type="button" class="linkbutton linkbutton--accent linkbutton--inline">Details<\/button><\/p>/);
    // La data dell'arresto, nell'ora locale della suite (UTC), con la frase
    // della causa.
    expect(html).toContain(
      "Last unexpected stop: Dec 17, 17:02 · The journal could not be written (for example, the disk was full). Totum stopped its agents safely.",
    );
    // Senza arresti lo dice, e non c'è «Details».
    const quiet = plain(
      renderToString(<ReportCard stop={null} onDetails={noop} locale="en-GB" />),
    );
    expect(quiet).toContain("None in the retained log.");
    expect(quiet).not.toContain(">Details</button>");
    expect(quiet).toContain(">Export a report</h2>");
  });
});

describe("problema in evidenza", () => {
  it("con tutto in ordine non c'è", () => {
    const html = box(diagnostics(healthyChecks));
    expect(html).toBe("");
    expect(page({ diagnostics: diagnostics(healthyChecks) })).not.toContain('class="alert ');
  });

  it("daemon fermo: lo dice, e offre «Start daemon»", () => {
    const html = box(diagnostics(stoppedChecks), stopped);
    expect(html).toContain('class="alert alert--warning" role="status"');
    expect(html).toContain("The daemon is not running");
    expect(html).toContain("Your phones can't reach this computer until it's running.");
    expect(html).toContain(">Start daemon</button>");
    expect(html).toContain('class="button button--small button--primary">Start daemon</button>');
    expect(html).not.toContain("Export report…");
    // Se il daemon nel frattempo risponde, l'avvio non ha più senso.
    const back = box(diagnostics(stoppedChecks), running());
    expect(back).toContain("The daemon is not running");
    expect(back).not.toContain(">Start daemon</button>");
  });

  it("daemon che non parte: il motivo, «Try again» e «Export report…»", () => {
    const html = box(diagnostics(wontStartChecks), stopped);
    expect(html).toContain('class="alert alert--error" role="alert"');
    expect(html).toContain("The daemon didn't start");
    expect(html).toContain(
      "The last attempt failed: The daemon exited before it was ready. Try again, or export a report to attach to the problem.",
    );
    expect(html).toContain(">Try again</button>");
    expect(html).toContain(">Export report…</button>");
    expect(html).not.toContain(">Start daemon</button>");
    // Nella pagina il report si esporta dall'intestazione e dal riquadro.
    expect(count(page({ diagnostics: diagnostics(wontStartChecks), daemon: stopped }), ">Export report…</button>")).toBe(2);
  });

  it("daemon che non si può leggere: lo dice e offre il report, nient'altro", () => {
    const html = box(diagnostics(errorChecks), null);
    expect(html).toContain('class="alert alert--error" role="alert"');
    expect(html).toContain("Totum can't read the daemon's state");
    expect(html).toContain(
      "The daemon is not answering. If it goes on, export a report to attach to the problem.",
    );
    expect(html).toContain(">Export report…</button>");
    expect(html).not.toContain(">Try again</button>");
    expect(html).not.toContain(">Start daemon</button>");
  });

  it("agente in attesa: lo dice, con il plurale, e offre «Open Agents»", () => {
    const html = box(diagnostics(waitingChecks));
    expect(html).toContain('class="alert alert--warning" role="status"');
    expect(html).toContain("An agent keeps failing to start");
    expect(html).toContain(
      "1 agent is waiting to retry. Totum tries again on its own; see which one and what it needs.",
    );
    expect(html).toContain(">Open Agents</button>");
    expect(html).not.toContain(">Start daemon</button>");
    expect(html).not.toContain(">Export report…</button>");
    const two = box({
      ...diagnostics(waitingChecks),
      headline: { problem: "agentBackoff", retrying: 2 },
    });
    expect(two).toContain(
      "2 agents are waiting to retry. Totum tries again on its own; see which ones and what they need.",
    );
  });

  it("protezioni sbagliate: soltanto la spiegazione, la correzione è dell'utente", () => {
    const html = box(diagnostics(protectionsChecks), stopped);
    expect(html).toContain('class="alert alert--error" role="alert"');
    expect(html).toContain("The state folder's permissions are wrong");
    expect(html).toContain(
      "Totum needs its state folder open to your account only. Fix the folder's permissions yourself: Totum won't change them for you.",
    );
    expect(html).not.toContain("alert__actions");
    for (const absent of ["Start daemon", "Try again", "Open Agents", "Export report…"]) {
      expect(html, absent).not.toContain(absent);
    }
  });
});

describe("tabella del log", () => {
  /** L'inizio della riga di un record: l'ora — locale, cioè UTC nella suite
   * (`scripts/vitest-global-setup.mjs`) —, il livello e il codice. */
  function row(record: (typeof records)[number], time: string): string {
    return `<td class="table__mono table__note">${time}</td><td class="log__level log__level--${
      record.level === "error" ? "error" : record.level === "warn" ? "warn" : "info"
    }">${record.level}</td><td class="table__mono">${record.code}</td>`;
  }

  it("sta sotto i controlli, col titolo e i tre filtri, e All è scelto", () => {
    const html = page();
    expect(html.indexOf(">Log</h2>")).toBeGreaterThan(html.indexOf(">Export a report</h2>"));
    expect(html.indexOf(">Log</h2>")).toBeGreaterThan(html.indexOf("Health checks"));
    expect(html).toContain('role="radiogroup" aria-label="Level"');
    expect(html).toContain(">All</span>");
    expect(html).toContain(">Warnings</span>");
    expect(html).toContain(">Errors</span>");
    expect(html).toContain(">Time</th>");
    expect(html).toContain(">Level</th>");
    expect(html).toContain(">Code</th>");
    expect(html).toContain(">Detail</th>");
    expect(html.match(/checked="" value="all"/g)).toHaveLength(1);
    expect(html).not.toContain('checked="" value="warnings"');
    // Il filtro scelto è quello che l'utente ha premuto.
    const warnings = page({ filter: "warnings" });
    expect(warnings).toContain('checked="" value="warnings"');
    expect(warnings).not.toContain('checked="" value="all"');
  });

  it("mostra i record dal più recente, con l'ora locale, il livello, il codice com'è e gli identificativi", () => {
    const html = page();
    // I record arrivano dal più vecchio: in tabella si legge dal più recente.
    expect(html.indexOf(row(records[4]!, "16:20:42"))).toBeLessThan(html.indexOf(row(records[3]!, "16:20:41")));
    expect(html.indexOf(row(records[3]!, "16:20:41"))).toBeLessThan(html.indexOf(row(records[2]!, "16:17:30")));
    expect(html.indexOf(row(records[2]!, "16:17:30"))).toBeLessThan(html.indexOf(row(records[1]!, "16:02:11")));
    expect(html.indexOf(row(records[1]!, "16:02:11"))).toBeLessThan(html.indexOf(row(records[0]!, "15:47:09")));
    // Il codice non si traduce.
    expect(html).toContain(">channel.bind_failed</td>");
    expect(html).toContain(">adapter.backoff</td>");
    expect(html).toContain(">daemon.started</td>");
    // Un identificativo lungo si abbrevia; uno corto resta com'è.
    expect(html).toContain(">controller=0123…cdef</td>");
    expect(html).toContain(">controller=1f2e…7988</td>");
    expect(html).toContain(">adapter=zcode</td>");
    // Gli identificativi stanno nel carattere di sempre, nel colore delle note.
    expect(html).toContain(`<td class="log__detail">${logDetail(records[0]!)}</td>`);
    expect(html).toContain("log__level--error");
    expect(html).toContain("log__level--warn");
    expect(html).toContain("log__level--info");
    // Un record senza identificativi ha il trattino.
    expect(count(html, ">—</td>")).toBe(2);
    // La riga più recente è l'ultima arrivata: le sue ore sono locali (UTC).
    expect(html).toContain("16:20:42");
  });

  it("dice quando il log non si può leggere, quando è vuoto e quando è accorciato", () => {
    const unavailable = page({
      log: { available: false, records: [], truncated: false, fromDaemon: false },
    });
    expect(unavailable).toContain("The log can't be read right now.");
    expect(unavailable).not.toContain("No records in the log yet.");
    const empty = page({ log: { available: true, records: [], truncated: false, fromDaemon: true } });
    expect(empty).toContain("No records in the log yet.");
    expect(empty).not.toContain("The log can't be read right now.");
    const truncated = page({ log: log({ truncated: true }) });
    expect(truncated).toContain("Showing the latest 5 records; the log holds more.");
    expect(page({ log: log() })).not.toContain("the log holds more");
    // Una lettura in corso spegne i filtri.
    const busy = page({ readingLog: true });
    expect(busy).toContain('disabled="" name="log-level" checked="" value="all"');
    expect(count(busy, 'class="segment__input" disabled=""')).toBe(3);
    expect(count(page({ log: log() }), 'class="segment__input" disabled=""')).toBe(0);
  });

  it("un filtro da solo, e prima della lettura", () => {
    const table = plain(
      renderToString(
        <LogTable log={log({ records: records.slice(0, 1) })} filter="errors" busy={false} onFilter={noop} locale="en-GB" />,
      ),
    );
    expect(table).toContain(">pairing.confirmed</td>");
    expect(table).toContain('checked="" value="errors"');
    const waiting = plain(
      renderToString(<LogTable log={null} filter="all" busy={false} onFilter={noop} locale="en-GB" />),
    );
    expect(waiting).toContain(">—</td>");
    expect(waiting).not.toContain("No records in the log yet.");
  });
});

describe("esiti e errori", () => {
  it("dopo «Copy summary» e dopo l'esportazione lo dice, e si può chiudere", () => {
    const copied = page({ notice: "copied" });
    expect(copied).toContain("Summary copied");
    expect(copied).toContain("Paste it where you report the problem.");
    expect(copied).toContain('role="status"');
    const saved = page({ notice: "reportSaved" });
    expect(saved).toContain("Report saved");
    expect(saved).toContain("It's where you chose to save it.");
    expect(saved).not.toContain("Summary copied");
    expect(saved.match(/class="notice notice--success" role="status"/g)).toHaveLength(1);
  });

  it("l'errore di un'azione sta nell'avviso di sempre, con l'etichetta e il dettaglio", () => {
    const html = page({ error: { kind: "logUnavailable", message: "" } });
    expect(html).toContain("The daemon log can't be read");
    expect(html).toContain('role="alert"');
    expect(html).toContain('aria-label="Dismiss"');
    // Con l'errore il riquadro del problema resta quello dei controlli.
    expect(html).toContain("An agent keeps failing to start");
  });

  it("i controlli da soli scrivono l'ora nella lingua data", () => {
    const view = diagnostics(healthyChecks);
    const html = plain(renderToString(<HealthChecks checks={view.checks} checkedAtMs={view.checkedAtMs} checking={false} onRunAgain={noop} locale="en-GB" />));
    expect(html).toContain("Checked 16:21");
    expect(html).toContain('class="linkbutton linkbutton--accent linkbutton--inline">Run again</button>');
  });
});

describe("pagina Diagnostics in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = page({ diagnostics: diagnostics(wontStartChecks), daemon: stopped });
    for (const text of [
      ">Diagnostica</h1>",
      ">Copia il riassunto</button>",
      ">Esporta il report…</button>",
      ">Connessioni</button>",
      ">Agenti</button>",
      ">Diagnostica</button>",
      ">Impostazioni</button>",
      "Controlli",
      "Canale amministrativo",
      "Cartella di stato",
      "Solo il proprietario",
      "Acceso al prossimo avvio · porta 7777",
      "Avvio all'accesso",
      "Il daemon non è partito",
      "L'ultimo tentativo è fallito: Il daemon è terminato prima di essere pronto. Riprova, oppure esporta un report da allegare al problema.",
      ">Riprova</button>",
      "Esporta un report",
      "Inclusi: versioni, stati, codici del log, conteggi",
      "Mai inclusi: prompt, trascritti, percorsi di file, chiavi",
      "Ultimo arresto inatteso",
      "Il journal non si è potuto scrivere",
      ">Dettagli</button>",
      ">Tutti</span>",
      ">Avvisi</span>",
      ">Errori</span>",
      ">Ora</th>",
      ">Livello</th>",
      ">Codice</th>",
      ">Dettaglio</th>",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain(">Settings</button>");
    expect(html).not.toContain("Health checks");
  });
});

describe("identificativo di build (AD-072)", () => {
  const view = diagnostics(healthyChecks);

  it("il controllo del daemon porta l'identificativo quando il daemon lo dichiara", () => {
    const html = plain(
      renderToString(
        <HealthChecks checks={view.checks} checkedAtMs={view.checkedAtMs} checking={false} onRunAgain={noop} build="e3b0c442" locale="en-GB" />,
      ),
    );
    expect(html).toContain("build e3b0c442");
    // Sta accanto al controllo del daemon, non in altri.
    expect(html.match(/build e3b0c442/g)).toHaveLength(1);
    // Senza identificativo — un daemon più vecchio — non se ne inventa uno.
    const bare = plain(
      renderToString(<HealthChecks checks={view.checks} checkedAtMs={view.checkedAtMs} checking={false} onRunAgain={noop} locale="en-GB" />),
    );
    expect(bare).not.toContain("build ");
  });
});
