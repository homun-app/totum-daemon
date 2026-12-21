import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import type { ReactNode } from "react";
import { claudeCode, connectedZCode, missingClaudeCode, zcode } from "../agents/fixtures";
import { bundled, development, foreign, legacy, on, partial } from "../autostart/fixtures";
import { running, stopped } from "../daemon/fixtures";
import type { DaemonView } from "../daemon/types";
import i18n from "../i18n";
import { confirmed, ended, listening, opened, openedAt } from "../pairing/fixtures";
import type { PairingOpenedView, PairingView } from "../pairing/types";
import { initial } from "../settings/fixtures";
import { plain } from "../testutils";
import { Pairing } from "./Pairing";
import { Welcome, type AgentProgress, type SetupProps, type WelcomeStep } from "./Welcome";

const noop = () => {};

const idle: AgentProgress = { connecting: null, done: [], failed: [] };

const setup: SetupProps = {
  daemon: running(),
  daemonError: null,
  onStart: noop,
  permission: null,
  permissionBusy: false,
  onAllow: noop,
  onOpenNotificationSettings: noop,
  login: true,
  onLogin: noop,
  autostart: null,
  agents: null,
  connectAgents: true,
  onConnectAgents: noop,
  progress: idle,
  onShowExact: noop,
  onOpenAgents: noop,
  onOpenLoginItems: noop,
  busy: false,
  error: null,
  onContinue: noop,
};

/** La finestra sul passo dato: il secondo con le scelte date, il terzo col
 * pairing. */
function welcome(step: WelcomeStep, overrides: Partial<SetupProps> = {}, pairing?: ReactNode) {
  return plain(
    renderToString(
      <Welcome
        step={step}
        settings={initial}
        onLanguage={noop}
        onGetStarted={noop}
        onSkip={noop}
        setup={step === 2 ? { ...setup, ...overrides } : undefined}
        pairing={pairing}
      />,
    ),
  );
}

/** Il pairing di DA3 come lo mostra il terzo passo. Senza finestra aperta
 * (`opened` nullo) mostra l'attesa: lo stato del daemon decide se il codice
 * si può avere. */
function pairingContent(
  daemon: DaemonView,
  status: PairingView = listening,
  shown: PairingOpenedView | null = opened(),
) {
  return (
    <Pairing
      daemon={daemon}
      opened={shown}
      status={status}
      busy={false}
      error={null}
      now={openedAt}
      totalMs={120_000}
      onAccept={noop}
      onDecline={noop}
      onNewCode={noop}
      onClose={noop}
      onOpenConnections={noop}
      onEnableChannel={noop}
      closable={false}
      compact
    />
  );
}

/** L'interruttore con quell'identificativo: acceso e modificabile. */
function switchState(html: string, id: string): { checked: boolean; disabled: boolean } {
  const match = html.match(new RegExp(`id="${id}" class="switch"[^>]*>`));
  if (match === null) {
    throw new Error(`nessun interruttore ${id}`);
  }
  return { checked: match[0].includes('checked=""'), disabled: match[0].includes('disabled=""') };
}

