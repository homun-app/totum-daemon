import { afterEach, describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import i18n from "../i18n";
import {
  CHECKS,
  LOG_FILTERS,
  adapterName,
  causeKey,
  checkName,
  checkTexts,
  formatClock,
  formatStopDate,
  formatTime,
  headlineActions,
  headlineOffersExport,
  headlineText,
  headlineTone,
  logDetail,
  logTone,
  reportFileName,
  shortId,
  stopText,
  summaryText,
  token,
} from "./format";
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
} from "./fixtures";
import type { Checks, DiagnosticsView } from "./types";

const t = i18n.t as unknown as TFunction;

/** L'ora locale con le stesse opzioni della pagina: nelle prove non si
 * fissa il fuso, si confronta con ciò che il sistema scrive. */
function local(milliseconds: number, options: Intl.DateTimeFormatOptions): string {
  return new Intl.DateTimeFormat("en-GB", { hourCycle: "h23", ...options }).format(
    new Date(milliseconds),
  );
}

const CHECKED = Date.UTC(2026, 11, 18, 16, 21);
const STOP = new Date(2026, 11, 17, 18, 2).getTime();
const NOW = new Date(2026, 11, 18, 19, 0).getTime();

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("testi dei controlli", () => {
  it("sei controlli, nell'ordine della pagina, con i loro nomi", () => {
    expect([...CHECKS]).toEqual(["daemon", "adminChannel", "stateFolder", "phoneChannel", "agents", "login"]);
    expect(CHECKS.map((name) => checkName(name, t))).toEqual([
      "Daemon",
      "Admin channel",
      "State folder",
      "Phone channel",
      "Agents",
      "Start at login",
    ]);
    expect([...LOG_FILTERS]).toEqual(["all", "warnings", "errors"]);
  });

  it("un daemon in ordine dice ciò che è, senza inventare", () => {
    expect(Object.values(checkTexts(healthyChecks, t))).toEqual([
      "Running",
      "Same account verified",
      "Owner only",
      "Listening on port 7777",
      "2 of 2 ready",
      "On",
    ]);
  });

  it("un agente che aspetta si conta, e si dice quanti sono", () => {
    expect(checkTexts(waitingChecks, t).agents).toBe("1 of 2 ready · 1 waiting to retry");
    const two: Checks = {
      ...waitingChecks,
      agents: { status: "warning", detail: { state: "count", ready: 0, total: 3, retrying: 2 } },
    };
    expect(checkTexts(two, t).agents).toBe("0 of 3 ready · 2 waiting to retry");
    // Nessun adapter, o il daemon fermo: due cose diverse.
    expect(
      checkTexts({ ...healthyChecks, agents: { status: "note", detail: { state: "none" } } }, t).agents,
    ).toBe("No agents");
    expect(checkTexts(stoppedChecks, t).agents).toBe("Not checked: the daemon is off");
  });

  it("col daemon fermo ciò che dipende da lui non si controlla, e il canale vale dal prossimo avvio", () => {
    expect(Object.values(checkTexts(stoppedChecks, t))).toEqual([
      "Stopped",
      "Not checked: the daemon is off",
      "Owner only",
      "On at the next start · port 7777",
      "Not checked: the daemon is off",
      "Off",
    ]);
  });

  it("ciò che non si è potuto leggere dice la categoria dell'errore, mai il messaggio", () => {
    expect(checkTexts(wontStartChecks, t).daemon).toBe(
      "Didn't start · The daemon exited before it was ready",
    );
    expect(checkTexts(protectionsChecks, t).stateFolder).toBe(
      "Permissions are not what Totum requires",
    );
    expect(Object.values(checkTexts(errorChecks, t))).toEqual([
      "Can't be checked · The daemon is not answering",
      "Can't be checked · The daemon is not answering",
      "Can't be checked · The state folder cannot be used",
      "Off",
      "Not checked: the daemon is off",
      "Can't be checked · Start at login couldn't be set up",
    ]);
  });

  it("ogni dettaglio ha la sua frase, in inglese e in italiano", async () => {
    const every: Checks = {
      daemon: { status: "note", detail: { state: "notSetUp" } },
      adminChannel: { status: "note", detail: { state: "unsupported" } },
      stateFolder: { status: "note", detail: { state: "notSetUp" } },
      phoneChannel: { status: "note", detail: { state: "notReported" } },
      agents: { status: "note", detail: { state: "none" } },
      login: { status: "note", detail: { state: "unavailable", reason: "notInBundle" } },
    };
    expect(Object.values(checkTexts(every, t))).toEqual([
      "Not set up yet",
      "Not supported on this system",
      "Not set up yet",
      "Not reported",
      "No agents",
      "Not available here",
    ]);
    expect(
      checkTexts({ ...every, login: { status: "warning", detail: { state: "requiresApproval" } } }, t)
        .login,
    ).toBe("Turned off in System Settings › Login Items");
    expect(
      checkTexts({ ...every, login: { status: "warning", detail: { state: "partial" } } }, t).login,
    ).toBe("Only partly set up");
    expect(
      checkTexts(
        { ...every, adminChannel: { status: "failure", detail: { state: "foreignAccount" } } },
        t,
      ).adminChannel,
    ).toBe("Another account's daemon answers here");
    await i18n.changeLanguage("it");
    expect(Object.values(checkTexts(healthyChecks, t))).toEqual([
      "In esecuzione",
      "Stesso account verificato",
      "Solo il proprietario",
      "In ascolto sulla porta 7777",
      "2 di 2 pronti",
      "Acceso",
    ]);
    expect(checkTexts(waitingChecks, t).agents).toBe("1 di 2 pronti · 1 in attesa di un nuovo tentativo");
    expect(checkTexts(stoppedChecks, t).phoneChannel).toBe("Acceso al prossimo avvio · porta 7777");
    expect(checkTexts(protectionsChecks, t).stateFolder).toBe("I permessi non sono quelli che Totum richiede");
  });
});

