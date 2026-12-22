import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import {
  agentMissing,
  bundled,
  failed,
  foreign,
  legacy,
  off,
  on,
  partial,
  requiresApproval,
  development,
} from "../autostart/fixtures";
import { running, stopped } from "../daemon/fixtures";
import i18n from "../i18n";
import { initial, italian, systemEnglish, systemItalian } from "../settings/fixtures";
import { idle, installing } from "../updates/fixtures";
import type { SettingsView } from "../settings/types";
import { plain } from "../testutils";
import { ChannelDialog } from "./ChannelDialog";
import { ResetDialog } from "./ResetDialog";
import { Settings, type SettingsProps } from "./Settings";

const noop = () => {};

const handlers: Omit<SettingsProps, "settings"> = {
  view: running(),
  channel: { enabled: true, port: 7777 },
  autostart: on,
  autostartBusy: false,
  busy: null,
  daemonBusy: false,
  error: null,
  outcome: null,
  onNavigate: noop,
  onLanguage: noop,
  onAppearance: noop,
  onNotifications: noop,
  onAutostart: noop,
  onOpenLoginItems: noop,
  onShowWelcome: noop,
  permission: "authorized",
  permissionBusy: false,
  onAllowNotifications: noop,
  onOpenNotificationSettings: noop,
  onChannel: noop,
  onRestart: noop,
  onReset: noop,
  onUninstall: noop,
  cliTool: null,
  cliToolBusy: false,
  onInstallCliTool: noop,
  uninstall: null,
  update: null,
  onUpdateChannel: noop,
  onAutoDownload: noop,
  onCheckUpdates: noop,
  onDownloadUpdate: noop,
  onInstallUpdate: noop,
  onDismissError: noop,
  onDismissOutcome: noop,
};

/** La pagina con le preferenze date e un daemon in esecuzione col canale acceso. */
function page(settings: SettingsView, overrides: Partial<SettingsProps> = {}) {
  return plain(renderToString(<Settings settings={settings} {...handlers} {...overrides} />));
}

