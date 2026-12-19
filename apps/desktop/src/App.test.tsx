import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import App from "./App";
import { ConnectionsWindow } from "./ConnectionsWindow";
import { PairingWindow } from "./PairingWindow";
import { WelcomeWindow } from "./WelcomeWindow";
import "./i18n";
import { plain } from "./testutils";

// I contenitori collegano i componenti allo stato del daemon. Sul server gli
// effetti non girano e il processo non risponde: qui si prova che, prima della
// prima risposta, le finestre non mostrano né uno stato presunto né un'azione.

describe("finestra popover", () => {
  it("rende le azioni prima della prima risposta del processo", () => {
    const html = plain(renderToString(<App />));

    expect(html).toContain("Connections…");
    expect(html).toContain('aria-label="Settings"');
    expect(html).toContain("Quit Totum");
    expect(html).not.toContain(">Start daemon</button>");
    expect(html).not.toContain("Stopped");
    expect(html).not.toContain("Running");
  });
});

describe("finestra Connections", () => {
  it("rende la pagina prima della prima risposta del processo", () => {
    const html = plain(renderToString(<ConnectionsWindow />));

    expect(html).toContain(">Connections<");
    expect(html).toContain("Phones");
    expect(html).toContain("Agents");
    expect(html).not.toContain(">Start daemon</button>");
    expect(html).not.toContain("Stopped");
    // La barra laterale ha già le sei pagine, con Connections in rilievo.
    expect(html).toContain(">Connections</button>");
    expect(html).toContain(">Agents</button>");
    expect(html).toContain(">Projects</button>");
    expect(html).toContain(">What's new</button>");
    expect(html).toContain(">Diagnostics</button>");
    expect(html).toContain(">Settings</button>");
    expect(html.match(/aria-current="page"/g)).toHaveLength(1);
  });
});

describe("finestra di pairing", () => {
  it("rende la pagina prima della prima risposta del processo, senza aprire nulla", () => {
    const html = plain(renderToString(<PairingWindow />));

    expect(html).toContain("Preparing the code…");
    expect(html).not.toContain("Scan this code");
    expect(html).not.toContain("Codes match");
    expect(html).not.toContain("The phone channel is off");
  });
});

describe("finestra di benvenuto", () => {
  it("rende il primo passo prima della prima risposta del processo, senza chiedere nulla", () => {
    const html = plain(renderToString(<WelcomeWindow />));

    // Il primo passo non dipende dal daemon né dalle letture del processo:
    // il logo, la lingua e «Get started» ci sono subito.
    expect(html).toContain("All your agents. One place.");
    expect(html).toContain(">Get started</button>");
    expect(html).toContain('aria-label="Step 1 of 3"');
    expect(html).not.toContain("Set up this computer");
    expect(html).not.toContain("Pair your phone");
    expect(html).not.toContain("Stopped");
    expect(html).not.toContain("Only partly set up");
  });
});
