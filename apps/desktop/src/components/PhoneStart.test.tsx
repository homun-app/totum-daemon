// L'avvio delle sessioni dal telefono (N6, AD-059): nella tabella dei telefoni
// un telefono attivo può ricevere l'azione `startSession`, che è un ampliamento
// dei grant e chiede una conferma esplicita; chi l'ha la mostra fra i permessi e
// può perderla. Il controller di prova locale ha grant fissi e un telefono
// revocato non ha più nulla da concedere.

import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { activePhone, localTest, revokedPhone, running } from "../daemon/fixtures";
import type { ControllerEntry } from "../daemon/types";
import i18n from "../i18n";
import { plain } from "../testutils";
import { Connections } from "./Connections";
import { PhoneRow } from "./PhoneRow";
import { StartSessionsDialog } from "./StartSessionsDialog";

const noop = () => {};

/** Un telefono che ha l'azione `startSession`. */
const starter: ControllerEntry = { ...activePhone, actions: ["startSession"] };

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

function row(phone: ControllerEntry) {
  return plain(
    renderToString(
      <PhoneRow
        phone={phone}
        confirming={false}
        busy={false}
        onRevoke={noop}
        onConfirm={noop}
        onCancel={noop}
        onAllowStart={noop}
        onWithholdStart={noop}
      />,
    ),
  );
}

/** Il foglio: concedere l'azione oppure toglierla. */
function dialog(phone: ControllerEntry, withholding: boolean, daemonRunning = true, busy = false) {
  return plain(
    renderToString(
      <StartSessionsDialog
        phone={phone}
        withholding={withholding}
        running={daemonRunning}
        busy={busy}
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

describe("avvio delle sessioni dal telefono", () => {
  it("un telefono attivo può ricevere l'azione, e chi l'ha la mostra fra i permessi", () => {
    const plainPhone = row(activePhone);
    expect(plainPhone).toContain(">Allow starting sessions…</button>");
    expect(plainPhone).not.toContain("Can start sessions");
    expect(plainPhone).not.toContain("Don't allow starting sessions");
    const allowed = row(starter);
    // L'azione è parte dei permessi: sta dopo il dove e il cosa.
    expect(allowed.indexOf("Whole hub")).toBeLessThan(allowed.indexOf("Can start sessions"));
    expect(allowed.indexOf("Can start sessions")).toBeLessThan(
      allowed.indexOf(">Don't allow starting sessions…</button>"),
    );
    expect(allowed).not.toContain(">Allow starting sessions…</button>");
    expect(allowed).toContain(">Revoke</button>");
  });

  it("un telefono revocato e il controller di prova locale non la ricevono", () => {
    expect(row(revokedPhone)).not.toContain("starting sessions");
    expect(row(localTest)).not.toContain("starting sessions");
    expect(row({ ...localTest, actions: ["startSession"] })).not.toContain("starting sessions");
  });

  it("la conferma di concedere è un ampliamento e dice che il daemon riparte", () => {
    const html = dialog(activePhone, false);
    expect(html).toContain('role="dialog"');
    expect(html).toContain("Let “Fabio's iPhone” start sessions?");
    expect(html).toContain(
      "The phone can start new agent sessions in the folders listed in Projects, among the ones it is allowed to see.",
    );
    expect(html).toContain("Every start counts as a high-risk action.");
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(html).toContain('class="button button--primary">Allow</button>');
    expect(html).toContain(">Cancel</button>");
    // Con il daemon fermo vale dal prossimo avvio.
    const halted = dialog(activePhone, false, false);
    expect(halted).toContain("It applies the next time the daemon starts.");
    expect(halted).not.toContain("reconnect");
  });

  it("la conferma di togliere l'azione è una riduzione, rossa, e anche lei riavvia il daemon", () => {
    const html = dialog(starter, true);
    expect(html).toContain("Stop “Fabio's iPhone” from starting sessions?");
    expect(html).toContain(
      "The phone can no longer start agent sessions from this computer. Sessions already started keep going.",
    );
    expect(html).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(html).toContain('class="button button--danger">Don\'t allow</button>');
    expect(html).toContain(">Cancel</button>");
  });

  it("un'azione in corso tiene spenti i pulsanti del foglio", () => {
    const html = dialog(activePhone, false, true, true);
    expect(html).toContain('class="button button--primary" disabled="">Allow</button>');
    expect(html).toContain('class="button" disabled="">Cancel</button>');
    const off = dialog(starter, true, true, true);
    expect(html).not.toContain("Stop “Fabio's iPhone”");
    expect(off).toContain('class="button button--danger" disabled="">Don\'t allow</button>');
  });

  it("la pagina Connections offre l'azione soltanto ai telefoni attivi che non sono il controller di prova", () => {
    const html = plain(
      renderToString(
        <Connections
          view={running()}
          controllers={{ grantRevision: 1, controllers: [activePhone, starter, revokedPhone, localTest], truncated: false }}
          {...handlers}
        />,
      ),
    );
    expect(count(html, ">Allow starting sessions…</button>")).toBe(1);
    expect(count(html, ">Don't allow starting sessions…</button>")).toBe(1);
    expect(count(html, "Can start sessions")).toBe(1);
    // Con un'azione in corso anche questi pulsanti attendono.
    const busy = plain(
      renderToString(
        <Connections
          view={running()}
          controllers={{ grantRevision: 1, controllers: [activePhone], truncated: false }}
          {...handlers}
          busy={true}
        />,
      ),
    );
    expect(busy).toContain('class="linkbutton" disabled="">Allow starting sessions…</button>');
  });
});

describe("avvio delle sessioni dal telefono in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const allowed = row(starter);
    expect(allowed).toContain("Può avviare sessioni");
    expect(allowed).toContain(">Non consentire l'avvio di sessioni…</button>");
    const plainPhone = row(activePhone);
    expect(plainPhone).toContain(">Consenti l'avvio di sessioni…</button>");
    for (const text of [
      "Permettere a “Fabio's iPhone” di avviare sessioni?",
      "Il telefono può avviare nuove sessioni degli agenti nelle cartelle elencate in Progetti, fra quelle che può vedere.",
      "Ogni avvio conta come azione a rischio alto.",
      "Il daemon si riavvia per applicare la modifica. I telefoni si ricollegano da soli.",
      ">Consenti</button>",
      ">Annulla</button>",
    ]) {
      expect(dialog(activePhone, false), text).toContain(text);
    }
    for (const text of [
      "Impedire a “Fabio's iPhone” di avviare sessioni?",
      "Le sessioni già avviate continuano.",
      ">Non consentire</button>",
    ]) {
      expect(dialog(starter, true), text).toContain(text);
    }
  });
});
