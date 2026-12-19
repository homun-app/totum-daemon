import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import {
  claudeCode,
  connectedClaudeCode,
  connectedZCode,
  currentHook,
  missingClaudeCode,
  runningWith,
  staleHook,
  unavailable,
  unsupported,
  zcode,
} from "../agents/fixtures";
import type { AgentRow } from "../agents/types";
import i18n from "../i18n";
import { plain } from "../testutils";
import { AgentDialog, AgentPanel, ExactChanges } from "./AgentDialog";
import { Agents, type AgentsProps } from "./Agents";

const noop = () => {};

const handlers = {
  view: null,
  scanning: false,
  busy: null,
  daemonBusy: false,
  error: null,
  failure: null,
  onConnect: noop,
  onDisconnect: noop,
  onRetry: noop,
  onDismissFailure: noop,
  onStart: noop,
  onRescan: noop,
  onNavigate: noop,
  onDiagnostics: noop,
  onDismissError: noop,
};

/** La pagina con le righe date. */
function page(rows: AgentsProps["rows"], overrides: Partial<AgentsProps> = {}) {
  return plain(renderToString(<Agents rows={rows} {...handlers} {...overrides} />));
}

/** Il foglio di conferma. */
function sheet(row: AgentRow, action: "connect" | "disconnect", running = true, busy = false) {
  return plain(
    renderToString(
      <AgentDialog row={row} action={action} running={running} busy={busy} onConfirm={noop} onCancel={noop} />,
    ),
  );
}

