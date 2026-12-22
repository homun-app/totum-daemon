import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { running, stopped } from "../daemon/fixtures";
import type { DaemonView } from "../daemon/types";
import i18n from "../i18n";
import { awaiting, committing, confirmed, conflict, ended, opened, openedAt } from "../pairing/fixtures";
import type { PairingView } from "../pairing/types";
import { Pairing } from "./Pairing";
import { plain } from "../testutils";

const noop = () => {};

const handlers = {
  daemon: running(),
  busy: false,
  error: null,
  now: openedAt,
  totalMs: 120_000,
  onAccept: noop,
  onDecline: noop,
  onNewCode: noop,
  onClose: noop,
  onOpenConnections: noop,
};

/** La finestra con una finestra del daemon aperta e il suo stato. */
function pair(status: PairingView | null, overrides: Partial<Parameters<typeof Pairing>[0]> = {}) {
  return plain(renderToString(<Pairing opened={opened()} status={status} {...handlers} {...overrides} />));
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("finestra di pairing", () => {
  it("in ascolto mostra il QR, il conto alla rovescia e il codice breve", () => {
    const html = pair({ state: "listening", pairingId: opened().pairingId, expiresAtMs: opened().expiresAtMs });

    expect(html).toContain("Scan this code with Totum");
    expect(html).toContain("On your phone: Computers › Add › Scan.");
    // Il QR è un'immagine: un SVG in un `img` non esegue nulla, e l'URI non c'è.
    expect(html).toContain('src="data:image/svg+xml;utf8,');
    expect(html).toContain('alt="Pairing QR code"');
    expect(html).not.toContain("totum://");
    expect(html).toContain("Expires in 1:27");
    expect(html).toContain("Can't scan? Type this code instead");
    expect(html).toContain(">482 913<");
    expect(html).toContain("TLS channel 7777");
    // L'anello del conto si svuota con la finestra.
    expect(html).toContain("pairing__ring");
    // Né tentativi, né indirizzi di rete.
    expect(html).not.toContain("attempt");
    expect(html).not.toContain("192.168");
    // In ascolto non c'è nessuna decisione da prendere.
    expect(html).not.toContain("Decline");
    expect(html).not.toContain("Codes match");
  });

  it("in ascolto senza canale non nomina nessuna porta", () => {
    const html = pair(null, { opened: opened({ channelPort: null }) });

    expect(html).toContain("Scan this code with Totum");
    expect(html).not.toContain("TLS channel");
  });

  it("alla scadenza il conto si ferma a zero", () => {
    const view = opened();
    const html = pair({ state: "listening", pairingId: view.pairingId, expiresAtMs: view.expiresAtMs }, { now: openedAt + 200_000 });
    expect(html).toContain("Expires in 0:00");
  });

  it("in conferma mostra telefono, impronta e codice, e sceglie i permessi (AD-071)", () => {
    const html = pair(awaiting);

    expect(html).toContain("“Pixel 8” wants to connect");
    expect(html).toContain("Fingerprint");
    expect(html).toContain("0123 4567 89ab cdef");
    expect(html).toContain("Verification code");
    expect(html).toContain(">4812 0937<");
    expect(html).toContain("Your phone should show the same 8 digits.");
    expect(html).toContain("If they differ, decline.");
    // La sola scelta dei permessi, col valore predefinito acceso: «See and
    // answer my agents» e l'interruttore delle sessioni. Nessun secondo
    // passaggio, nessun foglio dei permessi separato.
    expect(html).toContain("See and answer my agents");
    expect(html).toContain("Also let this phone start new sessions");
    expect(html.match(/role="switch"[^>]*checked=""/g)).toHaveLength(2);
    expect(html).not.toContain("starts with no permissions");
    expect(html).not.toContain("totum controllers");
    expect(html).toContain(">Decline</button>");
    expect(html).toContain(">Codes match, connect</button>");
    expect(html).toContain("Expires in 0:58");
    // Il focus va al titolo; «Decline» precede il pulsante di conferma.
    expect(html).toMatch(/<h1 class="pairing__title pairing__title--phone" tabindex="-1"/);
    expect(html).not.toContain("autofocus");
    expect(html.indexOf(">Decline</button>")).toBeLessThan(html.indexOf(">Codes match, connect</button>"));
    // I pulsanti sono pronti.
    expect(html).not.toContain("disabled");
  });

  it("mentre la decisione è in corso i pulsanti e gli interruttori attendono", () => {
    const html = pair(awaiting, { busy: true });

    expect(html.match(/<button[^>]*disabled/g)).toHaveLength(2);
    expect(html.match(/role="switch"[^>]*disabled/g)).toHaveLength(2);
    expect(html).not.toContain("Connecting");
  });

  it("in scrittura dice che sta collegando e non accetta più decisioni", () => {
    const html = pair(committing);

    expect(html).toContain("“Pixel 8” wants to connect");
    expect(html).toContain("Connecting…");
    expect(html.match(/<button[^>]*disabled/g)).toHaveLength(2);
    // Il codice di verifica e la scelta dei permessi non servono più.
    expect(html).not.toContain("4812 0937");
    expect(html).not.toContain("See and answer my agents");
  });

  it("confermata: il telefono è collegato, coi permessi scelti", () => {
    const html = pair(confirmed);

    expect(html).toContain("Pixel 8 is connected");
    expect(html).toContain(
      "You'll find it in Connections, with the permissions you chose. You can change them there at any time.",
    );
    expect(html).toContain(">Open Connections</button>");
    expect(html).toContain(">Done</button>");
    expect(html).not.toContain(">New code</button>");
    expect(html).not.toContain(">Close</button>");
  });

  it("confermata senza aver visto il telefono non ne inventa il nome", () => {
    const html = pair({ state: "confirmed", pairingId: "x", name: null });

    expect(html).toContain("The phone is connected");
  });

  it("scaduta: lo dice in parole e offre un nuovo codice", () => {
    const html = pair(ended("expired", "expired"));

    expect(html).toContain("The code expired");
    expect(html).toContain("No phone connected within 2 minutes.");
    expect(html).toContain(">New code</button>");
    expect(html).toContain(">Close</button>");
    expect(html).not.toContain(">Done</button>");
  });

  it("il conflitto con un telefono già attivo lo nomina e offre «Revoke and pair again» (AD-070)", () => {
    const clashing = ended("failed", "alreadyPaired", "Pixel 8", conflict);
    const html = pair(clashing, { onRevokeAndPair: noop });

    expect(html).toContain("“Pixel 8” is already paired");
    expect(html).toContain("“Fabio's iPhone” on this computer has the same key. Revoke it to pair the phone again.");
    expect(html).toContain(">Revoke and pair again</button>");
    expect(html).toContain(">Close</button>");
    expect(html).not.toContain(">New code</button>");
    // Senza una via per revocare resta il codice nuovo.
    const plain = pair(clashing);
    expect(plain).toContain("“Pixel 8” is already paired");
    expect(plain).toContain(">New code</button>");
    expect(plain).not.toContain("Revoke and pair again");
    // Senza la voce che lo causa il conflitto non si fa vedere.
    expect(pair(ended("failed", "alreadyPaired", "Pixel 8"))).toContain("Pairing failed");
    // Annullata da questo computer.
    const here = pair(ended("cancelled", "cancelled"));
    expect(here).toContain("Pairing cancelled");
    expect(here).toContain("The pairing was cancelled from this computer.");
    expect(here).toContain(">New code</button>");
  });

  it("ogni fine della finestra ha il suo motivo in parole", () => {
    const cases: [PairingView, string, string | null][] = [
      [ended("cancelled", "localConfirmation", "Pixel 8"), "You declined “Pixel 8”", "No phone was paired."],
      [ended("cancelled", "controller", "Pixel 8"), "“Pixel 8” cancelled the pairing", "It gave up before you confirmed."],
      [ended("cancelled", "attempts"), "Too many wrong codes", "The phone ran out of attempts with a wrong code. Nothing was paired."],
      [ended("cancelled", "linkLost"), "The phone disconnected", "The connection dropped before the pairing was saved."],
      [ended("failed", "internal", "Pixel 8"), "Pairing failed", "The pairing could not be saved. Nothing was paired."],
      [ended("interrupted", null), "Pairing interrupted", "The daemon no longer has this pairing window."],
      // Un motivo sconosciuto è un guasto, non una storia.
      [ended("cancelled", "internal"), "Pairing failed", null],
      [ended("failed", null), "Pairing failed", null],
      // Senza nome i titoli restano sensati.
      [ended("cancelled", "localConfirmation"), "You declined the phone", null],
      [ended("cancelled", "controller"), "The phone cancelled the pairing", null],
    ];
    for (const [view, title, body] of cases) {
      const html = pair(view);
      expect(html, JSON.stringify(view)).toContain(title);
      if (body !== null) {
        expect(html, JSON.stringify(view)).toContain(body);
      }
      expect(html, JSON.stringify(view)).toContain(">New code</button>");
    }
  });
});

describe("prima dell'apertura", () => {
  function gate(daemon: DaemonView | null, overrides: Partial<Parameters<typeof Pairing>[0]> = {}) {
    return plain(
      renderToString(<Pairing {...handlers} daemon={daemon} opened={null} status={null} {...overrides} />),
    );
  }

  it("finché il processo non risponde prepara il codice", () => {
    const html = gate(null);

    expect(html).toContain("Preparing the code…");
    expect(html).not.toContain("Scan this code");
  });

  it("con il daemon fermo lo dice e non apre nulla; dove può, lo avvia da lì", () => {
    const html = gate(stopped);

    expect(html).toContain("Stopped");
    expect(html).toContain("Start the daemon to pair a phone. Pairing starts by itself as soon as it's running.");
    expect(html).not.toContain("Scan this code");
    expect(html).not.toContain("totum channel enable");
    // Senza un modo per avviare il daemon la finestra lo dice e basta; con
    // il modo — l'avvio di DA2 — il pulsante sta nella barra in fondo.
    expect(html).not.toContain(">Start daemon</button>");
    const withStart = gate(stopped, { onStart: noop });
    expect(withStart).toContain(">Start daemon</button>");
    expect(withStart.indexOf(">Start daemon</button>")).toBeGreaterThan(
      withStart.indexOf("scrollArea__fade--below"),
    );
  });

  it("col canale spento lo accende l'applicazione stessa, con un clic: nessun comando da terminale", () => {
    const off = { ...running(), channel: { state: "off" as const } };
    const html = gate(off, { onEnableChannel: noop });

    expect(html).toContain("The phone channel is off");
    expect(html).toContain("Phones reach this computer through the TLS channel, which is off.");
    // Il cambio riavvia il daemon: lo dice il riquadro, così un clic basta.
    expect(html).toContain("Turning it on restarts the daemon; phones reconnect on their own.");
    expect(html).toContain(">Turn on phone channel</button>");
    expect(html).toContain("Pairing starts by itself here as soon as the channel is on.");
    // Il pulsante sta nella barra fissa in fondo, dopo l'area che scorre.
    expect(html.indexOf(">Turn on phone channel</button>")).toBeGreaterThan(
      html.indexOf("scrollArea__fade--below"),
    );
    expect(html).not.toContain("totum channel enable");
    expect(html).not.toContain("Let phones connect over the network");
    expect(html).not.toContain("Scan this code");
    // Anche senza un modo per accenderlo — un chiamante che non lo passa —
    // il comando da terminale non torna: il riquadro resta e lo dice.
    const without = gate(off);
    expect(without).toContain("The phone channel is off");
    expect(without).not.toContain("totum channel enable");
    expect(without).not.toContain("<button");
  });

  it("mentre accende il canale la finestra segue il daemon: si ferma, si scrive, riparte", () => {
    const off = { ...running(), channel: { state: "off" as const } };
    // Il pulsante attende e la riga dice cosa sta succedendo.
    const turning = gate(off, { onEnableChannel: noop, channelBusy: true });
    expect(turning).toContain("Turning on the phone channel…");
    expect(turning).toContain('class="button button--primary" disabled="">Turn on phone channel</button>');
    // Il daemon che si ferma e riparte: la finestra resta sul riquadro del
    // canale, non passa al «daemon fermo».
    const stopping = gate({ state: "stopping" }, { onEnableChannel: noop, channelBusy: true });
    expect(stopping).toContain("Stopping the daemon…");
    expect(stopping).not.toContain("Start the daemon to pair a phone");
    const starting = gate({ state: "starting" }, { onEnableChannel: noop, channelBusy: true });
    expect(starting).toContain("Starting the daemon…");
    expect(starting).not.toContain("Start the daemon to pair a phone");
    expect(starting).not.toContain("Preparing the code");
    for (const busy of [stopping, starting]) {
      expect(busy).toContain("The phone channel is off");
      expect(busy).toContain('class="button button--primary" disabled="">Turn on phone channel</button>');
    }
  });

  it("un canale che non si accende lo dice nel riquadro, e il pulsante ritenta", () => {
    const off = { ...running(), channel: { state: "off" as const } };
    const failed = gate(off, {
      onEnableChannel: noop,
      channelError: { kind: "stateLocked", message: "state.lock: AlreadyRunning" },
    });

    // L'etichetta della categoria e il dettaglio tecnico, mai un codice grezzo.
    expect(failed).toContain("Totum's state is in use by another program");
    expect(failed).toContain("state.lock: AlreadyRunning");
    expect(failed).toContain('role="alert"');
    // Il pulsante è di nuovo acceso: è lui che ritenta.
    expect(failed).toContain(">Turn on phone channel</button>");
    expect(failed).not.toContain('disabled="">Turn on phone channel');
    // L'errore sta nel riquadro del canale, non nell'avviso in alto della
    // finestra: è lì che si corregge.
    expect(failed.indexOf('role="alert"')).toBeGreaterThan(failed.indexOf("pairing-channel-title"));
  });

  it("senza «Close» quando la finestra ha già un altro modo di uscire", () => {
    const expired = ended("expired", "expired");
    const embedded = pair(expired, { closable: false });
    expect(embedded).toContain(">New code</button>");
    expect(embedded).not.toContain(">Close</button>");
    // Il «Done» dell'associazione riuscita resta: è lui a concludere.
    expect(pair(confirmed, { closable: false })).toContain(">Done</button>");
    // Di default la finestra di pairing ha il suo «Close».
    expect(pair(expired)).toContain(">Close</button>");
  });

  it("un rifiuto dell'apertura si legge dal suo motivo", () => {
    const html = gate(running(), {
      error: { kind: "pairing", reason: "unavailable", message: "servizio non disponibile" },
    });

    expect(html).toContain("Pairing is not available on this daemon");
    expect(html).toContain("servizio non disponibile");
    expect(html).toContain(">New code</button>");
    expect(html).toContain(">Close</button>");
    expect(html).toContain('role="alert"');
  });

  it("una finestra già aperta non blocca mai: si annulla e si apre una nuova (AD-070)", () => {
    const html = gate(running(), {
      error: { kind: "pairing", reason: "alreadyOpen", message: "una finestra di pairing è già viva" },
      onReplace: noop,
    });

    expect(html).toContain("A pairing is already in progress");
    expect(html).toContain(
      "A phone is waiting for a confirmation given elsewhere, or a pairing is being saved.",
    );
    expect(html).toContain("You can cancel it and get a new code.");
    expect(html).toContain(">Cancel it and get a new code</button>");
    // Il «New code» tornerebbe lo stesso rifiuto: non c'è.
    expect(html).not.toContain(">New code</button>");
    // Il riquadro, non l'avviso in alto: l'errore non si corregge, si aggira.
    expect(html).not.toContain('role="alert"');
    // Senza un modo per annullare resta l'avviso col suo motivo.
    const stuck = gate(running(), {
      error: { kind: "pairing", reason: "alreadyOpen", message: "una finestra di pairing è già viva" },
    });
    expect(stuck).toContain("A pairing is already in progress");
    expect(stuck).toContain('role="alert"');
    expect(stuck).not.toContain("Cancel it and get a new code");
  });
});

describe("finestra di pairing in un'altra lingua", () => {
  it("renderizza i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = pair(awaiting);

    expect(html).toContain("“Pixel 8” vuole collegarsi");
    expect(html).toContain(">Rifiuta</button>");
    expect(html).toContain(">I codici coincidono, collega</button>");
    const expired = pair(ended("expired", "expired"));
    expect(expired).toContain("Il codice è scaduto");
    expect(expired).toContain(">Nuovo codice</button>");
    const scan = pair({ state: "listening", pairingId: "x", expiresAtMs: opened().expiresAtMs });
    expect(scan).toContain("Scansiona questo codice con Totum");
    expect(scan).toContain("Scade fra 1:27");
  });
});