/** Quante volte compare un testo. */
function count(html: string, needle: string): number {
  return html.split(needle).length - 1;
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("finestra di benvenuto", () => {
  it("il primo passo ha il logo, la tagline, la frase, «Get started», la lingua e i puntini", () => {
    const html = welcome(1);
    for (const text of [
      "All your agents. One place.",
      "Totum lives in your menu bar and lets your phone follow your coding agents and answer them when they need you.",
      ">Get started</button>",
      'aria-label="Step 1 of 3"',
      'class="welcome__dot welcome__dot--active"',
      "<span>Language</span>",
      '<option value="en" selected="">English</option>',
      '<option value="it">Italiano</option>',
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).toContain('class="welcome__mascot"');
    expect(count(html, 'class="welcome__dot"')).toBe(2);
    // I collegamenti agli store non ci sono: le app non sono pubblicate.
    for (const absent of ["iPhone", "Android", "Set up this computer", "Pair your phone", "href="]) {
      expect(html, absent).not.toContain(absent);
    }
  });

  it("il secondo passo ha le sue righe con le scelte di default e continua", () => {
    const html = welcome(2);
    for (const text of [
      ">Set up this computer</h1>",
      "Three things, then your phone.",
      "Allow notifications",
      "So you know when a phone wants to connect",
      ">Allow…</button>",
      "Start Totum at login",
      "Keeps your phone in touch after a restart",
      "Start the daemon",
      "Running on this computer",
      ">Continue</button>",
      'aria-label="Step 2 of 3"',
    ]) {
      expect(html, text).toContain(text);
    }
    // L'interruttore dell'avvio al login è acceso di default.
    expect(switchState(html, "welcome-login")).toEqual({ checked: true, disabled: false });
    // Con il daemon in esecuzione la riga è fatta.
    expect(html).toContain(">Done</span>");
    expect(html).not.toContain(">Try again</button>");
    // Senza agenti collegabili la riga non si mostra.
    expect(html).not.toContain("Connect agents");
    expect(html).not.toContain("Claude Code");
    expect(html).not.toContain("welcome-agents");
    // Prima di «Continue» non c'è uno stato dell'avvio al login.
    expect(html).not.toContain("Only partly set up");
    expect(html).not.toContain("Repair");
    expect(html).not.toContain('role="alert"');
  });

  // DA7e: i quattro stati del centro notifiche di Apple.
  it("la riga delle notifiche dice «Allowed», «Turned off in System Settings» o «Available in the installed app»", () => {
    const allowed = welcome(2, { permission: "authorized" });
    expect(allowed).toContain("Allowed</span>");
    expect(allowed).not.toContain(">Allow…</button>");
    expect(allowed).not.toContain("System Settings");
    const denied = welcome(2, { permission: "denied" });
    expect(denied).toContain(">Turned off in System Settings");
    expect(denied).toContain(">Open System Settings</button>");
    expect(denied).not.toContain(">Allow…</button>");
    expect(denied).not.toContain("Allowed");
    const outside = welcome(2, { permission: "unavailable" });
    expect(outside).toContain(">Available in the installed app</span>");
    expect(outside).not.toContain(">Allow…</button>");
    expect(outside).not.toContain("System Settings");
  });

  it("«Allow…» finché il permesso non è chiesto, anche prima che il processo lo dica", () => {
    for (const permission of ["notDetermined", null] as const) {
      const html = welcome(2, { permission });
      expect(html).toContain('class="button button--small button--primary">Allow…</button>');
      expect(html).not.toContain("Allowed</span>");
    }
    // Mentre chiede, o durante «Continue», il pulsante attende.
    const waiting: Partial<SetupProps>[] = [
      { permissionBusy: true },
      { permission: "notDetermined", permissionBusy: true },
      { busy: true },
    ];
    for (const overrides of waiting) {
      expect(welcome(2, overrides)).toContain(
        'class="button button--small button--primary" disabled="">Allow…</button>',
      );
    }
    // E con il permesso negato attende «Open System Settings».
    const busy = welcome(2, { permission: "denied", busy: true });
    expect(busy).toContain('class="linkbutton" disabled="">Open System Settings</button>');
  });

  // DA7e: su macOS in pacchetto l'interruttore porta con sé il daemon.
  it("la riga dell'avvio al login porta la didascalia di macOS soltanto in pacchetto", () => {
    const html = welcome(2, { autostart: bundled });
    expect(html).toContain("Turning it off also stops the daemon on this Mac.");
    expect(html.indexOf("Keeps your phone in touch after a restart")).toBeLessThan(
      html.indexOf("Turning it off also stops the daemon on this Mac."),
    );
    for (const autostart of [null, on, partial, development, foreign]) {
      expect(welcome(2, { autostart }), JSON.stringify(autostart)).not.toContain(
        "Turning it off also stops the daemon",
      );
    }
    // L'elemento di avvio di una versione precedente: parziale, con la sua
    // riga; senza «Repair», che nel benvenuto fa «Continue».
    const old = welcome(2, { autostart: legacy });
    expect(old).toContain("Only partly set up");
    expect(old).toContain("Start at login still goes through the item of an earlier Totum. Repair replaces it.");
    expect(old).toContain("/Users/a/Library/LaunchAgents/app.homun.totum.daemon.plist");
    expect(old).not.toContain(">Repair</button>");
    expect(old).toContain("Turning it off also stops the daemon on this Mac.");
  });

  it("la riga del daemon segue la vista e l'errore ha «Try again»", () => {
    const starting = welcome(2, { daemon: { state: "starting" } });
    expect(starting).toContain("Starting…</span>");
    expect(starting).not.toContain("Done</span>");
    expect(starting).not.toContain(">Try again</button>");
    const stopping = welcome(2, { daemon: { state: "stopping" } });
    expect(stopping).toContain("Stopping…");
    // Fermo: lo stato e «Try again», con lo stesso percorso di DA2.
    const off = welcome(2, { daemon: stopped });
    expect(off).toContain(">Stopped</span>");
    expect(off).toContain(">Try again</button>");
    expect(off).not.toContain("Done</span>");
    expect(off).toContain('role="alert"');
    // L'errore dell'ultimo avvio: l'etichetta e il dettaglio tecnico, mai un
    // codice grezzo.
    const failed = welcome(2, {
      daemon: stopped,
      daemonError: { kind: "binaryMissing", message: "/app/totum-daemon" },
    });
    expect(failed).toContain("Daemon not found");
    expect(failed).toContain(">Try again</button>");
    expect(failed).not.toContain(">Stopped</span>");
    // La vista che è un errore vale come errore.
    const never = welcome(2, {
      daemon: { state: "error", kind: "stateAbsent", message: "/stato" },
    });
    expect(never).toContain("Not set up yet");
    expect(never).toContain(">Try again</button>");
  });

  it("dopo «Continue» la riga dell'avvio al login dice com'è andata, senza «Repair»", () => {
    const bundle = welcome(2, { autostart: development });
    expect(bundle).toContain("Available in the installed app");
    expect(bundle).not.toContain("Only partly set up");
    const incomplete = welcome(2, { autostart: partial });
    expect(incomplete).toContain("Only partly set up");
    expect(incomplete).not.toContain(">Repair</button>");
    const refused = welcome(2, { autostart: foreign });
    expect(refused).toContain("Not recognized as set up by Totum");
    expect(refused).toContain("manca la riga X-Totum-Owned=true");
    // L'interruttore spento resta una scelta dell'utente.
    expect(switchState(welcome(2, { login: false }), "welcome-login").checked).toBe(false);
  });

  it("la riga degli agenti nomina quelli trovati, con le modifiche esatte", () => {
    const both = welcome(2, { agents: [claudeCode, zcode] });
    expect(both).toContain("Connect agents");
    expect(both).toContain(
      "Found Claude Code and ZCode. Totum adds its hooks; you can remove them anytime.",
    );
    expect(switchState(both, "welcome-agents")).toEqual({ checked: true, disabled: false });
    expect(both).toContain(">Show the exact changes</button>");
    // Le modifiche esatte si mostrano soltanto a richiesta, nel dialogo di chi
    // contiene la finestra.
    expect(both).not.toContain("Commands run");
    expect(both).not.toContain("--hook-socket");

    const one = welcome(2, { agents: [claudeCode, connectedZCode] });
    expect(one).toContain("Found Claude Code. Totum adds its hooks;");
    expect(one).not.toContain("Found Claude Code and");

    // Già collegati o non trovati: nessuna riga.
    const none = welcome(2, { agents: [connectedZCode, missingClaudeCode] });
    expect(none).not.toContain("Connect agents");
    expect(none).not.toContain("welcome-agents");
    // L'interruttore spento è una scelta dell'utente.
    expect(switchState(welcome(2, { agents: [zcode], connectAgents: false }), "welcome-agents").checked).toBe(
      false,
    );
  });

  it("la riga degli agenti mostra l'avanzamento: in corso, riuscito, fallito", () => {
    const connecting = welcome(2, {
      agents: [claudeCode, zcode],
      progress: { connecting: "claude-code", done: [], failed: [] },
    });
    expect(connecting).toContain("Connecting Claude Code…");
    expect(connecting).toContain('role="status"');
    expect(connecting).not.toContain("Connected ");
    expect(connecting).not.toContain(">Show the exact changes</button>");
    // Da quando il collegamento è cominciato l'interruttore non cambia più
    // nulla.
    expect(switchState(connecting, "welcome-agents").disabled).toBe(true);

    const done = welcome(2, {
      agents: [claudeCode, zcode],
      progress: { connecting: null, done: ["claude-code", "zcode"], failed: [] },
    });
    expect(done).toContain("Connected Claude Code and ZCode.");
    expect(done).not.toContain("didn't connect");
    expect(done).not.toContain(">Open Agents</button>");

    const failed = welcome(2, {
      agents: [claudeCode, zcode],
      progress: { connecting: null, done: ["claude-code"], failed: ["zcode"] },
    });
    expect(failed).toContain("Connected Claude Code.");
    expect(failed).toContain("ZCode didn't connect. Finish it from the Agents page.");
    expect(failed).toContain(">Open Agents</button>");
    expect(failed).toContain('role="alert"');
    expect(count(failed, 'role="alert"')).toBe(1);
    const bothFailed = welcome(2, {
      agents: [claudeCode, zcode],
      progress: { connecting: null, done: [], failed: ["claude-code", "zcode"] },
    });
    expect(bothFailed).toContain(
      "Claude Code and ZCode didn't connect. Finish them from the Agents page.",
    );
  });

  it("mentre applica le scelte tutto attende, e un errore resta in alto", () => {
    const busy = welcome(2, {
      agents: [zcode],
      busy: true,
      error: { kind: "autostart", message: "rifiutato" },
    });
    expect(continueButton(busy)).toContain('disabled=""');
    expect(switchState(busy, "welcome-login").disabled).toBe(true);
    expect(switchState(busy, "welcome-agents").disabled).toBe(true);
    expect(busy).toContain('class="button button--small button--primary" disabled="">Allow…</button>');
    expect(busy).toContain('role="alert"');
    expect(busy).toContain("Start at login couldn't be set up");
    expect(busy).toContain("rifiutato");
  });
});

/** Il pulsante principale del secondo passo, con i suoi attributi. */
function continueButton(html: string): string {
  const match = /<button[^>]*class="button button--primary welcome__primary"[^>]*>Continue<\/button>/.exec(html);
  if (match === null) {
    throw new Error("«Continue» manca");
  }
  return match[0];
}

describe("il piè fisso del percorso di benvenuto", () => {
  it("in ogni passo il contenuto scorre sopra un piè fisso, con la sfumatura quando c'è altro sotto", () => {
    for (const step of [1, 2] as const) {
      const html = welcome(step);
      const scroll = html.indexOf('<div class="scrollArea">');
      const footer = html.indexOf('<footer class="welcome__footer">');
      expect(scroll, `passo ${step}`).toBeGreaterThan(-1);
      // Il piè viene dopo l'area che scorre e sta fuori di lei.
      expect(footer, `passo ${step}`).toBeGreaterThan(scroll);
      expect(html.slice(scroll, footer)).not.toContain('class="welcome__footer"');
      // Le sfumature: in fondo e in cima, accese soltanto quando c'è contenuto
      // nascosto.
      expect(html).toContain('scrollArea__fade scrollArea__fade--below');
      expect(html).toContain('scrollArea__fade scrollArea__fade--above');
    }
    // Il terzo passo ha il suo piè — «Skip for now» — e il pairing dentro
    // scorre da sé, con le sue azioni in una barra fissa.
    const third = welcome(3, {}, pairingContent(running(), listening, opened()));
    expect(third).toContain('<footer class="welcome__footer welcome__footer--pairing">');
    expect(third).toContain('<div class="scrollArea">');
    expect(third.indexOf('<footer class="welcome__footer')).toBeGreaterThan(
      third.indexOf('class="pairing__qr"'),
    );
  });

  it("«Continue» resta spento finché i passi obbligatori non sono fatti, e la riga dice cosa manca", () => {
    // Le notifiche: obbligatorio è aver risposto alla domanda del sistema.
    for (const permission of ["notDetermined", null] as const) {
      const html = welcome(2, { permission });
      expect(continueButton(html)).toContain('disabled=""');
      expect(html).toContain("Before you continue: allow notifications.");
      expect(continueButton(html)).toContain('aria-describedby="welcome-missing"');
    }
    // Il daemon: deve essere in esecuzione, perché il telefono ha bisogno di
    // lui; mentre parte o si ferma si aspetta.
    const off = welcome(2, { permission: "authorized", daemon: stopped });
    expect(continueButton(off)).toContain('disabled=""');
    expect(off).toContain("Before you continue: start the daemon.");
    const starting = welcome(2, { permission: "authorized", daemon: { state: "starting" } });
    expect(continueButton(starting)).toContain('disabled=""');
    expect(starting).toContain("Before you continue: wait for the daemon.");
    const stopping = welcome(2, { permission: "authorized", daemon: { state: "stopping" } });
    expect(stopping).toContain("Before you continue: wait for the daemon.");
    // Mancano entrambi: una riga sola.
    const both = welcome(2, { permission: null, daemon: stopped });
    expect(both).toContain("Before you continue: allow notifications · start the daemon.");
    // Fatti i passi obbligatori: il pulsante è acceso e la riga non c'è.
    const done = welcome(2, { permission: "authorized" });
    expect(continueButton(done)).not.toContain("disabled");
    expect(done).not.toContain("Before you continue");
    expect(done).not.toContain("welcome-missing");
  });

  it("i passi facoltativi non bloccano: le notifiche negate, l'avvio al login, gli agenti", () => {
    // Chi nega le notifiche ha deciso: la riga lo dice e lo accompagna nelle
    // impostazioni, e «Continue» va avanti.
    const denied = welcome(2, { permission: "denied" });
    expect(continueButton(denied)).not.toContain("disabled");
    expect(denied).toContain(">Turned off in System Settings");
    // Fuori dal pacchetto installato il permesso non si può chiedere.
    const outside = welcome(2, { permission: "unavailable" });
    expect(continueButton(outside)).not.toContain("disabled");
    // L'avvio al login rifiutato resta sulla riga, con la scelta dell'utente —
    // spegnere l'interruttore o riprovare —: «Continue» resta acceso.
    const refused = welcome(2, {
      permission: "authorized",
      autostart: foreign,
      error: { kind: "autostartForeign", message: "manca la riga X-Totum-Owned=true" },
    });
    expect(continueButton(refused)).not.toContain("disabled");
    expect(refused).not.toContain("Before you continue");
    // Un agente che non si collega non blocca il primo avvio.
    const agents = welcome(2, {
      permission: "authorized",
      agents: [claudeCode, zcode],
      progress: { connecting: null, done: [], failed: ["claude-code"] },
    });
    expect(continueButton(agents)).not.toContain("disabled");
    expect(agents).not.toContain("Before you continue");
    expect(agents).toContain("Claude Code didn't connect. Finish it from the Agents page.");
  });

  it("mentre applica le scelte «Continue» attende, senza la riga di ciò che manca", () => {
    const busy = welcome(2, { permission: "authorized", busy: true });
    expect(continueButton(busy)).toContain('disabled=""');
    expect(busy).not.toContain("Before you continue");
  });
});

describe("terzo passo: il telefono", () => {
  it("ha il pairing di DA3 dentro la finestra, con «Skip for now»", () => {
    const html = welcome(3, {}, pairingContent(running(), listening, opened()));
    for (const text of [
      ">Pair your phone</h1>",
      "Open Totum on your phone and scan this code.",
      ">Skip for now</button>",
      'aria-label="Step 3 of 3"',
      // Il titolo l'ha la finestra: del codice restano il QR e una riga sola.
      ">Or type</span>",
      ">482 913<",
      "Expires in 1:27",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain("Scan this code with Totum");
    expect(html).not.toContain("Can't scan?");
    expect(html).toContain('src="data:image/svg+xml;utf8,');
    // I collegamenti agli store non ci sono: le app non sono pubblicate.
    for (const absent of ["iPhone", "Android", "No app yet", "href=", "totum://"]) {
      expect(html, absent).not.toContain(absent);
    }
    // Un dialogo aperto lascia la finestra senza focus.
    const dialog = plain(
      renderToString(
        <Welcome step={3} settings={initial} onLanguage={noop} onGetStarted={noop} onSkip={noop} dialog={<p>dialogo</p>} />,
      ),
    );
    expect(dialog).toContain('<div class="welcome" inert="">');
    expect(dialog).toContain("dialogo");
  });

  it("col canale spento offre il pulsante che lo accende con un clic, non il comando da terminale", () => {
    const html = welcome(3, {}, pairingContent({ ...running(), channel: { state: "off" } }, listening, null));
    expect(html).toContain("The phone channel is off");
    expect(html).toContain("Phones reach this computer through the TLS channel, which is off.");
    expect(html).toContain("Turning it on restarts the daemon; phones reconnect on their own.");
    expect(html).toContain(">Turn on phone channel</button>");
    expect(html).toContain("Pairing starts by itself here as soon as the channel is on.");
    // Il pulsante sta nella barra del pairing, sopra il piè con «Skip for now»
    // e sotto l'area che scorre: fermo, a portata di clic.
    const button = html.indexOf(">Turn on phone channel</button>");
    expect(button).toBeGreaterThan(html.indexOf("scrollArea__fade--below"));
    expect(button).toBeLessThan(html.indexOf(">Skip for now</button>"));
    expect(html).not.toContain("totum channel enable");
    expect(html).not.toContain("Let phones connect over the network");
    expect(html).not.toContain("Scan this code");
  });

  it("senza «Close», perché c'è «Skip for now»; l'esito riuscito ha «Done»", () => {
    const expired = welcome(3, {}, pairingContent(running(), ended("expired", "expired"), opened()));
    expect(expired).toContain("The code expired");
    expect(expired).toContain(">New code</button>");
    expect(expired).not.toContain(">Close</button>");
    expect(expired).toContain(">Skip for now</button>");
    const connected = welcome(3, {}, pairingContent(running(), confirmed, opened()));
    expect(connected).toContain("Pixel 8 is connected");
    expect(connected).toContain(">Open Connections</button>");
    expect(connected).toContain(">Done</button>");
    expect(connected).toContain(">Skip for now</button>");
  });

  it("con il daemon fermo lo dice, e si può saltare", () => {
    const html = welcome(3, {}, pairingContent(stopped, listening, null));
    expect(html).toContain("Start the daemon to pair a phone.");
    expect(html).toContain(">Skip for now</button>");
    expect(html).not.toContain("Scan this code");
  });
});

describe("finestra di benvenuto in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const first = welcome(1);
    for (const text of [
      "All your agents. One place.",
      "Totum vive nella barra dei menu e fa sì che il tuo telefono segua i tuoi agenti di programmazione e risponda quando hanno bisogno di te.",
      ">Inizia</button>",
      'aria-label="Passo 1 di 3"',
      // Il selettore mostra la lingua scelta nelle preferenze, che qui è
      // l'inglese; l'etichetta è tradotta.
      "<span>Lingua</span>",
      '<option value="it">Italiano</option>',
    ]) {
      expect(first, text).toContain(text);
    }
    expect(first).not.toContain("Get started");
    const second = welcome(2, {
      permission: "denied",
      agents: [claudeCode, zcode],
      progress: { connecting: null, done: ["claude-code"], failed: ["zcode"] },
      autostart: development,
    });
    for (const text of [
      ">Configura questo computer</h1>",
      "Tre cose, poi il tuo telefono.",
      "Consenti le notifiche",
      "Per sapere quando un telefono vuole collegarsi",
      "Disattivate nelle Impostazioni di Sistema",
      ">Apri Impostazioni di Sistema</button>",
      "Avvia Totum all'accesso",
      "Mantiene il telefono in contatto dopo un riavvio",
      "Disponibile nell'app installata",
      "Avvia il daemon",
      "In esecuzione su questo computer",
      "Fatto</span>",
      "Collega gli agenti",
      "Trovati Claude Code e ZCode. Totum aggiunge i suoi hook; puoi rimuoverli quando vuoi.",
      "Collegato Claude Code.",
      "ZCode non si è collegato. Completalo dalla pagina Agenti.",
      ">Apri Agenti</button>",
      ">Continua</button>",
      'aria-label="Passo 2 di 3"',
    ]) {
      expect(second, text).toContain(text);
    }
    const third = welcome(3, {}, pairingContent({ ...running(), channel: { state: "off" } }, listening, null));
    for (const text of [
      ">Associa il telefono</h1>",
      "Apri Totum sul telefono e scansiona questo codice.",
      ">Salta per ora</button>",
      "Il canale del telefono è spento",
      ">Accendi il canale del telefono</button>",
      'aria-label="Passo 3 di 3"',
    ]) {
      expect(third, text).toContain(text);
    }
    expect(third).not.toContain(">Skip for now</button>");
  });
});