describe("problema in evidenza", () => {
  it("è il più grave, col suo colore, le sue azioni e la sua frase", () => {
    const stopped = diagnostics(stoppedChecks);
    expect(stopped.headline).toEqual({ problem: "daemonStopped" });
    expect(headlineTone(stopped.headline)).toBe("warning");
    expect(headlineActions(stopped.headline)).toEqual(["start"]);
    expect(headlineOffersExport(stopped.headline)).toBe(false);
    expect(headlineText(stopped.headline, t)).toEqual({
      title: "The daemon is not running",
      body: "Your phones can't reach this computer until it's running.",
    });

    const wont = diagnostics(wontStartChecks);
    expect(wont.headline).toEqual({ problem: "daemonWontStart", kind: "exitedBeforeReady" });
    expect(headlineTone(wont.headline)).toBe("error");
    expect(headlineActions(wont.headline)).toEqual(["start"]);
    expect(headlineOffersExport(wont.headline)).toBe(true);
    expect(headlineText(wont.headline, t)).toEqual({
      title: "The daemon didn't start",
      body: "The last attempt failed: The daemon exited before it was ready. Try again, or export a report to attach to the problem.",
    });

    const error = diagnostics(errorChecks);
    expect(headlineActions(error.headline)).toEqual([]);
    expect(headlineOffersExport(error.headline)).toBe(true);
    expect(headlineText(error.headline, t)?.body).toBe(
      "The daemon is not answering. If it goes on, export a report to attach to the problem.",
    );

    const waiting = diagnostics(waitingChecks);
    expect(waiting.headline).toEqual({ problem: "agentBackoff", retrying: 1 });
    expect(headlineTone(waiting.headline)).toBe("warning");
    expect(headlineActions(waiting.headline)).toEqual(["agents"]);
    expect(headlineText(waiting.headline, t)).toEqual({
      title: "An agent keeps failing to start",
      body: "1 agent is waiting to retry. Totum tries again on its own; see which one and what it needs.",
    });
    expect(
      headlineText({ problem: "agentBackoff", retrying: 2 }, t)?.body,
    ).toBe("2 agents are waiting to retry. Totum tries again on its own; see which ones and what they need.");

    const protections = diagnostics(protectionsChecks);
    expect(protections.headline).toEqual({ problem: "stateProtections" });
    expect(headlineTone(protections.headline)).toBe("error");
    // Soltanto spiegazione: la correzione è dell'utente.
    expect(headlineActions(protections.headline)).toEqual([]);
    expect(headlineOffersExport(protections.headline)).toBe(false);
    expect(headlineText(protections.headline, t)?.body).toBe(
      "Totum needs its state folder open to your account only. Check it with totum doctor from the terminal; Totum won't change the permissions for you.",
    );

    const healthy = diagnostics(healthyChecks);
    expect(healthy.headline).toEqual({ problem: "none" });
    expect(headlineTone(healthy.headline)).toBeNull();
    expect(headlineText(healthy.headline, t)).toBeNull();
  });
});