/** Il pannello di conferma, accanto all'elenco (revisione grafica). */
function panel(row: AgentRow, action: "connect" | "disconnect", running = true, busy = false) {
  return plain(
    renderToString(
      <AgentPanel row={row} action={action} running={running} busy={busy} onConfirm={noop} onCancel={noop} />,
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

describe("pagina Agents", () => {
  it("prima della lettura non mostra né righe né stati, e la barra laterale ha sei pagine", () => {
    const html = page(null);
    expect(html).toContain(">Agents</h1>");
    expect(html).toContain(
      "Totum connects to each agent through the agent's own extension system. Disconnecting removes what Totum added.",
    );
    expect(html).toContain("On this computer");
    expect(html).toContain("Looking for the agents on this computer…");
    expect(html).not.toContain("Claude Code");
    expect(html).not.toContain("Connected");
    expect(html).not.toContain(">Connect…</button>");
    // Le righe della bozza: Codex e Gemini CLI non ci sono, perché Totum non
    // sa collegarli.
    expect(html).not.toContain("Codex");
    expect(html).not.toContain("Gemini");
    // La barra laterale: Connections, Agents, Projects (N6), What's new (DA7c),
    // Diagnostics e Settings, con Agents in rilievo.
    expect(html.indexOf(">Connections</button>")).toBeLessThan(html.indexOf(">Agents</button>"));
    expect(html.indexOf(">Agents</button>")).toBeLessThan(html.indexOf(">Projects</button>"));
    expect(html.indexOf(">Projects</button>")).toBeLessThan(html.indexOf(">What's new</button>"));
    expect(html.indexOf(">What's new</button>")).toBeLessThan(html.indexOf(">Diagnostics</button>"));
    expect(html.indexOf(">Diagnostics</button>")).toBeLessThan(html.indexOf(">Settings</button>"));
    expect(html).toMatch(/class="nav nav--active" aria-current="page">/);
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html.indexOf('aria-current="page"')).toBeLessThan(html.indexOf(">Agents</button>"));
    expect(html).toContain('aria-label="Pages"');
    // In fondo, la riga con «Rescan».
    expect(html).toContain("Looking for another tool? New integrations appear in What's new.");
    expect(html).toContain(">Rescan</button>");
    expect(html.indexOf(">Rescan</button>")).toBeGreaterThan(html.indexOf("On this computer"));
  });

  it("le righe dicono non trovato, non disponibile e non supportato, senza offrire azioni", () => {
    const html = page([
      missingClaudeCode,
      unavailable,
      unsupported("claude-code", "notOnWindows"),
      unsupported("zcode", "notOnSystem"),
    ]);
    expect(html).toContain("Not found");
    expect(html).toContain("Not installed on this computer");
    expect(html).toContain("Not available in this build");
    expect(html).toContain("This build of Totum doesn't include its connector.");
    expect(html).toContain("Not supported on Windows yet");
    expect(html).toContain("Its connector runs on macOS and Linux only.");
    expect(html).toContain("Not supported on this system yet");
    expect(html).toContain("Its connector runs on macOS only.");
    // Niente da collegare né da scollegare, e nessun percorso.
    expect(html).not.toContain(">Connect…</button>");
    expect(html).not.toContain(">Disconnect</button>");
    expect(html).not.toContain("/opt/homebrew/bin/claude");
  });

  it("uno strumento trovato e non collegato si collega, e la riga dice dove è", () => {
    const html = page([claudeCode, zcode]);
    expect(html).toContain("Claude Code");
    expect(html).toContain("ZCode");
    expect(count(html, "Installed, not connected</span>")).toBe(2);
    expect(count(html, "Found on this computer. Totum can't see its sessions yet.</div>")).toBe(2);
    expect(html).toContain("/opt/homebrew/bin/claude");
    expect(html).toContain("/Applications/ZCode.app");
    expect(count(html, ">Connect…</button>")).toBe(2);
    expect(html).not.toContain(">Disconnect</button>");
    expect(count(html, "agentRow--connectable")).toBe(2);
    // Senza vista del daemon niente riga sul daemon.
    expect(html).not.toContain("The daemon is not running.");
    expect(html).not.toContain(">Start daemon</button>");
    // Senza radice di stato non c'è dove scrivere la voce: il daemon va
    // avviato una volta, e niente si installa prima.
    const unset = page([claudeCode, zcode], {
      view: { state: "error", kind: "stateAbsent", message: "/stato" },
    });
    expect(
      count(unset, 'class="button button--small button--primary" disabled="">Connect…</button>'),
    ).toBe(2);
    expect(count(unset, ">Start daemon</button>")).toBe(1);
  });

  it("collegato mostra «Disconnect», e lo stato dell'adapter viene dal daemon", () => {
    const stopped = page([connectedClaudeCode, connectedZCode], { view: { state: "stopped" } });
    expect(count(stopped, "Connected</span>")).toBe(2);
    // Con il daemon fermo dell'adapter si sa soltanto che è abilitato.
    expect(count(stopped, ">Adapter enabled in Totum</div>")).toBe(2);
    expect(count(stopped, ">Disconnect</button>")).toBe(2);
    expect(stopped).not.toContain(">Connect…</button>");
    expect(stopped).not.toContain("Adapter ready in Totum");
    // Il daemon fermo: la riga con «Start daemon».
    expect(stopped).toContain("The daemon is not running.");
    expect(count(stopped, ">Start daemon</button>")).toBe(1);

    const ready = page([connectedClaudeCode, connectedZCode], {
      view: runningWith({ claudeCode: "ready", zcode: ["backoff", 3] }),
    });
    expect(count(ready, ">Adapter ready in Totum</div>")).toBe(1);
    expect(ready).toContain("Waiting to retry");
    expect(ready).toContain("3 failures in a row");
    expect(ready).not.toContain("The daemon is not running.");
    expect(ready).not.toContain(">Start daemon</button>");

    const starting = page([connectedZCode], { view: runningWith({ zcode: "starting" }) });
    expect(starting).toContain("Starting…");
    expect(starting).toContain("Adapter starting in Totum");

    // In attesa dopo una perdita, senza cadute di fila.
    const lost = page([connectedZCode], { view: runningWith({ zcode: ["backoff", 0] }) });
    expect(lost).toContain("Waiting to retry");
    expect(lost).toContain("It tries again on its own.");
    expect(lost).not.toContain("failures in a row");
  });

  it("la riga in attesa di un nuovo tentativo rimanda alla diagnostica (DA6), e solo lei", () => {
    const waiting = page([connectedClaudeCode, connectedZCode], {
      view: runningWith({ claudeCode: "ready", zcode: ["backoff", 3] }),
    });
    // Il dettaglio resta da solo: il rimando è un pulsante accanto alle azioni.
    expect(waiting).not.toContain("3 failures in a row · ");
    // Due: la voce della barra laterale e il pulsante della riga.
    expect(waiting.match(/>Diagnostics<\/button>/g)).toHaveLength(2);
    expect(waiting.indexOf("Waiting to retry")).toBeLessThan(waiting.lastIndexOf(">Diagnostics</button>"));
    expect(waiting).toContain('class="agentRow__actions"><button type="button" class="button button--small">Diagnostics</button>');
    // La riga collegata non ha il collegamento, e «Try again» è un'altra cosa.
    expect(waiting.match(/>Try again<\/button>/g)).toBeNull();
    const ready = page([connectedClaudeCode, connectedZCode], {
      view: runningWith({ claudeCode: "ready", zcode: "ready" }),
    });
    expect(count(ready, ">Diagnostics</button>")).toBe(1);
    // Con un'azione lunga in corso anche il collegamento attende.
    const busy = page([connectedZCode], {
      view: runningWith({ zcode: ["backoff", 0] }),
      busy: { agent: "zcode", action: "disconnect" },
    });
    expect(busy).toContain('class="button button--small" disabled="">Diagnostics</button>');
  });

  it("un passo che non è riuscito sta sulla riga dell'agente, con «Try again»", () => {
    const html = page([connectedClaudeCode], {
      view: { state: "stopped" },
      failure: {
        agent: "claude-code",
        action: "disconnect",
        error: { kind: "agentNotFound", message: "claude: not found on this computer", step: "plugin" },
      },
    });
    expect(html).toContain('role="alert"');
    expect(html).toContain("This step didn't complete: the Claude Code plugin");
    expect(html).toContain("claude: not found on this computer");
    expect(count(html, ">Try again</button>")).toBe(1);

    // Il passo sta sulla riga del suo agente, non su quella dell'altro, e
    // porta il proprio nome.
    const other = page([connectedClaudeCode, connectedZCode], {
      failure: {
        agent: "zcode",
        action: "connect",
        error: { kind: "restartFailed", message: "exit code 1", step: "restart" },
      },
    });
    expect(other).toContain("This step didn't complete: the daemon restart");
    expect(count(other, ">Try again</button>")).toBe(1);
    expect(other.indexOf("This step didn't complete")).toBeGreaterThan(other.indexOf("ZCode"));

    // Un'azione lunga in corso spegne anche «Try again».
    const busy = page([connectedClaudeCode], {
      failure: {
        agent: "claude-code",
        action: "disconnect",
        error: { kind: "stateLocked", message: "x", step: "adapter" },
      },
      busy: { agent: "claude-code", action: "disconnect" },
    });
    expect(busy).toContain('class="button button--small" disabled="">Try again</button>');
  });

  it("un'azione lunga in corso si vede sulla sua riga e spegne le azioni", () => {
    const html = page([claudeCode, zcode], { busy: { agent: "claude-code", action: "connect" } });
    expect(count(html, "Connecting…</span>")).toBe(1);
    expect(html).not.toContain("Disconnecting…");
    // L'altra riga conserva il suo stato, ma nessuna azione è possibile.
    expect(count(html, "Installed, not connected</span>")).toBe(1);
    expect(count(html, 'disabled="">Connect…</button>')).toBe(2);
    const off = page([connectedZCode], {
      view: { state: "stopped" },
      busy: { agent: "zcode", action: "disconnect" },
    });
    expect(count(off, "Disconnecting…</span>")).toBe(1);
  });

  it("un errore fuori dai passi va nell'avviso della pagina, senza «Try again»", () => {
    const html = page([claudeCode, zcode], {
      error: {
        kind: "hookSocketPath",
        message: "/una/radice/molto/lunga/claude-hook.sock: 114 bytes, limit 100",
      },
    });
    expect(html).toContain("The hook socket path is too long for this account");
    expect(html).toContain("114 bytes, limit 100");
    expect(html).not.toContain("Try again");
    expect(html).not.toContain("This step didn't complete");
  });
});

describe("foglio di conferma", () => {
  it("per Claude Code elenca il plugin, l'adapter e il riavvio del daemon", () => {
    const html = sheet(claudeCode, "connect");
    expect(html).toContain('role="dialog"');
    expect(html).toContain("Connect Claude Code");
    expect(html).toContain(
      "Totum installs its plugin in Claude Code, so your phone sees Claude Code sessions and can answer their requests.",
    );
    expect(html).toContain("What changes");
    expect(html).toContain("The Totum plugin, installed in Claude Code with its hooks");
    expect(html).toContain("The Claude Code adapter, enabled in Totum");
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(html).toContain("Show the exact changes");
    expect(html).toContain("Sessions already open show up after they restart.");
    expect(html).toContain(">Connect</button>");
    expect(html).toContain(">Cancel</button>");
    // Le modifiche esatte si mostrano soltanto a richiesta.
    expect(html).toContain('aria-expanded="false"');
    expect(html).not.toContain("Commands run");
    expect(html).not.toContain("--hook-socket");
  });

  it("per ZCode sono le stesse righe senza il plugin", () => {
    const html = sheet(zcode, "connect");
    expect(html).toContain("Connect ZCode");
    expect(html).toContain(
      "Totum enables the ZCode adapter, so your phone sees ZCode sessions and can answer its requests.",
    );
    expect(html).not.toContain("The Totum plugin, installed");
    expect(html).toContain("The ZCode adapter, enabled in Totum");
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(html).toContain("Sessions already open show up after they restart.");
  });

  it("con il daemon fermo vale dal prossimo avvio", () => {
    const html = sheet(zcode, "connect", false);
    expect(html).toContain("It applies the next time the daemon starts.");
    expect(html).not.toContain("reconnect");
  });

  it("scollegare chiede conferma con le righe inverse", () => {
    const html = sheet(connectedClaudeCode, "disconnect");
    expect(html).toContain("Disconnect Claude Code");
    expect(html).toContain("Totum removes its plugin from Claude Code and disables the adapter.");
    expect(html).toContain("The Totum plugin, removed from Claude Code with its hooks");
    expect(html).toContain("The Claude Code adapter, removed from Totum");
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    // La nota sulle sessioni è del collegamento.
    expect(html).not.toContain("Sessions already open");
    // L'azione è distruttiva, e piena come nel foglio della bozza.
    expect(html).toContain('class="button button--danger-fill">Disconnect</button>');
    expect(html).toContain('class="dialog__actions dialog__actions--split"');
    const other = sheet(connectedZCode, "disconnect");
    expect(other).toContain("Disconnect ZCode");
    expect(other).toContain("Totum disables the ZCode adapter.");
    expect(other).toContain("The ZCode adapter, removed from Totum");
    expect(other).not.toContain("The Totum plugin, removed");
  });

  it("un'azione in corso tiene i pulsanti spenti e lo dice", () => {
    const html = sheet(zcode, "connect", true, true);
    expect(html).toContain('class="button button--primary" disabled="">Connecting…</button>');
    expect(html).toContain('class="button" disabled="">Cancel</button>');
    const off = sheet(connectedZCode, "disconnect", true, true);
    expect(off).toContain('class="button button--danger-fill" disabled="">Disconnecting…</button>');
  });

  it("un'azione in corso tiene spenti anche i pulsanti del pannello", () => {
    expect(panel(zcode, "connect", true, true)).toContain(
      'class="button button--primary" disabled="">Connecting…</button>',
    );
  });

  it("le modifiche esatte sono i comandi, i file e la voce, sotto la loro etichetta", () => {
    const html = plain(renderToString(<ExactChanges changes={claudeCode.connect} />));
    expect(html).toContain("Commands run");
    expect(html).toContain(
      `/opt/homebrew/bin/claude plugin marketplace add "/Users/fabio/Library/Application Support/com.homun.totum/claude-marketplace" --json`,
    );
    expect(html).toContain(
      "/opt/homebrew/bin/claude plugin install totum@totum-local --scope user --json",
    );
    expect(html).toContain("Files written");
    expect(html).toContain("/totum/bin/totum-claude-hook");
    expect(html).toContain("/totum/totum-hook.socket");
    expect(html).toContain("Added to adapters.json");
    expect(html).toContain(
      "claude-code: /Applications/Totum.app/Contents/MacOS/totum-adapter-claude-code --claude /opt/homebrew/bin/claude --observe-root /Users/fabio --hook-socket /Users/fabio/Library/Application Support/Totum/claude-hook.sock",
    );
    // Nell'ordine in cui avvengono.
    expect(html.indexOf("Commands run")).toBeLessThan(html.indexOf("Files written"));
    expect(html.indexOf("Files written")).toBeLessThan(html.indexOf("Added to adapters.json"));

    const removal = plain(renderToString(<ExactChanges changes={connectedClaudeCode.disconnect} />));
    expect(removal).toContain("Removed from adapters.json");
    expect(removal).toContain(
      "/opt/homebrew/bin/claude plugin uninstall totum@totum-local --scope user --json",
    );
    expect(removal).toContain("/opt/homebrew/bin/claude plugin marketplace remove totum-local --json");
    expect(removal).not.toContain("Added to adapters.json");
    expect(removal).not.toContain("Files written");
    // ZCode non ha comandi né file: soltanto la voce.
    const entry = plain(renderToString(<ExactChanges changes={zcode.connect} />));
    expect(entry).toContain("Added to adapters.json");
    expect(entry).toContain("--node-is-electron");
    expect(entry).not.toContain("Commands run");
  });
});

describe("pagina Agents in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = page([claudeCode, connectedZCode], {
      view: { state: "stopped" },
      failure: {
        agent: "zcode",
        action: "disconnect",
        error: { kind: "agentNotFound", message: "x", step: "plugin" },
      },
    });
    for (const text of [
      ">Agenti</h1>",
      ">Connessioni</button>",
      ">Agenti</button>",
      ">Impostazioni</button>",
      "Su questo computer",
      "Installato, non collegato",
      "Trovato su questo computer. Totum non vede ancora le sue sessioni.",
      "Adapter abilitato in Totum",
      ">Collega…</button>",
      ">Scollega</button>",
      ">Riprova</button>",
      "Questo passo non è riuscito: il plugin di Claude Code",
      "Cerchi un altro strumento? Le nuove integrazioni compaiono in Novità.",
      ">Cerca di nuovo</button>",
      "Il daemon non è in esecuzione.",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain(">Connect…</button>");
    expect(html).not.toContain(">Settings</button>");

    const dialog = sheet(claudeCode, "connect");
    for (const text of [
      "Collega Claude Code",
      "Cosa cambia",
      "Il plugin di Totum, installato in Claude Code con i suoi hook",
      "L'adapter Claude Code, abilitato in Totum",
      "Il daemon si riavvia per applicare la modifica. I telefoni si ricollegano da soli.",
      "Mostra le modifiche esatte",
      "Le sessioni già aperte compaiono dopo il loro riavvio.",
      ">Collega</button>",
      ">Annulla</button>",
    ]) {
      expect(dialog, text).toContain(text);
    }
  });
});

