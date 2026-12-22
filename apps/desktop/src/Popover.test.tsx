import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { Popover } from "./components/Popover";
import { activePhone, pendingPhone, revokedPhone, running, stopped, waitingSessions } from "./daemon/fixtures";
import type { ControllerEntry } from "./daemon/types";
import i18n from "./i18n";
import { plain } from "./testutils";
import { available, downloading, ready } from "./updates/fixtures";

const noop = () => {};

const handlers = {
  busy: false,
  error: null,
  onStart: noop,
  onPair: noop,
  onConnections: noop,
  onSettings: noop,
  onQuit: noop,
  onDismissError: noop,
};

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("Popover", () => {
  it("con il daemon fermo mostra lo stato vuoto: il solo «Start daemon», come nella bozza", () => {
    const html = plain(renderToString(<Popover view={stopped} controllers={null} {...handlers} />));

    // Il nome viene dal file di lingua; il minuscolo è dello stile.
    expect(html).toContain('<div class="popover__wordmark">Totum</div>');
    // Da fermo la riga di stato dice ciò che ne segue per i telefoni, la
    // mascotte è grigia e non c'è un punto colorato.
    expect(html).toContain("Stopped · phones can't see this computer");
    expect(html).toContain('class="popover__status popover__status--stopped"');
    expect(html).toContain('class="popover__mascot popover__mascot--off"');
    expect(html).not.toContain('class="dot');
    // Lo stato vuoto è il solo pulsante, sotto l'intestazione: niente titolo,
    // niente suggerimento, niente elenchi vuoti (revisione grafica).
    expect(html).toContain('class="empty empty--start"');
    expect(html).not.toContain("The daemon is not running.");
    expect(html).not.toContain("Start the daemon to see your sessions, phones and agents.");
    expect(html.match(/>Start daemon<\/button>/g)).toHaveLength(1);
    expect(html).toContain(">Connections…</button>");
    // Le impostazioni si aprono dall'ingranaggio dell'intestazione (DA4).
    expect(html).toContain('class="popover__settings" aria-label="Settings"');
    expect(html).not.toContain(">Settings…</button>");
    expect(html).toContain(">Quit Totum</button>");
    expect(html).not.toContain("waiting for you");
    expect(html).not.toContain("Paired phones");
    // Il pairing ha bisogno del daemon in esecuzione.
    expect(html).not.toContain("Pair a phone");
  });

  it("con la radice di stato assente lo dice e offre comunque l'avvio", () => {
    const view = { state: "error", kind: "stateAbsent", message: "/stato/assente" } as const;
    const html = plain(renderToString(<Popover view={view} controllers={null} {...handlers} />));

    expect(html).toContain("Not set up yet");
    expect(html).toContain("/stato/assente");
    expect(html).toContain(">Start daemon</button>");
  });

  it("con un errore che l'avvio non risolve mostra l'errore senza il pulsante", () => {
    const view = { state: "error", kind: "foreignServer", message: "uid 0" } as const;
    const html = plain(renderToString(<Popover view={view} controllers={null} {...handlers} />));

    expect(html).toContain("The daemon belongs to another account");
    expect(html).toContain("uid 0");
    expect(html).not.toContain(">Start daemon</button>");
  });

  it("in esecuzione senza sessioni mostra lo stato e nessun riquadro di attesa", () => {
    const html = plain(renderToString(<Popover view={running()} controllers={null} {...handlers} />));

    expect(html).toContain("Running · channel listening on port 7777");
    expect(html).not.toContain("waiting for you");
    expect(html).not.toContain(">Start daemon</button>");
    // Il popover non ha l'arresto del daemon: si ferma soltanto dalla
    // finestra Connections, dietro conferma.
    expect(html).not.toContain(">Stop daemon</button>");
    expect(html).not.toContain("Stop the daemon?");
    // Le pillole ci sono sempre, con i loro zeri.
    expect(html).toContain("0 working");
    expect(html).toContain("0 approvals");
    expect(html).toContain("0 questions");
    expect(html).toContain("0 errors");
    // Gli agenti vengono dal riepilogo dell'hub.
    expect(html).toContain("reference");
    expect(html).toContain("Ready");
    expect(html).toContain("Retrying · 3 failures");
    expect(html).toContain("Starting…");
  });

  it("in esecuzione con il canale spento non nomina nessuna porta", () => {
    const html = plain(
      renderToString(
        <Popover view={{ ...running(), channel: { state: "off" } }} controllers={null} {...handlers} />,
      ),
    );
    expect(html).toContain(">Running</div>");
    expect(html).not.toContain("port");
  });

  it("con sessioni in attesa mostra il riquadro con il dettaglio per tipo", () => {
    const html = plain(
      renderToString(<Popover view={running(waitingSessions)} controllers={null} {...handlers} />),
    );

    expect(html).toContain("2 sessions are waiting for you");
    expect(html).toContain("1 approval, 1 question. Answer from your phone.");
    // Il riquadro viene prima delle pillole.
    expect(html.indexOf("sessions are waiting")).toBeLessThan(html.indexOf("2 working"));
    expect(html.indexOf("2 working")).toBeLessThan(html.indexOf("Agents"));
    expect(html).toContain("2 working");
    expect(html).toContain("1 approval");
    expect(html).toContain("1 question");
    expect(html).toContain("1 error");
  });

  it("con una sola sessione in attesa usa il singolare", () => {
    const view = running({
      total: 1,
      ended: 0,
      byState: [{ state: "input", count: 1 }],
    });
    const html = plain(renderToString(<Popover view={view} controllers={null} {...handlers} />));

    expect(html).toContain("1 session is waiting for you");
    expect(html).toContain("1 question. Answer from your phone.");
  });

  it("elenca i telefoni attivi con i permessi in breve", () => {
    const controllers: ControllerEntry[] = [
      activePhone,
      { ...activePhone, controllerId: "b", name: "Pixel 8", kinds: [], maxClass: "low" },
      revokedPhone,
    ];
    const html = plain(renderToString(<Popover view={running()} controllers={controllers} {...handlers} />));

    expect(html).toContain("Paired phones");
    expect(html).toContain("Fabio's iPhone");
    expect(html).toContain("Approves up to medium risk · whole hub");
    expect(html).toContain("Pixel 8");
    expect(html).toContain("View only · whole hub");
    // Un telefono revocato non è fra quelli accoppiati.
    expect(html).not.toContain("Old iPad");
  });

  it("una voce in attesa del telefono si mostra con la sua attesa, non con i permessi (AD-070)", () => {
    const html = plain(
      renderToString(
        <Popover view={running()} controllers={[activePhone, pendingPhone]} {...handlers} />,
      ),
    );

    expect(html).toContain("Fabio's iPhone");
    expect(html).toContain("Approves up to medium risk · whole hub");
    expect(html).toContain("Pixel 8");
    expect(html.match(/Waiting for the phone…/g)).toHaveLength(1);
    // I permessi della voce in attesa non si riassumono: non è un telefono attivo.
    expect(html).not.toContain("Approves up to high risk");
  });

  it("mostra l'errore di un'azione con il suo dettaglio", () => {
    const html = plain(
      renderToString(
        <Popover
          view={stopped}
          controllers={null}
          {...handlers}
          error={{ kind: "binaryMissing", message: "/app/totum-daemon" }}
        />,
      ),
    );

    expect(html).toContain("Daemon not found");
    expect(html).toContain("/app/totum-daemon");
    expect(html).toContain('role="alert"');
  });

  it("renderizza i testi di un'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = plain(
      renderToString(<Popover view={running(waitingSessions)} controllers={null} {...handlers} />),
    );

    expect(html).toContain("In esecuzione · canale in ascolto sulla porta 7777");
    expect(html).toContain("2 sessioni aspettano te");
    expect(html).toContain("1 approvazione, 1 domanda. Rispondi dal telefono.");
    expect(html).toContain(">Associa un telefono</button>");
    expect(html).toContain(">Connessioni…</button>");
    expect(html).toContain('aria-label="Impostazioni"');
    expect(html).toContain(">Esci da Totum</button>");
    expect(html).not.toContain("waiting for you");
  });

  it("in esecuzione offre «Pair a phone» sopra le due azioni di fondo", () => {
    const html = plain(renderToString(<Popover view={running()} controllers={null} {...handlers} />));

    // La riga di stato prende il colore dell'esecuzione.
    expect(html).toContain('class="popover__status popover__status--running"');
    expect(html).toContain("Running");
    expect(html).not.toContain("popover__mascot--off");
    expect(html.match(/>Pair a phone<\/button>/g)).toHaveLength(1);
    // Viene prima di «Connections…» e «Quit Totum», in fondo al popover.
    expect(html.indexOf(">Pair a phone</button>")).toBeGreaterThan(html.indexOf("Agents"));
    expect(html.indexOf(">Pair a phone</button>")).toBeLessThan(html.indexOf(">Connections…</button>"));
    expect(html.indexOf(">Connections…</button>")).toBeLessThan(html.indexOf(">Quit Totum</button>"));
    // L'ingranaggio delle impostazioni sta nell'intestazione, non in fondo.
    expect(html.indexOf('class="popover__settings"')).toBeLessThan(html.indexOf(">Pair a phone</button>"));
  });

  it("non mostra ciò che il daemon non espone", () => {
    const html = plain(renderToString(<Popover view={running(waitingSessions)} controllers={[activePhone]} {...handlers} />));

    // Né indirizzi di rete, né tempi di attività; senza la vista degli
    // aggiornamenti nemmeno il banner.
    for (const absent of ["192.168", "Connected now", "Seen", "Update", "Restart to update"]) {
      expect(html).not.toContain(absent);
    }
  });
});

