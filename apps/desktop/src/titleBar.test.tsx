import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Shell } from "./components/Shell";
import { plain } from "./testutils";
import { titleBarOverlay } from "./titleBar";

describe("barra del titolo sovrapposta (AD-069)", () => {
  it("senza un documento che la dichiari non c'è: la barra laterale ha il posto dei pulsanti ma non trascina", () => {
    expect(titleBarOverlay()).toBe(false);
    const html = plain(
      renderToString(
        <Shell page="connections" view={null} onNavigate={() => {}}>
          <p>pagina</p>
        </Shell>,
      ),
    );
    // Il posto dei pulsanti di sistema c'è sempre nel markup — lo mostra il
    // foglio di stile soltanto con `data-title-bar="overlay"` sulla radice — e
    // sta in cima alla barra laterale, prima del marchio.
    expect(html).toContain('class="sidebar__lights" aria-hidden="true"');
    expect(html.indexOf('class="sidebar__lights"')).toBeLessThan(html.indexOf('class="sidebar__brand"'));
    // Senza la sovrapposizione la finestra si trascina dalla barra del titolo
    // del sistema: la zona non lo dichiara, così la webview non chiede un
    // trascinamento che non ha il permesso di iniziare.
    expect(html).not.toContain("data-tauri-drag-region");
  });
});
