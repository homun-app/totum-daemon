import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { Connections } from "./components/Connections";
import { PhoneRow } from "./components/PhoneRow";
import { StopDaemonDialog } from "./components/StopDaemonDialog";
import { activePhone, localTest, revokedPhone, running, stopped, waitingSessions } from "./daemon/fixtures";
import i18n from "./i18n";
import { plain } from "./testutils";

const noop = () => {};

const handlers = {
  controllersError: null,
  busy: false,
  error: null,
  onStart: noop,
  onStop: noop,
  onRestart: noop,
  onPair: noop,
  onRevoke: async () => true,
  onStartSessions: async () => true,
  onNavigate: noop,
  onDismissError: noop,
};

function dayOf(milliseconds: number): string {
  return new Intl.DateTimeFormat("en", { month: "short", day: "numeric" }).format(
    new Date(milliseconds),
  );
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("Connections", () => {
  it("mostra un telefono revocato senza la revoca e uno attivo con la revoca", () => {
    const html = plain(
      renderToString(
        <Connections
          view={running(waitingSessions)}
          controllers={{ grantRevision: 4, controllers: [revokedPhone, activePhone], truncated: false }}
          {...handlers}
        />,
      ),
    );

    // Gli attivi vengono prima dei revocati, qualunque sia l'ordine del registro.
    expect(html.indexOf("Fabio's iPhone")).toBeLessThan(html.indexOf("Old iPad"));
    expect(html).toContain("1 active, 1 revoked");
    expect(html).toContain(">Active<");
    expect(html).toContain(">Revoked<");
    // L'impronta a gruppi di 4.
    expect(html).toContain("a41c 9e07 33d2 f810");
    expect(html).toContain("77be 0c19 a2f4 5d61");
    // I permessi: che cosa e dove.
    expect(html).toContain("Approves up to medium risk");
    expect(html).toContain("Whole hub · approvals, replies");
    // La prima connessione: una data per chi si è collegato.
    expect(html).toContain(dayOf(activePhone.firstContactMs ?? 0));
    expect(html).toContain(dayOf(revokedPhone.firstContactMs ?? 0));
    // Un solo pulsante di revoca: il telefono revocato non ne ha.
    expect(html.match(/>Revoke<\/button>/g)).toHaveLength(1);
  });

  it("il controller di prova locale non è un telefono e non ha la revoca", () => {
    const html = plain(
      renderToString(
        <Connections
          view={running()}
          controllers={{ grantRevision: 1, controllers: [localTest], truncated: false }}
          {...handlers}
        />,
      ),
    );

    expect(html).toContain("Prova locale");
    expect(html).toContain("Local test");
    expect(html).toContain("Never");
    expect(html).not.toContain(">Revoke</button>");
  });

  it("la conferma della revoca è inline, sulla riga del telefono", () => {
    const asked = plain(
      renderToString(
        <PhoneRow
          phone={activePhone}
          confirming
          busy={false}
          onRevoke={noop}
          onConfirm={noop}
          onCancel={noop}
          onAllowStart={noop}
          onWithholdStart={noop}
          locale="en"
        />,
      ),
    );
    const idle = plain(
      renderToString(
        <PhoneRow
          phone={activePhone}
          confirming={false}
          busy={false}
          onRevoke={noop}
          onConfirm={noop}
          onCancel={noop}
          onAllowStart={noop}
          onWithholdStart={noop}
          locale="en"
        />,
      ),
    );

    expect(asked).toContain("Revoke this phone?");
    expect(asked).toContain(">Revoke</button>");
    expect(asked).toContain(">Cancel</button>");
    expect(idle).not.toContain("Revoke this phone?");
    expect(idle).toContain(">Revoke</button>");
    expect(idle).not.toContain(">Cancel</button>");
  });

  it("le schede mostrano versione, identità, canale e conteggi delle sessioni", () => {
    const html = plain(
      renderToString(<Connections view={running(waitingSessions)} controllers={null} {...handlers} />),
    );

    expect(html).toContain("Version 0.1.0");
    expect(html).toContain("0011223344556677");
    expect(html).toContain(">Listening<");
    expect(html).toContain("TLS on port");
    expect(html).toContain(">7777<");
    expect(html).toContain("5 open · 1 ended");
    expect(html).toContain("1 approval");
    expect(html).toContain("1 question");
    expect(html).toContain("Counts only: details open on your phone.");
    expect(html).toContain(">Stop daemon</button>");
    expect(html).toContain(">Restart</button>");
    expect(html).not.toContain(">Start daemon</button>");
    // «Pair a phone» sta nell'intestazione, accanto al titolo.
    expect(html.match(/>Pair a phone<\/button>/g)).toHaveLength(1);
    expect(html.indexOf(">Pair a phone</button>")).toBeGreaterThan(html.indexOf('class="content__title"'));
    expect(html.indexOf(">Pair a phone</button>")).toBeLessThan(html.indexOf('id="card-daemon"'));
    // Gli agenti: avvii e note.
    expect(html).toContain("No recent failures");
    expect(html).toContain("3 failures in a row");
    expect(html).toContain("First start");
    expect(html).toContain("Adapters enabled on this computer");
  });

  it("ferma il daemon soltanto dopo la conferma", () => {
    const idle = plain(
      renderToString(<Connections view={running()} controllers={null} {...handlers} />),
    );

    // Il pulsante c'è, la domanda no: si apre soltanto al clic.
    expect(idle).toContain(">Stop daemon</button>");
    expect(idle).not.toContain("Stop the daemon?");
    expect(idle).not.toContain('role="dialog"');

    const asked = plain(
      renderToString(<StopDaemonDialog busy={false} onConfirm={noop} onCancel={noop} />),
    );

    expect(asked).toContain('role="dialog"');
    expect(asked).toContain('aria-modal="true"');
    expect(asked).toContain("Stop the daemon?");
    expect(asked).toContain("Agents will stop reaching your phones until you start it again.");
    expect(asked.match(/>Stop daemon<\/button>/g)).toHaveLength(1);
    expect(asked).toContain(">Cancel</button>");
    // Niente più di una domanda: un'azione soltanto, l'arresto.
    expect(asked).not.toContain(">Restart</button>");
  });

  it("con il daemon fermo non inventa canale né sessioni e offre l'avvio", () => {
    const html = plain(
      renderToString(<Connections view={stopped} controllers={null} {...handlers} />),
    );

    expect(html).toContain(">Stopped<");
    expect(html).toContain("Start the daemon to see the paired phones.");
    expect(html).toContain("Start the daemon to see the agents.");
    expect(html.match(/>Start daemon<\/button>/g)).toHaveLength(1);
    expect(html).not.toContain(">Stop daemon</button>");
    // Senza daemon niente pairing.
    expect(html).not.toContain("Pair a phone");
    expect(html).not.toContain("Listening");
    expect(html).not.toContain("TLS on port");
    expect(html).not.toContain("open ·");
  });

  it("la barra laterale ha le sei pagine della finestra, con Connections in rilievo", () => {
    const html = plain(renderToString(<Connections view={running()} controllers={null} {...handlers} />));

    expect(html).toContain(">Connections</button>");
    expect(html).toContain(">Agents</button>");
    expect(html).toContain(">Projects</button>");
    expect(html).toContain(">What's new</button>");
    expect(html).toContain(">Diagnostics</button>");
    expect(html).toContain(">Settings</button>");
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html).toMatch(/class="nav nav--active" aria-current="page">/);
    expect(html).toContain('aria-label="Pages"');
    // Lo stato del daemon sta in fondo alla barra.
    expect(html).toContain("Hub running");
    // La pagina delle impostazioni non è aperta: niente delle sue sezioni.
    expect(html).not.toContain("Appearance");
    expect(html).not.toContain("Notifications");
    // E nemmeno quella degli agenti.
    expect(html).not.toContain("On this computer");
  });

  it("mostra l'elenco non disponibile quando il daemon non lo serve", () => {
    const html = plain(
      renderToString(
        <Connections
          view={running()}
          controllers={null}
          {...handlers}
          controllersError={{ kind: "unavailable", message: "dettaglio" }}
        />,
      ),
    );

    expect(html).toContain("The list of phones is not available right now.");
    expect(html).not.toContain("No phones paired yet");
  });

  it("renderizza i testi di un'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = plain(
      renderToString(
        <Connections
          view={running(waitingSessions)}
          controllers={{ grantRevision: 4, controllers: [activePhone, revokedPhone], truncated: false }}
          {...handlers}
        />,
      ),
    );

    expect(html).toContain(">Connessioni<");
    expect(html).toContain("1 attivo, 1 revocato");
    expect(html).toContain("Approva fino a rischio medio");
    expect(html).toContain("Tutto l'hub · approvazioni, risposte");
    expect(html).toContain("Aperte: 5 · concluse: 1");
    expect(html).toContain(">Arresta daemon</button>");
    expect(html).toContain(">Associa un telefono</button>");
    expect(html).toContain(">Connessioni</button>");
    expect(html).toContain(">Novità</button>");
    expect(html).toContain(">Impostazioni</button>");
    expect(html).not.toContain("Revoke");
    expect(html).not.toContain(">Settings</button>");
  });

  it("la conferma dell'arresto ha i suoi testi nell'altra lingua", async () => {
    await i18n.changeLanguage("it");
    const asked = plain(
      renderToString(<StopDaemonDialog busy={false} onConfirm={noop} onCancel={noop} />),
    );

    expect(asked).toContain("Arrestare il daemon?");
    expect(asked).toContain(
      "Gli agenti smetteranno di raggiungere i tuoi telefoni finché non lo riavvii.",
    );
    expect(asked).toContain(">Arresta daemon</button>");
    expect(asked).toContain(">Annulla</button>");
  });
});
