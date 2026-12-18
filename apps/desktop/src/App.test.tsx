import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import App from "./App";
import i18n from "./i18n";

describe("App", () => {
  it("renderizza i testi inglesi", () => {
    const html = renderToString(<App />);

    expect(html).toContain("Totum");
    expect(html).toContain("All your agents. One place.");
    expect(html).toContain("Daemon status: not checked yet");
    expect(html).toContain(">Quit</button>");
  });

  it("renderizza i testi di un'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = renderToString(<App />);

    expect(html).toContain("Stato del daemon: non ancora verificato");
    expect(html).toContain(">Esci</button>");
    expect(html).not.toContain("not checked yet");
  });
});