/** L'interruttore con quell'identificativo: acceso e modificabile. */
function switchState(html: string, id: string): { checked: boolean; disabled: boolean } {
  const match = html.match(new RegExp(`id="${id}" class="switch"[^>]*>`));
  if (match === null) {
    throw new Error(`nessun interruttore ${id}`);
  }
  return { checked: match[0].includes('checked=""'), disabled: match[0].includes('disabled=""') };
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("pagina delle impostazioni", () => {
  it("mostra le sezioni della specifica e niente di ciò che appartiene ad altri passi", () => {
    const html = page(initial);
    for (const text of [
      ">Settings</h1>",
      "Language",
      "App language",
      "Use the system language when it's installed",
      "English",
      "Italiano",
      "General",
      "Appearance",
      "System",
      "Light",
      "Dark",
      "Notifications",
      "Allow notifications",
      "So you know when a phone wants to connect",
      "Allowed</span>",
      "A phone wants to connect",
      "Always on: pairing needs you here",
      "An agent won't start",
      "The daemon stopped",
      "Daemon and channel",
      "Let phones connect over the network",
      "Restart daemon",
      "Reset",
      "Reset this computer's identity",
      "Unpairs every phone. Can't be undone.",
      ">Reset…</button>",
    ]) {
      expect(html, text).toContain(text);
    }
    // Da DA5 General ha l'avvio al login e «Show the welcome again».
    for (const text of ["Start Totum at login", "Keeps your phone in touch after a restart", ">Show the welcome again</button>"]) {
      expect(html, text).toContain(text);
    }
    // Da DA6, accanto al reset, «Uninstall Totum».
    for (const text of ["Uninstall Totum", "Daemon, login item, hooks and data", ">Uninstall…</button>"]) {
      expect(html, text).toContain(text);
    }
    // Da DA7d la sezione Updates c'è; niente lingue da scaricare, che
    // appartengono a un altro passo. Il foglio della disinstallazione non è
    // aperto.
    expect(html).toContain(">Updates</h2>");
    for (const absent of ["Uninstall Totum?", "Choose what to remove", "Built in"]) {
      expect(html, absent).not.toContain(absent);
    }
    // Prima della prima risposta del processo la sezione ha soltanto il titolo:
    // la versione installata, «Check now» e i comandi arrivano con la vista.
    for (const absent of [
      "Check now",
      ">Download</button>",
      "Installed ",
      "Download updates automatically",
      ">Stable</span>",
    ]) {
      expect(html, absent).not.toContain(absent);
    }
    // Con la vista: la riga della versione installata e i comandi, dopo
    // «Daemon and channel» come nella bozza.
    const withView = page(initial, { update: idle() });
    expect(withView).toContain("Installed 0.1.0 · checked 10 minutes ago");
    expect(withView).toContain("Download updates automatically");
    expect(withView).toContain(">Stable</span>");
    expect(withView.indexOf(">Daemon and channel</h2>")).toBeLessThan(withView.indexOf(">Updates</h2>"));
    // Un'installazione in corso è l'azione lunga `update` della pagina, che la
    // finestra dichiara: attende anche ciò che tocca il daemon.
    const installingPage = page(initial, { update: installing, view: running(), busy: "update" });
    expect(installingPage).toContain("Installing the update… Totum restarts on its own.");
    expect(installingPage).toMatch(/class="button button--small" disabled="">Restart<\/button>/);
    expect(switchState(installingPage, "channel-network").disabled).toBe(true);
    // La barra laterale ha le cinque pagine, con quella corrente in rilievo.
    expect(html).toContain(">Connections</button>");
    expect(html).toContain(">What's new</button>");
    expect(html).toContain(">Diagnostics</button>");
    expect(html).toContain(">Settings</button>");
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
    expect(html).toContain('aria-label="Pages"');
    // Nessun dialogo aperto, nessun esito.
    expect(html).not.toContain('role="dialog"');
    expect(html).not.toContain("Identity reset");
  });

  it("le notifiche seguono le preferenze e quella del telefono resta sempre accesa", () => {
    const off = page({ ...initial, notifications: { agentWontStart: false, daemonStopped: false } });
    // Sempre accesa e non modificabile: l'attributo lo dice.
    expect(switchState(off, "notification-phone")).toEqual({ checked: true, disabled: true });
    expect(switchState(off, "notification-agent")).toEqual({ checked: false, disabled: false });
    expect(switchState(off, "notification-daemon")).toEqual({ checked: false, disabled: false });

    const on = page(initial);
    expect(switchState(on, "notification-phone")).toEqual({ checked: true, disabled: true });
    expect(switchState(on, "notification-agent")).toEqual({ checked: true, disabled: false });
    expect(switchState(on, "notification-daemon")).toEqual({ checked: true, disabled: false });
  });

  it("la lingua: il selettore mostra quella scelta e, con quella di sistema, quella in uso", () => {
    const english = page(initial);
    expect(english).toMatch(/<option value="en" selected="">English<\/option>/);
    expect(english).not.toContain('value="it" selected');
    expect(switchState(english, "system-language").checked).toBe(false);
    expect(english).not.toContain("System language:");

    const chosen = page(italian);
    expect(chosen).toMatch(/<option value="it" selected="">Italiano<\/option>/);
    expect(chosen).not.toContain('value="en" selected');
    expect(switchState(chosen, "system-language").checked).toBe(false);

    // Di sistema inclusa: interruttore acceso, selettore sulla lingua in uso
    // e la nota che lo dice.
    const system = page(systemItalian);
    expect(switchState(system, "system-language").checked).toBe(true);
    expect(system).toMatch(/<option value="it" selected="">Italiano<\/option>/);
    expect(system).toContain("System language: Italiano");
    expect(system).not.toContain("isn't available");

    // Di sistema non inclusa: inglese, e la nota che lo dice.
    const missing = page(systemEnglish);
    expect(switchState(missing, "system-language").checked).toBe(true);
    expect(missing).toMatch(/<option value="en" selected="">English<\/option>/);
    expect(missing).toContain("Totum isn't available in your system language yet: English is used.");
    expect(missing).not.toContain("System language:");
  });

  it("l'aspetto scelto è la voce in rilievo", () => {
    expect(page(initial)).toMatch(/checked="" value="system"/);
    expect(page({ ...initial, appearance: "light" })).toMatch(/checked="" value="light"/);
    const dark = page(italian);
    expect(dark).toMatch(/checked="" value="dark"/);
    expect(dark).not.toMatch(/checked="" value="system"/);
    expect(dark).toContain('role="radiogroup"');
  });

  it("l'ascolto mostra la porta quando è acceso e la conferma dice se il daemon si riavvia", () => {
    const on = page(initial, { channel: { enabled: true, port: 7777 } });
    expect(on).toContain("TLS channel on port 7777");
    expect(switchState(on, "channel-network")).toEqual({ checked: true, disabled: false });
    const off = page(initial, { channel: { enabled: false, port: 7777 } });
    expect(off).not.toContain("TLS channel on port");
    expect(switchState(off, "channel-network")).toEqual({ checked: false, disabled: false });
    // Non letto: spento e inattivo.
    expect(switchState(page(initial, { channel: null }), "channel-network")).toEqual({ checked: false, disabled: true });

    // Col daemon in esecuzione la modifica lo riavvia.
    const runningDialog = plain(
      renderToString(<ChannelDialog enabled running busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(runningDialog).toContain("Turn on the phone channel?");
    expect(runningDialog).toContain("Phones on your network can connect to this computer.");
    expect(runningDialog).toContain("The daemon restarts to apply this. Phones reconnect on their own.");
    expect(runningDialog).toContain(">Turn on</button>");
    expect(runningDialog).toContain(">Cancel</button>");
    // A daemon fermo vale dal prossimo avvio.
    const stoppedDialog = plain(
      renderToString(<ChannelDialog enabled={false} running={false} busy={false} onConfirm={noop} onCancel={noop} />),
    );
    expect(stoppedDialog).toContain("Turn off the phone channel?");
    expect(stoppedDialog).toContain("Paired phones can't connect until you turn it on again.");
    expect(stoppedDialog).toContain("It applies the next time the daemon starts.");
    expect(stoppedDialog).toContain(">Turn off</button>");
    expect(stoppedDialog).not.toContain("reconnect");
  });

  it("«Uninstall…» sta accanto al reset, attende le azioni lunghe e apre il foglio sopra la pagina (DA6)", () => {
    // La disinstallazione non dipende dallo stato del daemon: si disinstalla
    // anche da un account mai configurato.
    const unset = page(initial, {
      view: { state: "error", kind: "stateAbsent", message: "" },
    });
    expect(unset).toMatch(/button--danger">Uninstall…<\/button>/);
    expect(unset.indexOf(">Uninstall…</button>")).toBeGreaterThan(unset.indexOf(">Reset…</button>"));
    // Un'azione lunga in corso spegne anche questa.
    const busy = page(initial, { busy: "reset" });
    expect(busy).toContain('class="button button--small button--danger" disabled="">Uninstall…</button>');
    // Il foglio è della finestra: la pagina lo mostra sopra ogni suo dialogo e
    // rende `inert` la cornice.
    const sheet = page(initial, { uninstall: <p>foglio di prova</p> });
    expect(sheet).toContain("foglio di prova");
    expect(sheet).toContain('class="window" inert=""');
    expect(sheet).not.toContain('role="dialog"');
  });

  it("«Restart daemon» e l'azzeramento seguono lo stato del daemon", () => {
    // In esecuzione: entrambi possibili.
    const on = page(initial);
    expect(on).toMatch(/class="button button--small">Restart<\/button>/);
    expect(on).toMatch(/class="button button--small button--danger">Reset…<\/button>/);
    // Fermo: il riavvio non ha senso, l'azzeramento si.
    const off = page(initial, { view: stopped });
    expect(off).toMatch(/class="button button--small" disabled="">Restart<\/button>/);
    expect(off).toMatch(/class="button button--small button--danger">Reset…<\/button>/);
    // Mai configurato: non c'è nulla da accendere né da azzerare.
    const unset = page(initial, {
      view: { state: "error", kind: "stateAbsent", message: "" },
      channel: { enabled: false, port: null },
    });
    expect(unset).toMatch(/class="button button--small button--danger" disabled="">Reset…<\/button>/);
    expect(switchState(unset, "channel-network")).toEqual({ checked: false, disabled: true });
    // Un'azione lunga in corso: tutto ciò che tocca il daemon attende.
    const busy = page(initial, { busy: "reset" });
    expect(busy).toMatch(/class="button button--small" disabled="">Restart<\/button>/);
    expect(busy).toMatch(/class="button button--small button--danger" disabled="">Reset…<\/button>/);
    expect(switchState(busy, "channel-network").disabled).toBe(true);
    expect(switchState(busy, "notification-agent").disabled).toBe(true);
  });

  it("la conferma dell'azzeramento resta disabilitata finché non si scrive reset", () => {
    const dialog = (typed: string) =>
      plain(renderToString(<ResetDialog typed={typed} onTyped={noop} busy={false} onConfirm={noop} onCancel={noop} />));
    const refused = 'class="button button--danger" disabled="">Reset identity</button>';
    const allowed = 'class="button button--danger">Reset identity</button>';
    for (const typed of ["", "rese", "resett", "reset identity"]) {
      expect(dialog(typed), typed).toContain(refused);
    }
    for (const typed of ["reset", " Reset ", "RESET"]) {
      expect(dialog(typed), typed).toContain(allowed);
    }

    const asked = dialog("");
    expect(asked).toContain('role="dialog"');
    expect(asked).toContain('aria-modal="true"');
    expect(asked).toContain("Reset this computer's identity?");
    expect(asked).toContain("Every phone is unpaired and this computer gets a new identity. This can't be undone.");
    // La parola da scrivere arriva dal testo, come valore.
    expect(asked).toContain("Type “reset” to confirm");
    expect(asked).toContain(">Cancel</button>");
    // Un'azione in corso spegne entrambi i pulsanti, anche con la conferma scritta.
    const busyDialog = plain(
      renderToString(<ResetDialog typed="reset" onTyped={noop} busy onConfirm={noop} onCancel={noop} />),
    );
    expect(busyDialog).toMatch(/class="button" disabled="">Cancel<\/button>/);
    expect(busyDialog).toContain('class="button button--danger" disabled="">Reset identity</button>');
  });

  it("mostra l'esito dell'azzeramento con l'impronta nuova a gruppi di quattro", () => {
    const html = page(initial, { outcome: { fingerprint: "7be23fb82b36eba8" } });
    expect(html).toContain("Identity reset");
    expect(html).toContain("Every phone is unpaired. New identity: 7be2 3fb8 2b36 eba8.");
    expect(html).toContain('role="status"');
  });

  it("mostra l'errore di un'azione con la sua etichetta e il dettaglio", () => {
    const html = page(initial, { error: { kind: "restartFailed", message: "exit code 1" } });
    expect(html).toContain("The change was applied, but the daemon didn't restart");
    expect(html).toContain("exit code 1");
    expect(html).toContain('role="alert"');
  });

  it("renderizza i testi dell'altra lingua inclusa", async () => {
    await i18n.changeLanguage("it");
    const html = page(italian, { autostart: requiresApproval });
    for (const text of [
      ">Impostazioni</h1>",
      ">Connessioni</button>",
      ">Impostazioni</button>",
      ">Aggiornamenti</h2>",
      "Lingua",
      "Lingua dell'app",
      "Usa la lingua di sistema quando è inclusa",
      "Generali",
      "Aspetto",
      "Sistema",
      "Chiaro",
      "Scuro",
      "Notifiche",
      "Sempre attiva: l'associazione ha bisogno di te",
      "Un agente non riparte",
      "Il daemon si è fermato",
      "Daemon e canale",
      "Consenti ai telefoni di collegarsi tramite la rete",
      "Canale TLS sulla porta",
      "Riavvia daemon",
      "Azzeramento",
      "Azzera l'identità di questo computer",
      "Scollega ogni telefono. Non si può annullare.",
      ">Azzera…</button>",
      "Disinstalla Totum",
      "Daemon, voce di avvio, hook e dati",
      ">Disinstalla…</button>",
      "Avvia Totum all'accesso",
      "Mantiene il telefono in contatto dopo un riavvio",
      "Disattivato in Impostazioni di Sistema › Elementi login",
      ">Apri Elementi login</button>",
      "Benvenuto",
      ">Mostra di nuovo il benvenuto</button>",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain("Settings");
    expect(html).not.toContain("Reset");
    expect(html).not.toContain("Start Totum at login");
    expect(html).not.toContain(">Repair</button>");
  });
});

describe("avvio al login nelle impostazioni (DA5)", () => {
  it("l'interruttore è sullo stato letto dal sistema, con la sua nota", () => {
    const html = page(initial, { autostart: on });
    expect(switchState(html, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(html).not.toContain("Only partly set up");
    expect(html).not.toContain(">Repair</button>");
    expect(html).not.toContain("System Settings");
    expect(switchState(page(initial, { autostart: off }), "autostart-login")).toEqual({
      checked: false,
      disabled: false,
    });
    // Non ancora letto: spento e inattivo, senza inventare uno stato.
    expect(switchState(page(initial, { autostart: null }), "autostart-login")).toEqual({
      checked: false,
      disabled: true,
    });
    const notRead = page(initial, { autostart: null });
    expect(notRead).not.toContain("Only partly set up");
    expect(notRead).not.toContain("Available in the installed app");
    // Un'azione in corso spegne l'interruttore.
    expect(switchState(page(initial, { autostartBusy: true }), "autostart-login").disabled).toBe(true);
  });

  it("un'impostazione parziale lo dice e offre «Repair»", () => {
    const html = page(initial, { autostart: partial });
    expect(switchState(html, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(html).toContain("Only partly set up");
    expect(html).toContain(">Repair</button>");
    // Anche con un'azione in corso la riga resta, e il pulsante attende.
    const busy = page(initial, { autostart: partial, autostartBusy: true });
    expect(busy).toContain("Only partly set up");
    expect(busy).toContain('class="linkbutton" disabled="">Repair</button>');
    expect(busy).not.toContain('class="linkbutton">Repair</button>');
  });

  it("fuori dal pacchetto installato lo dice, senza nulla da riparare", () => {
    const html = page(initial, { autostart: development });
    expect(switchState(html, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(html).toContain("Available in the installed app");
    expect(html).not.toContain("Only partly set up");
    expect(html).not.toContain(">Repair</button>");
    expect(html).not.toContain("System Settings");
  });

  it("spento nelle impostazioni di sistema lo dice e apre gli elementi di accesso", () => {
    const html = page(initial, { autostart: requiresApproval });
    expect(switchState(html, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(html).toContain("Turned off in System Settings › Login Items");
    expect(html).toContain(">Open Login Items</button>");
    expect(html).not.toContain(">Repair</button>");
  });

  it("un oggetto non riconosciuto o una lettura fallita restano in una riga, mai un codice", () => {
    const foreignHtml = page(initial, { autostart: foreign });
    expect(foreignHtml).toContain("Only partly set up");
    expect(foreignHtml).toContain(">Repair</button>");
    expect(foreignHtml).toContain("Not recognized as set up by Totum");
    expect(foreignHtml).toContain("manca la riga X-Totum-Owned=true");

    const failedHtml = page(initial, { autostart: failed });
    expect(switchState(failedHtml, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(failedHtml).toContain("The state folder cannot be used");
    expect(failedHtml).toContain("protezione non verificabile: xattr");
    expect(failedHtml).not.toContain(">Repair</button>");
  });

  // DA7e: su macOS in pacchetto il daemon è un agente di `SMAppService`.
  it("in pacchetto su macOS la didascalia dice che spegnere ferma il daemon, e altrove no", () => {
    const html = page(initial, { autostart: bundled });
    expect(html).toContain("Turning it off also stops the daemon on this Mac.");
    // Sta con la nota dell'interruttore, dopo quella di sempre.
    expect(html.indexOf("Keeps your phone in touch after a restart")).toBeLessThan(
      html.indexOf("Turning it off also stops the daemon on this Mac."),
    );
    expect(page(initial, { autostart: on })).not.toContain("Turning it off also stops the daemon");
    expect(page(initial, { autostart: null })).not.toContain("Turning it off also stops the daemon");
  });

  it("l'elemento di avvio di una versione precedente è un'impostazione parziale, da riparare", () => {
    const html = page(initial, { autostart: legacy });
    expect(switchState(html, "autostart-login")).toEqual({ checked: true, disabled: false });
    expect(html).toContain("Only partly set up");
    expect(html).toContain(">Repair</button>");
    expect(html).toContain("Start at login still goes through the item of an earlier Totum. Repair replaces it.");
    expect(html).toContain("/Users/a/Library/LaunchAgents/app.homun.totum.daemon.plist");
    expect(html).toContain("Turning it off also stops the daemon on this Mac.");
  });

  it("senza l'agente nel pacchetto lo dice, con la via d'uscita e il dettaglio tecnico, e senza nulla da riparare", () => {
    const html = page(initial, { autostart: agentMissing });
    expect(html).toContain("Start at login needs a copy of Totum signed by its developer.");
    // La riga è quella dell'errore, col dettaglio del processo sotto.
    expect(html).toContain("autostart__line--error");
    expect(html).toContain(
      '<span class="autostart__detail">SMAppService.agent: il plist com.homun.totum.daemon.plist non è nel pacchetto</span>',
    );
    expect(html).not.toContain(">Repair</button>");
  });
});

describe("il permesso delle notifiche nelle impostazioni (DA7e)", () => {
  const row = (overrides: Partial<SettingsProps>) => plain(renderToString(<Settings settings={initial} {...handlers} {...overrides} />));

  it("«Allow…» finché non c'è una risposta dell'utente, anche prima che il processo la dica", () => {
    for (const permission of ["notDetermined", null] as const) {
      const html = page(initial, { permission });
      expect(html).toContain('class="button button--small button--primary">Allow…</button>');
      expect(html).not.toContain("Allowed</span>");
      expect(html).not.toContain("System Settings");
      expect(html).not.toContain("Available in the installed app");
    }
  });

  it("«Allowed» con il permesso concesso, senza alcun pulsante", () => {
    const html = page(initial, { permission: "authorized" });
    expect(html).toContain('class="state state--active" role="status">');
    expect(html).toContain("Allowed</span>");
    expect(html).not.toContain(">Allow…</button>");
    expect(html).not.toContain("System Settings");
  });

  it("negato: lo dice, con «Open System Settings» che apre il pannello delle notifiche", () => {
    const html = page(initial, { permission: "denied" });
    expect(html).toContain('class="state state--muted" role="status">Turned off in System Settings<button');
    expect(html).toContain(">Open System Settings</button>");
    expect(html).not.toContain(">Allow…</button>");
    expect(html).not.toContain("Allowed");
  });

  it("fuori dall'applicazione installata non si può sapere né chiedere", () => {
    const html = page(initial, { permission: "unavailable" });
    expect(html).toContain(">Available in the installed app</span>");
    expect(html).not.toContain(">Allow…</button>");
    expect(html).not.toContain("Open System Settings");
  });

  it("mentre chiede, o durante un'azione lunga, i pulsanti attendono", () => {
    expect(page(initial, { permission: "notDetermined", permissionBusy: true })).toContain(
      'class="button button--small button--primary" disabled="">Allow…</button>',
    );
    expect(page(initial, { permission: "notDetermined", busy: "channel" })).toContain(
      'class="button button--small button--primary" disabled="">Allow…</button>',
    );
    expect(page(initial, { permission: "denied", busy: "reset" })).toContain(
      'class="linkbutton" disabled="">Open System Settings</button>',
    );
    expect(row({ permission: "denied" })).toContain('class="linkbutton">Open System Settings</button>');
  });

  it("rende i testi dell'altra lingua inclusa", async () => {
    await i18n.changeLanguage("it");
    const denied = page(italian, { permission: "denied" });
    for (const text of [
      "Consenti le notifiche",
      "Per sapere quando un telefono vuole collegarsi",
      "Disattivate nelle Impostazioni di Sistema",
      ">Apri Impostazioni di Sistema</button>",
    ]) {
      expect(denied, text).toContain(text);
    }
    expect(denied).not.toContain("System Settings");
    expect(page(italian, { permission: "unavailable" })).toContain(">Disponibile nell'app installata</span>");
    expect(page(italian, { permission: "authorized" })).toContain("Consentite</span>");
    expect(page(italian, { permission: "notDetermined" })).toContain(">Consenti…</button>");
    // La didascalia dell'interruttore in pacchetto.
    expect(page(italian, { autostart: bundled })).toContain("Spegnendolo si ferma anche il daemon su questo Mac.");
    expect(page(italian, { autostart: legacy })).toContain(
      "L'avvio all'accesso passa ancora dall'elemento di una versione precedente di Totum. «Ripara» lo sostituisce.",
    );
  });
});

describe("strumento da riga di comando (AD-070)", () => {
  it("è un'azione facoltativa: la riga dice che Totum funziona senza e offre «Install…»", () => {
    const html = page(initial, {
      cliTool: { available: true, installed: false, link: "/Users/a/.local/bin/totum", binary: "/Apps/Totum.app/Contents/MacOS/totum", reason: null },
    });
    expect(html).toContain("Command line tool");
    expect(html).toContain(
      "Optional. Totum works without it: it only adds a totum command to ~/.local/bin for the terminal.",
    );
    expect(html).toContain(">Install…</button>");
    // Finché il processo non ha risposto la riga non offre nulla.
    const unread = page(initial, { cliTool: null });
    expect(unread).toContain("Command line tool");
    expect(unread).not.toContain(">Install…</button>");
  });

  it("installato lo dice; fuori dal pacchetto o con altro al posto del collegamento non si può", () => {
    const installed = page(initial, {
      cliTool: { available: true, installed: true, link: "/Users/a/.local/bin/totum", binary: null, reason: null },
    });
    expect(installed).toContain(">Installed<");
    expect(installed).not.toContain(">Install…</button>");
    const outside = page(initial, {
      cliTool: { available: false, installed: false, link: null, binary: null, reason: "noBundle" },
    });
    expect(outside).toContain("Available in the installed app.");
    expect(outside).not.toContain(">Install…</button>");
    const occupied = page(initial, {
      cliTool: { available: false, installed: false, link: "/Users/a/.local/bin/totum", binary: null, reason: "occupied" },
    });
    expect(occupied).toContain("Something else is at /Users/a/.local/bin/totum: Totum won't touch it.");
    expect(occupied).not.toContain(">Install…</button>");
  });

  it("mentre installa il pulsante attende", () => {
    const html = page(initial, {
      cliTool: { available: true, installed: false, link: "/Users/a/.local/bin/totum", binary: null, reason: null },
      cliToolBusy: true,
    });
    expect(html).toContain('class="button button--small" disabled="">Install…</button>');
  });
});
