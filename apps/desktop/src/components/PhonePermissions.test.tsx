// I permessi di un telefono già associato (AD-071): dalla tabella «Phones»,
// «Edit permissions…» apre lo stesso controllo del foglio di pairing — i due
// interruttori, con la scelta corrente — e la modifica vale a caldo, senza
// fermare il daemon; «Rename…» cambia il nome. Il controller di prova locale e
// un telefono revocato non hanno né l'uno né l'altro.

import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { activePhone, fullPhone, localTest, pendingPhone, revokedPhone } from "../daemon/fixtures";
import type { ControllerEntry } from "../daemon/types";
import i18n from "../i18n";
import { plain } from "../testutils";
import { GrantsControl } from "./GrantsControl";
import { PermissionsDialog } from "./PermissionsDialog";
import { PhoneRow } from "./PhoneRow";
import { RenameDialog } from "./RenameDialog";

const noop = () => {};

/** Un telefono con permessi concessi dalla riga di comando: classe `medium`. */
const custom: ControllerEntry = { ...fullPhone, maxClass: "medium" };

function row(phone: ControllerEntry, busy = false) {
  return plain(
    renderToString(
      <PhoneRow phone={phone} busy={busy} onRevoke={noop} onEditPermissions={noop} onRename={noop} locale="en" />,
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

describe("permessi e nome di un telefono", () => {
  it("un telefono attivo offre «Edit permissions…» e «Rename…», mai il comando da terminale", () => {
    const html = row(activePhone);
    expect(count(html, ">Edit permissions…</button>")).toBe(1);
    expect(count(html, ">Rename…</button>")).toBe(1);
    expect(html).toContain(">Revoke</button>");
    // Anche una voce in attesa del telefono: i permessi scelti si possono già cambiare.
    expect(row(pendingPhone)).toContain(">Edit permissions…</button>");
  });

  it("un telefono revocato e il controller di prova locale non li offrono", () => {
    for (const phone of [revokedPhone, localTest]) {
      expect(row(phone)).not.toContain("Edit permissions");
      expect(row(phone)).not.toContain(">Rename…</button>");
    }
  });

  it("un'azione in corso spegne anche questi pulsanti", () => {
    const html = row(activePhone, true);
    expect(html).toContain('class="linkbutton linkbutton--accent" disabled="">Edit permissions…</button>');
    expect(html).toContain('class="linkbutton" disabled="">Rename…</button>');
  });

  it("il foglio dei permessi mostra i due interruttori con la scelta del telefono e dice che vale subito", () => {
    const html = plain(
      renderToString(<PermissionsDialog phone={activePhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(html).toContain('role="dialog"');
    expect(html).toContain("Permissions for “Fabio's iPhone”");
    expect(html).toContain("See and answer my agents");
    expect(html).toContain("Also let this phone start new sessions");
    // «See and answer» acceso (hub, approvazioni e risposte), l'avvio spento
    // ma acceso-spento liberamente: il primo lo consente.
    expect(html).toMatch(/-see" class="switch" checked=""/);
    expect(html).toMatch(/<input type="checkbox" role="switch" id="[^"]+-start" class="switch"\/>/);
    expect(html).not.toMatch(/-start" class="switch" checked/);
    expect(html).toContain("Applies right away. The daemon keeps running and the phone reconnects on its own.");
    expect(html).not.toContain("restart");
    expect(html).toContain(">Save</button>");
    expect(html).toContain(">Cancel</button>");
    // I permessi predefiniti: entrambi accesi.
    const full = plain(
      renderToString(<PermissionsDialog phone={fullPhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(full).toMatch(/-see" class="switch" checked=""/);
    expect(full).toMatch(/-start" class="switch" checked=""/);
  });

  it("i permessi concessi dalla riga di comando producono l'avviso che salvarli li sostituisce", () => {
    const html = plain(
      renderToString(<PermissionsDialog phone={custom} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(html).toContain('role="alert"');
    expect(html).toContain(
      "This phone has permissions granted from the command line. Saving replaces them with the choice above.",
    );
    const plainPhone = plain(
      renderToString(<PermissionsDialog phone={fullPhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(plainPhone).not.toContain("granted from the command line");
  });

  it("un'azione in corso tiene spenti i pulsanti del foglio", () => {
    const html = plain(
      renderToString(<PermissionsDialog phone={fullPhone} busy={true} onConfirm={noop} onCancel={noop} />),
    );
    expect(html).toContain('class="button button--primary" disabled="">Save</button>');
    expect(html).toContain('class="button" disabled="">Cancel</button>');
    expect(html.match(/class="switch"[^>]*disabled=""/g)).toHaveLength(2);
  });

  it("spegnere «See and answer» spegne anche l'avvio delle sessioni", () => {
    const html = plain(renderToString(<GrantsControl choice={{ seeAndAnswer: false, startSessions: true }} onChange={noop} />));
    // Il primo spento; il secondo non può stare acceso e resta spento.
    expect(html).not.toMatch(/-see" class="switch" checked/);
    expect(html).toMatch(/-start" class="switch" disabled=""/);
    expect(html).not.toMatch(/-start" class="switch" checked/);
  });

  it("il dialogo del nome parte dal nome del telefono e non salva un nome vuoto o identico", () => {
    const html = plain(
      renderToString(<RenameDialog phone={activePhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(html).toContain('role="dialog"');
    expect(html).toContain("Rename “Fabio's iPhone”");
    expect(html).toContain('value="Fabio\'s iPhone"');
    expect(html).toContain(">Save</button>");
    // Il nome identico a quello attuale non si salva.
    expect(html).toContain('class="button button--primary" disabled="">Save</button>');
    expect(html).toContain(">Cancel</button>");
    // Un errore della modifica sta dentro il dialogo.
    const failed = plain(
      renderToString(
        <RenameDialog
          phone={activePhone}
          busy={false}
          error={{ kind: "internal", message: "dettaglio" }}
          onConfirm={noop}
          onCancel={noop}
        />,
      ),
    );
    expect(failed).toContain('role="alert"');
    expect(failed).toContain("Something went wrong");
  });
});

describe("permessi e nome di un telefono in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = row(fullPhone);
    expect(html).toContain(">Modifica i permessi…</button>");
    expect(html).toContain(">Rinomina…</button>");
    const dialog = plain(
      renderToString(<PermissionsDialog phone={fullPhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    for (const text of [
      "Permessi di «Fabio's iPhone»",
      "Vedi e rispondi ai miei agenti",
      "Consenti anche a questo telefono di avviare nuove sessioni",
      "Vale subito. Il daemon resta in esecuzione e il telefono si ricollega da solo.",
      ">Salva</button>",
      ">Annulla</button>",
    ]) {
      expect(dialog, text).toContain(text);
    }
    const renamed = plain(
      renderToString(<RenameDialog phone={fullPhone} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(renamed).toContain("Rinomina «Fabio's iPhone»");
    expect(renamed).toContain(">Salva</button>");
  });
});