describe("tabella del log", () => {
  it("gli identificativi sono tutto il dettaglio, `nome=valore`, e i lunghi si abbreviano", () => {
    expect(logDetail(records[4]!)).toBe("");
    expect(logDetail(records[3]!)).toBe("");
    expect(logDetail(records[2]!)).toBe("adapter=zcode");
    expect(logDetail(records[1]!)).toBe("controller=1f2e…7988");
    expect(logDetail(records[0]!)).toBe("controller=0123…cdef");
    expect(
      logDetail({
        timestampMs: 0,
        level: "warn",
        code: "adapter.backoff",
        adapter: "claude-code",
        session: "sess-1",
        project: "proj-9",
        request: "req-1",
        controller: "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
      }),
    ).toBe("adapter=claude-code · controller=1f2e…7988 · session=sess-1 · request=req-1 · project=proj-9");
    expect(shortId("claude-code")).toBe("claude-code");
    expect(shortId("1f2e3d4c5b6a7988")).toBe("1f2e…7988");
    expect(shortId("123456789")).toBe("123456789");
  });

  it("il livello ha il suo colore e il codice resta com'è", () => {
    expect(logTone("error")).toBe("error");
    expect(logTone("warn")).toBe("warn");
    expect(logTone("info")).toBe("info");
    expect(logTone("debug")).toBe("info");
    expect(records.map((record) => record.code)).toContain("channel.bind_failed");
    expect(log().records).toHaveLength(5);
  });

  it("l'ora è locale, come la scrive il sistema", () => {
    const at = records[3]!.timestampMs;
    expect(formatTime(at, "en-GB")).toBe(local(at, { hour: "2-digit", minute: "2-digit", second: "2-digit" }));
    expect(formatTime(at, "en-GB")).toMatch(/^\d{2}:\d{2}:\d{2}$/);
    expect(formatClock(CHECKED, "en-GB")).toBe(local(CHECKED, { hour: "2-digit", minute: "2-digit" }));
    expect(formatClock(CHECKED, "en-GB")).toMatch(/^\d{2}:\d{2}$/);
    // La data di un arresto: giorno, mese e ora; l'anno soltanto se non è
    // quello corrente.
    expect(formatStopDate(STOP, "en-US", NOW)).toBe("Dec 17, 18:02");
    expect(formatStopDate(STOP, "en-US", new Date(2027, 0, 1).getTime())).toBe("Dec 17, 2026, 18:02");
    expect(formatStopDate(STOP, "it-IT", NOW)).toMatch(/17 dic(embre)?,? 18:02/);
  });

  it("l'arresto inatteso ha una frase per causa, e una riga senza", () => {
    expect(causeKey(null)).toBe("unknown");
    expect(causeKey("fatal")).toBe("fatal");
    expect(stopText(null, t, "en-US", NOW)).toBe("None in the retained log.");
    expect(stopText({ atMs: STOP, cause: "journal" }, t, "en-US", NOW)).toBe(
      "Last unexpected stop: Dec 17, 18:02 · The journal could not be written (for example, the disk was full). Totum stopped its agents safely.",
    );
    expect(stopText({ atMs: STOP, cause: "fatal" }, t, "en-US", NOW)).toContain(
      "Dec 17, 18:02 · An internal error stopped the daemon.",
    );
    expect(stopText({ atMs: STOP, cause: "channelBind" }, t, "en-US", NOW)).toContain(
      "Dec 17, 18:02 · The phone channel's port was already in use, so the daemon could not start.",
    );
    expect(stopText({ atMs: STOP, cause: null }, t, "en-US", NOW)).toContain(
      "Dec 17, 18:02 · The daemon stopped without leaving a reason: a crash, a forced quit or a power loss.",
    );
  });

  it("il nome del report è quello dell'applicazione con la data locale", () => {
    expect(reportFileName(new Date(2026, 11, 18, 23, 59))).toBe("totum-report-2026-12-18.json");
    expect(reportFileName(new Date(2026, 0, 5))).toBe("totum-report-2026-01-05.json");
    expect(reportFileName()).toMatch(/^totum-report-\d{4}-\d{2}-\d{2}\.json$/);
  });
});

