import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import App from "./App";
import { ConnectionsWindow } from "./ConnectionsWindow";
import "./i18n";
import { plain } from "./testutils";

// I contenitori collegano i componenti allo stato del daemon. Sul server gli
// effetti non girano e il processo non risponde: qui si prova che, prima della
// prima risposta, le finestre non mostrano né uno stato presunto né un'azione.

describe("finestra popover", () => {
  it("rende le azioni prima della prima risposta del processo", () => {
    const html = plain(renderToString(<App />));

    expect(html).toContain("Connections…");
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
  });
});
