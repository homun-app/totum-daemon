import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { Connections } from "./components/Connections";
import { PhoneRow } from "./components/PhoneRow";
import { RevokeDialog } from "./components/RevokeDialog";
import { StopDaemonDialog } from "./components/StopDaemonDialog";
import {
  activePhone,
  localTest,
  pendingPhone,
  revokedPhone,
  running,
  stopped,
  waitingSessions,
} from "./daemon/fixtures";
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
  onSetPermissions: async () => true,
  onRename: async () => true,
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

  it("un agente che Totum sa collegare porta il suo nome e il suo colore; gli altri restano come la voce", () => {
    const base = running();
    if (base.state !== "running" || base.hub === null) {
      throw new Error("la fixture è una vista in esecuzione");
    }
    const html = plain(
      renderToString(
        <Connections
          view={{
            ...base,
            hub: {
              ...base.hub,
              adapters: [
                { name: "claude-code", state: "ready", generation: 2, consecutiveFailures: 0 },
                { name: "codex", state: "ready", generation: 2, consecutiveFailures: 0 },
              ],
            },
          }}
          controllers={null}
          {...handlers}
        />,
      ),
    );

    expect(html).toContain('data-agent="claude-code" aria-hidden="true">C</span>Claude Code');
    expect(html).toContain('data-agent="codex" aria-hidden="true">C</span>codex');
    expect(html).not.toContain(">claude-code<");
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

  it("la revoca chiede conferma in un foglio sopra la finestra, col telefono, l'impronta e il giorno", () => {
    const asked = plain(
      renderToString(<RevokeDialog phone={activePhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );

    expect(asked).toContain('role="dialog"');
    expect(asked).toContain('aria-modal="true"');
    expect(asked).toContain("Revoke “Fabio's iPhone”?");
    expect(asked).toContain(
      "It loses access to this computer right away. To use it again you'll need to pair it from scratch.",
    );
    // L'impronta a gruppi di 4, e sul rigo dopo il giorno e i permessi.
    expect(asked).toContain("Fingerprint");
    expect(asked).toContain("a41c 9e07 33d2 f810");
    expect(asked).toContain(`Paired ${dayOf(activePhone.firstContactMs ?? 0)} · Approves up to medium risk`);
    // Le due azioni: l'azione distruttiva è piena, e viene dopo «Cancel».
    expect(asked).toContain(">Cancel</button>");
    expect(asked).toContain('class="button button--danger-fill">Revoke</button>');
    expect(asked.indexOf(">Cancel</button>")).toBeLessThan(asked.indexOf(">Revoke</button>"));

    // Chi non si è mai collegato lo dice al posto del giorno.
    const never = plain(
      renderToString(
        <RevokeDialog
          phone={{ ...activePhone, firstContactMs: null, kinds: [] }}
          busy={true}
          onConfirm={noop}
          onCancel={noop}
        />,
      ),
    );
    expect(never).toContain("Never connected · View only");
    expect(never).toContain('class="button button--danger-fill" disabled="">Revoke</button>');

    // La riga, da sola, ha soltanto «Revoke»: la domanda sta nel foglio.
    const idle = plain(
      renderToString(
        <PhoneRow
          phone={activePhone}
          busy={false}
          onRevoke={noop}
          onEditPermissions={noop}
          onRename={noop}
          locale="en"
        />,
      ),
    );
    expect(idle.match(/>Revoke<\/button>/g)).toHaveLength(1);
    expect(idle).not.toContain("It loses access");
    expect(idle).not.toContain(">Cancel</button>");
  });

  it("una voce in attesa del telefono non conta fra gli attivi e lo dice (AD-070)", () => {
    const html = plain(
      renderToString(
        <Connections
          view={running()}
          controllers={{ grantRevision: 4, controllers: [revokedPhone, pendingPhone, activePhone], truncated: false }}
          {...handlers}
        />,
      ),
    );

    // Attivi, poi in attesa, poi revocati; e la voce in attesa non è «attiva».
    expect(html.indexOf("Fabio's iPhone")).toBeLessThan(html.indexOf("Pixel 8"));
    expect(html.indexOf("Pixel 8")).toBeLessThan(html.indexOf("Old iPad"));
    expect(html).toContain("1 active, 1 waiting for the phone, 1 revoked");
    expect(html).toContain("Waiting for the phone…");
    expect(html.match(/>Active</g)).toHaveLength(1);
    // La voce in attesa ha già i permessi scelti alla conferma, e mai il giorno
    // del primo contatto.
    expect(html).toContain("Approves up to high risk");
    expect(html).toContain("Can start sessions");
    // Si può revocare anche se il telefono non si è mai presentato.
    expect(html.match(/>Revoke<\/button>/g)).toHaveLength(2);
  });

  it("le sessioni non più osservate non sono aperte e si contano a parte (AD-071)", () => {
    const stale = {
      total: 15,
      ended: 1,
      byState: [
        { state: "unknown" as const, count: 13 },
        { state: "working" as const, count: 1 },
      ],
    };
    const html = plain(renderToString(<Connections view={running(stale)} controllers={null} {...handlers} />));

    expect(html).toContain("1 open · 1 ended");
    expect(html).toContain("13 no longer observed");
    expect(html).not.toContain("14 open");
    // Senza sessioni non più osservate la riga non c'è.
    const fresh = plain(renderToString(<Connections view={running()} controllers={null} {...handlers} />));
    expect(fresh).not.toContain("no longer observed");
  });

  it("la scheda del daemon porta l'identificativo di build quando il daemon lo dichiara (AD-072)", () => {
    const base = running();
    if (base.state !== "running") {
      throw new Error("la fixture è una vista in esecuzione");
    }
    const withBuild = { ...base, buildId: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" };
    const html = plain(renderToString(<Connections view={withBuild} controllers={null} {...handlers} />));
    expect(html).toContain("Version 0.1.0");
    expect(html).toContain("build e3b0c442");
    // Senza identificativo — un daemon più vecchio — non se ne inventa uno.
    const bare = plain(renderToString(<Connections view={base} controllers={null} {...handlers} />));
    expect(bare).not.toContain("build ");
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
    expect(html).toContain("When it's off, pairing offers to turn it on.");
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
    // Chi aspetta di riprovare ha il collegamento alla diagnostica; gli altri no.
    expect(html.match(/>View diagnostics<\/button>/g)).toHaveLength(1);
    expect(html).toContain("First start after enabling");
    expect(html).toContain("Adapters enabled on this computer");
    // La colonna del giorno è quella dell'associazione.
    expect(html).toContain(">Paired</th>");
  });

  it("lo stato di un agente è testo colorato dentro la cella, come nella bozza, mai la cella stessa", () => {
    const html = plain(renderToString(<Connections view={running()} controllers={null} {...handlers} />));

    // Come «Active» nella tabella «Phones»: la cella resta una cella e lo stato
    // è uno <span> dentro. `.state` è `inline-flex`, e su una <td> la toglie
    // dalla riga — filetto sotto il solo testo, testo fuori asse —.
    expect(html).toContain('<td><span class="state state--ready">Ready</span></td>');
    expect(html).toContain('<td><span class="state state--backoff">Retrying · 3 failures</span></td>');
    expect(html).toContain('<td><span class="state state--starting">Starting…</span></td>');
    expect(html).not.toMatch(/<t[dh][^>]*class="[^"]*\bstate\b/);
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