describe("pannello di conferma accanto all'elenco", () => {
  it("non è un dialogo — niente velo né modalità — e dice ciò che dice il foglio", () => {
    const html = panel(zcode, "connect");
    expect(html).toContain('class="sheetPanel" role="region"');
    expect(html).not.toContain('role="dialog"');
    expect(html).not.toContain("aria-modal");
    expect(html).not.toContain("overlay");
    // Il titolo nomina la pagina, come un dialogo modale il suo.
    expect(html).toMatch(/aria-labelledby="[^"]+"/);
    expect(html).toContain("Connect ZCode");
    expect(html).toContain(
      "Totum enables the ZCode adapter, so your phone sees ZCode sessions and can answer its requests.",
    );
    expect(html).toContain("What changes");
    expect(html).toContain("The ZCode adapter, enabled in Totum");
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(html).toContain("Show the exact changes");
    expect(html).toContain("Sessions already open show up after they restart.");
    expect(html).toContain(">Connect</button>");
    expect(html).toContain(">Cancel</button>");
  });

  it("scollegare, anche dal pannello, ha l'azione distruttiva piena", () => {
    const html = panel(connectedClaudeCode, "disconnect");
    expect(html).toContain("Disconnect Claude Code");
    expect(html).toContain("The Claude Code adapter, removed from Totum");
    // La nota sulle sessioni è del collegamento.
    expect(html).not.toContain("Sessions already open");
    expect(html).toContain('class="button button--danger-fill">Disconnect</button>');
  });
});