describe("banner «Update ready» del popover (DA7d)", () => {
  it("con un pacchetto pronto: la versione e «Restart to update», dopo gli agenti e prima delle azioni di fondo", () => {
    const html = plain(
      renderToString(<Popover view={running()} controllers={null} {...handlers} update={ready()} />),
    );

    expect(html).toContain("Update ready · 1.2.0");
    expect(html).toContain(">Restart to update</button>");
    // Il testo del banner apre le impostazioni sugli aggiornamenti: è un
    // pulsante, come l'azione.
    expect(html).toContain('class="updateBanner__text"');
    expect(html.indexOf("Update ready · 1.2.0")).toBeGreaterThan(html.indexOf("Agents"));
    expect(html.indexOf("Update ready · 1.2.0")).toBeLessThan(html.indexOf(">Pair a phone</button>"));
    // La data del manifest non c'è.
    expect(html).not.toContain("2026-12-19");
  });

  it("soltanto con un pacchetto pronto, e spento mentre altro ha il comando", () => {
    for (const view of [null, available, downloading]) {
      const html = plain(
        renderToString(<Popover view={running()} controllers={null} {...handlers} update={view} />),
      );
      expect(html, JSON.stringify(view)).not.toContain("Update ready");
      expect(html, JSON.stringify(view)).not.toContain("Restart to update");
    }
    const busy = plain(
      renderToString(<Popover view={running()} controllers={null} {...handlers} update={ready()} busy />),
    );
    expect(busy).toContain('class="updateBanner__action" disabled="">Restart to update</button>');
  });

  it("renderizza i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = plain(
      renderToString(<Popover view={running()} controllers={null} {...handlers} update={ready()} />),
    );
    expect(html).toContain("Aggiornamento pronto · 1.2.0");
    expect(html).toContain(">Riavvia per aggiornare</button>");
  });
});
