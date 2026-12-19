import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { running, stopped } from "../daemon/fixtures";
import i18n from "../i18n";
import { initial } from "../settings/fixtures";
import {
  NOW,
  available,
  checking,
  downloading,
  downloadingUnknown,
  failed,
  idle,
  installAgain,
  installing,
  ready,
  unavailable,
} from "../updates/fixtures";
import type { UpdateView } from "../updates/types";
import { plain } from "../testutils";
import { Updates, type UpdatesProps } from "./Updates";

const noop = () => {};

const handlers = {
  updates: initial.updates,
  daemon: stopped,
  locked: false,
  now: NOW,
  onChannel: noop,
  onAutoDownload: noop,
  onCheck: noop,
  onDownload: noop,
  onInstall: noop,
};

/** La sezione con la vista data. */
function section(view: UpdateView | null, overrides: Partial<UpdatesProps> = {}) {
  return plain(renderToString(<Updates view={view} {...handlers} {...overrides} />));
}

/** L'interruttore con quell'identificativo: acceso e modificabile. */
function switchState(html: string, id: string): { checked: boolean; disabled: boolean } {
  const match = html.match(new RegExp(`id="${id}" class="switch"[^>]*>`));
  if (match === null) {
    throw new Error(`nessun interruttore ${id}`);
  }
  return { checked: match[0].includes('checked=""'), disabled: match[0].includes('disabled=""') };
}

/** La voce del canale con quel valore: scelta e modificabile. */
function radioState(html: string, value: string): { checked: boolean; disabled: boolean } {
  const match = html.match(new RegExp(`class="segment__input"[^>]*value="${value}"[^>]*/?>`));
  if (match === null) {
    throw new Error(`nessuna voce ${value}`);
  }
  return { checked: match[0].includes('checked=""'), disabled: match[0].includes('disabled=""') };
}

/** Il pulsante con quel testo: spento o no. Il primo che trova. */
function button(html: string, text: string): { disabled: boolean; primary: boolean } {
  const match = html.match(new RegExp(`<button type="button" class="([^"]*)"[^>]*>${text}</button>`));
  if (match === null || match[1] === undefined) {
    throw new Error(`nessun pulsante ${text}`);
  }
  return { disabled: match[0].includes('disabled=""'), primary: match[1].includes("button--primary") };
}