describe("«Copy summary»", () => {
  it("è un testo semplice con versioni, sistema, ogni controllo e ogni agente", () => {
    expect(summaryText(diagnostics(waitingChecks), t, "en-US")).toBe(
      [
        "Totum diagnostics",
        "Totum desktop 0.1.0 · daemon 0.1.0 · macos aarch64",
        "Daemon: Running",
        "Admin channel: Same account verified",
        "State folder: Owner only",
        "Phone channel: Listening on port 7777",
        "Agents: 1 of 2 ready · 1 waiting to retry",
        "Start at login: On",
        "Agents: claude-code Ready, zcode Retrying (3 failures in a row)",
        "Last unexpected stop: Dec 17, 18:02 · The journal could not be written (for example, the disk was full). Totum stopped its agents safely.",
      ].join("\n"),
    );
    // Col daemon fermo la versione manca e lo dice; senza adapter, lo dice.
    const stopped = summaryText(
      diagnostics(stoppedChecks, { unexpectedStop: null }),
      t,
      "en-US",
    );
    expect(stopped).toContain("daemon not running · macos aarch64");
    expect(stopped).toContain("Agents: none");
    expect(stopped).toContain("Last unexpected stop: none in the retained log");
    expect(stopped.endsWith("Last unexpected stop: none in the retained log")).toBe(true);
  });

  it("non contiene mai percorsi, nomi, impronte né identificativi: prova con valori sentinella", () => {
    const sentinel = diagnostics(waitingChecks, {
      // Una versione e due nomi che non sono ciò che dovrebbero essere.
      daemonVersion: "/Users/SENTINELPATH/Library/Application Support/Totum",
      appVersion: "Fabio SENTINELUSER\n",
      adapters: [
        { name: "SENTINELPHONE's iPhone", state: "ready", consecutiveFailures: 0 },
        { name: "SENTINELFINGERPRINT-SENTINELSESSION", state: "backoff", consecutiveFailures: 3 },
        { name: "zcode", state: "backoff", consecutiveFailures: 2 },
      ],
    });
    const text = summaryText(sentinel, t, "en-US");
    for (const forbidden of [
      "SENTINELPATH",
      "/Users/",
      "SENTINELUSER",
      "Fabio",
      "SENTINELPHONE",
      "SENTINELFINGERPRINT",
      "SENTINELSESSION",
    ]) {
      expect(text, forbidden).not.toContain(forbidden);
    }
    expect(text).toContain("Totum desktop unknown · daemon unknown · macos aarch64");
    expect(text).toContain(
      "Agents: unknown Ready, unknown Retrying (3 failures in a row), zcode Retrying (2 failures in a row)",
    );
    // Un gettone è tale soltanto nella sua forma: un percorso mai, anche se
    // comincia con una lettera.
    expect(token("0.1.0", 32)).toBe("0.1.0");
    expect(token("1.2.3-beta+build.5", 32)).toBe("1.2.3-beta+build.5");
    for (const refused of ["", "/Users/fabio", "Fabio", "0.1.0\n", "0.1 0", " 0.1.0", "-1"]) {
      expect(token(refused, 32), refused).toBeNull();
    }
    expect(token("1.2.3", 3)).toBeNull();
    expect(adapterName("claude-code")).toBe("claude-code");
    for (const refused of ["/Users/fabio", "Claude Code", "", "1st", "x/y", "Name\n"]) {
      expect(adapterName(refused), refused).toBe("unknown");
    }
    expect(adapterName("a".repeat(65))).toBe("unknown");
  });

  it("in italiano", async () => {
    await i18n.changeLanguage("it");
    const text = summaryText(diagnostics(healthyChecks), t, "it-IT");
    expect(text.split("\n")).toEqual([
      "Diagnostica di Totum",
      "Totum desktop 0.1.0 · daemon 0.1.0 · macos aarch64",
      "Daemon: In esecuzione",
      "Canale amministrativo: Stesso account verificato",
      "Cartella di stato: Solo il proprietario",
      "Canale del telefono: In ascolto sulla porta 7777",
      "Agenti: 2 di 2 pronti",
      "Avvio all'accesso: Acceso",
      "Agenti: claude-code Pronto, zcode Pronto",
      "Ultimo arresto inatteso: 17 dic, 18:02 · Il journal non si è potuto scrivere (per esempio col disco pieno). Totum ha fermato gli agenti in sicurezza.",
    ]);
  });
});

describe("fixture", () => {
  it("la vista della pagina non porta identità, errori in testo né telefoni", () => {
    const view: DiagnosticsView = diagnostics(errorChecks);
    expect(JSON.stringify(view)).not.toContain("fingerprint");
    expect(Object.keys(view)).toEqual([
      "checkedAtMs",
      "appVersion",
      "daemonVersion",
      "system",
      "checks",
      "headline",
      "adapters",
      "logAvailable",
      "unexpectedStop",
    ]);
    expect(log({ truncated: true }).truncated).toBe(true);
    expect(log({ available: false, records: [] }).records).toEqual([]);
  });
});