describe("copia dell'hook di Claude Code (DA7d)", () => {
  it("una copia di una versione precedente lo dice e invita a ricollegare", () => {
    const html = page([staleHook, connectedZCode], {
      view: runningWith({ claudeCode: "ready", zcode: "ready" }),
    });
    expect(html).toContain("Hook from version 0.1.0.");
    expect(html).toContain(">Reconnect to update it.</button>");
    // Senza una versione ricordata, lo dice lo stesso.
    const unknown = page([{ ...staleHook, hook: { state: "stale", version: null } }, connectedZCode]);
    expect(unknown).toContain("Hook from an older version.");
    expect(unknown).toContain(">Reconnect to update it.</button>");
  });

  it("con la copia di questa versione, o senza hook, non c'è nulla da dire", () => {
    for (const rows of [
      [currentHook, connectedZCode],
      [connectedClaudeCode, connectedZCode],
      [claudeCode, zcode],
    ]) {
      const html = page(rows, { view: runningWith({ claudeCode: "ready", zcode: "ready" }) });
      expect(html, JSON.stringify(rows[0]?.id)).not.toContain("Hook from");
      expect(html).not.toContain("Reconnect to update it.");
    }
  });

  it("un'azione lunga spegne anche «Reconnect»", () => {
    const html = page([staleHook], { busy: { agent: "claude-code", action: "disconnect" } });
    expect(html).toContain('class="linkbutton" disabled="">Reconnect to update it.</button>');
  });
});