const INSTALLED = "Installed 0.1.0";

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("sezione Updates delle impostazioni (DA7d)", () => {
  it("prima della prima risposta del processo mostra soltanto il titolo", () => {
    const html = section(null);
    expect(html).toContain(">Updates</h2>");
    expect(html).not.toContain(INSTALLED);
    expect(html).not.toContain("Check now");
    expect(html).not.toContain("Stable");
  });

  it("da dove non si controlla lo dice, per ogni motivo, senza comandi", () => {
    for (const [reason, text] of [
      ["notInstalled", "Updates are available in the installed app."],
      ["diskImage", "Move Totum to the Applications folder to enable updates."],
      ["translocated", "Move Totum to the Applications folder to enable updates."],
      ["notApplications", "Move Totum to the Applications folder to enable updates."],
      ["noKey", "Update checks are off in this build."],
    ] as const) {
      const html = section(unavailable(reason));
      expect(html, reason).toContain(text);
      expect(html, reason).toContain(INSTALLED);
      for (const absent of ["Check now", "Download updates automatically", ">Stable", "never checked"]) {
        expect(html, `${reason}: ${absent}`).not.toContain(absent);
      }
    }
  });

  it("quieta: la versione installata, l'ultimo controllo e «Check now»", () => {
    const html = section(idle());
    expect(html).toContain(`${INSTALLED} · checked 10 minutes ago`);
    expect(button(html, "Check now").disabled).toBe(false);
    expect(switchState(html, "updates-automatic")).toEqual({ checked: true, disabled: false });
    expect(radioState(html, "stable")).toEqual({ checked: true, disabled: false });
    expect(radioState(html, "beta")).toEqual({ checked: false, disabled: false });
    // Mai controllato.
    expect(section(idle(null))).toContain(`${INSTALLED} · never checked`);
    // Le preferenze, non la vista, decidono l'interruttore del download.
    const manual = section(idle(), { updates: { channel: "stable", autoDownload: false } });
    expect(switchState(manual, "updates-automatic").checked).toBe(false);
    // I comandi seguono le preferenze, non la vista: subito dopo il cambio di
    // canale, prima che il controllo del canale nuovo risponda, è la scelta
    // dell'utente quella in rilievo.
    const switched = section(idle(), { updates: { channel: "beta", autoDownload: true } });
    expect(radioState(switched, "beta").checked).toBe(true);
    expect(radioState(switched, "stable").checked).toBe(false);
    for (const absent of ["is ready", "is available", "Restart to update", ">Download</button>"]) {
      expect(html, absent).not.toContain(absent);
    }
  });

  it("mentre controlla lo dice e «Check now» attende", () => {
    const html = section(checking);
    expect(html).toContain(`${INSTALLED} · Checking…`);
    expect(button(html, "Check now").disabled).toBe(true);
  });

  it("un aggiornamento disponibile si offre con «Download»", () => {
    const html = section(available);
    expect(html).toContain("Version 1.2.0 is available");
    expect(button(html, "Download")).toEqual({ disabled: false, primary: false });
    expect(html).not.toContain("Restart to update");
    expect(html).not.toContain("Downloaded and verified");
    expect(html).toContain(`${INSTALLED} · checked 10 minutes ago`);
  });

  it("il download mostra la percentuale con la barra, o i megabyte senza la dimensione", () => {
    const html = section(downloading);
    expect(html).toContain("Downloading version 1.2.0… 42%");
    expect(html).toContain('role="progressbar"');
    expect(html).toContain('aria-valuenow="42"');
    expect(button(html, "Check now").disabled).toBe(true);
    const unknown = section(downloadingUnknown);
    expect(unknown).toContain("Downloading version 1.2.0… 13.0 MB");
    expect(unknown).not.toContain("role=\"progressbar\"");
    expect(unknown).not.toContain("%");
  });

  it("un pacchetto pronto ha il riquadro della bozza con «Restart to update»", () => {
    const html = section(ready());
    expect(html).toContain("Version 1.2.0 is ready");
    expect(html).toContain("Downloaded and verified. The daemon restarts too; phones reconnect on their own.");
    expect(button(html, "Restart to update")).toEqual({ disabled: false, primary: true });
    expect(html).toContain('role="status"');
    expect(html).not.toContain(">Download</button>");
    expect(html.indexOf("is ready")).toBeLessThan(html.indexOf("Download updates automatically"));
  });

  it("mentre installa lo dice e tutto attende", () => {
    const html = section(installing);
    expect(html).toContain("Installing the update… Totum restarts on its own.");
    expect(switchState(html, "updates-automatic").disabled).toBe(true);
    expect(radioState(html, "beta").disabled).toBe(true);
    expect(button(html, "Check now").disabled).toBe(true);
    expect(html).not.toContain("Restart to update");
  });

  it("ogni fallimento ha la sua frase, mai un codice, e offre ciò che si può rifare", () => {
    for (const [kind, text] of [
      ["network", "Can't reach the update server. Check your connection and try again."],
      ["unverified", "The update couldn't be verified, so nothing was installed."],
      ["daemonNotStopped", "The daemon didn't stop. Nothing was installed."],
      ["installFailed", "The update couldn't be installed. Totum keeps running this version."],
      ["authentication", "The update needs your password to install."],
      ["unsupported", "Updates aren't available for this system."],
      ["internal", "The update didn't complete. Try again."],
    ] as const) {
      const html = section(failed(kind));
      expect(html, kind).toContain(text);
      expect(html, kind).toContain('role="alert"');
      // Il dettaglio tecnico resta nel processo.
      expect(html, kind).not.toContain("dettaglio tecnico");
      expect(html, kind).not.toContain(kind);
      expect(button(html, "Check now").disabled).toBe(false);
    }
    // Dopo un download fallito si offre «Download»; dopo un'installazione
    // fallita «Restart to update», col riquadro del pacchetto pronto.
    const download = section(failed("network", { action: "download", update: { version: "1.2.0", date: null } }));
    expect(download).toContain("Version 1.2.0 is available");
    expect(button(download, "Download").disabled).toBe(false);
    expect(download).not.toContain("Restart to update");
    const install = section(failed("installFailed", installAgain));
    expect(install).toContain("Version 1.2.0 is ready");
    expect(button(install, "Restart to update").disabled).toBe(false);
    expect(install.indexOf("role=\"alert\"")).toBeLessThan(install.indexOf("is ready"));
  });

  it("il canale è quello delle preferenze, e chi sta su una Beta lo sa", () => {
    const beta = section(ready(), { updates: { channel: "beta", autoDownload: true } });
    expect(radioState(beta, "beta").checked).toBe(true);
    expect(radioState(beta, "stable").checked).toBe(false);
    expect(beta).not.toContain("You're on a Beta");
    // Una versione con un pre-rilascio, sul canale Stable: la riga della bozza.
    const preRelease = section({ ...ready(), currentVersion: "1.2.0-beta.1" });
    expect(preRelease).toContain("You're on a Beta. You'll move to Stable with the next Stable release.");
    const onBeta = { updates: { channel: "beta", autoDownload: true } as const, daemon: null, locked: false };
    expect(section({ ...ready(), currentVersion: "1.2.0-beta.1" }, onBeta)).not.toContain("You're on a Beta");
  });

  it("un daemon di un'altra versione lo dice", () => {
    const newer = { ...running(), hubVersion: "0.2.0" };
    const html = section(ready(), { daemon: newer });
    expect(html).toContain("Daemon version 0.2.0 doesn't match. Restart Totum to update it.");
    expect(section(ready(), { daemon: running() })).not.toContain("doesn't match");
    expect(section(ready(), { daemon: null })).not.toContain("doesn't match");
  });

  it("un'azione lunga della pagina spegne i comandi della sezione", () => {
    const html = section(ready(), { locked: true });
    expect(switchState(html, "updates-automatic").disabled).toBe(true);
    expect(radioState(html, "stable").disabled).toBe(true);
    expect(button(html, "Check now").disabled).toBe(true);
    expect(button(html, "Restart to update").disabled).toBe(true);
  });

  it("renderizza i testi dell'altra lingua inclusa", async () => {
    await i18n.changeLanguage("it");
    const html = section(ready());
    for (const text of [
      ">Aggiornamenti</h2>",
      "Installata 0.1.0 · controllato 10 minuti fa",
      "Controlla ora",
      "La versione 1.2.0 è pronta",
      "Scaricata e verificata. Si riavvia anche il daemon; i telefoni si ricollegano da soli.",
      ">Riavvia per aggiornare</button>",
      "Scarica gli aggiornamenti automaticamente",
      ">Stable</span>",
      ">Beta</span>",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain("Restart to update");
  });
});
