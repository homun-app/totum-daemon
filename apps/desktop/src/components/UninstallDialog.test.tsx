import { renderToString } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import i18n from "../i18n";
import { plain } from "../testutils";
import {
  appImagePlan,
  completed,
  choices,
  halfway,
  installerPlan,
  packagePlan,
  pending,
  plan,
  resumed,
  stopped,
} from "../uninstall/fixtures";
import { mergeProgress } from "../uninstall/format";
import type { StepProgress, UninstallPlan } from "../uninstall/types";
import {
  StepLine,
  UninstallDialog,
  UninstallStatus,
  type UninstallDialogProps,
} from "./UninstallDialog";

const noop = () => {};

const handlers = {
  phase: "choosing" as const,
  plan,
  agents: ["claude-code", "zcode"] as const,
  choices,
  progress: null,
  onChoices: noop,
  onConfirm: noop,
  onCancel: noop,
  onRetry: noop,
  onClose: noop,
  onShowInFinder: noop,
  onQuit: noop,
};

/** Il foglio con le scelte date. */
function sheet(overrides: Partial<UninstallDialogProps> = {}) {
  return plain(renderToString(<UninstallDialog {...handlers} {...overrides} />));
}

/** Il foglio in un momento dopo le scelte. */
function status(
  phase: "running" | "stopped" | "done",
  progress: UninstallDialogProps["progress"],
  program: UninstallPlan = plan,
) {
  return plain(
    renderToString(
      <UninstallStatus
        phase={phase}
        progress={progress}
        plan={program}
        onRetry={noop}
        onClose={noop}
        onShowInFinder={noop}
        onQuit={noop}
      />,
    ),
  );
}

/** Quante volte compare un testo. */
function count(html: string, needle: string): number {
  return html.split(needle).length - 1;
}

/** Le caselle del foglio, nell'ordine: la loro etichetta dice se sono
 * accese e modificabili. */
function inputs(html: string): string[] {
  return [...html.matchAll(/<input type="checkbox"[^>]*>/g)].map(([tag]) => tag);
}

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("foglio della disinstallazione: le scelte", () => {
  it("chiede con tutto spuntato, e «Stop Totum and remove it from login» sempre incluso", () => {
    const html = sheet();
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    // Largo come il foglio della tavola «Disinstalla» (AD-069).
    expect(html).toContain('class="dialog dialog--uninstallSheet"');
    expect(html).toContain("Uninstall Totum?");
    expect(html).toContain("Choose what to remove. Nothing outside this list is touched.");
    expect(html).toContain("Stop Totum and remove it from login");
    expect(html).toContain("Always included");
    expect(html).toContain("Remove hooks from Claude Code and ZCode");
    expect(html).toContain("Restores each agent's original settings");
    expect(html).toContain("Unpair 2 phones");
    expect(html).toContain("They'll show this computer as removed");
    expect(html).toContain("Delete this computer's identity and logs");
    expect(html).toContain("A reinstall starts as a new computer");
    expect(html).toContain("Keep my settings for a later reinstall");
    expect(html).toContain("Language, notifications, theme");
    // Cinque scelte: la prima accesa e non modificabile, l'ultima spenta.
    expect(count(html, 'class="choice"')).toBe(5);
    expect(inputs(html)).toHaveLength(5);
    expect(inputs(html).map((tag) => `${tag.includes('checked=""') ? "on" : "off"}${tag.includes('disabled=""') ? " locked" : ""}`)).toEqual([
      "on locked",
      "on",
      "on",
      "on",
      "off",
    ]);
    // L'azione è distruttiva — piena, come nella bozza — e il focus entra su «Cancel».
    expect(html).toContain('class="button button--danger-fill">Uninstall</button>');
    expect(html).toContain('class="dialog__actions dialog__actions--split"');
    expect(html).toContain(">Cancel</button>");
    expect(html).not.toContain(">Uninstall Totum?</button>");
  });

  it("senza agenti collegati e senza telefoni le righe non ci sono; col registro illeggibile dice «every phone»", () => {
    const bare = sheet({ agents: [], plan: { phones: 0, programRemoval: "trash" } });
    expect(inputs(bare)).toHaveLength(3);
    expect(bare).toContain("Stop Totum and remove it from login");
    expect(bare).toContain("Delete this computer's identity and logs");
    expect(bare).toContain("Keep my settings for a later reinstall");
    expect(bare).not.toContain("Remove hooks from");
    expect(bare).not.toContain("Unpair");
    const every = sheet({ agents: ["claude-code"], plan: installerPlan });
    expect(every).toContain("Remove hooks from Claude Code");
    expect(every).toContain("Unpair every phone");
    expect(inputs(every)).toHaveLength(5);
    const one = sheet({ agents: ["zcode"], plan: { phones: 1, programRemoval: "trash" } });
    expect(one).toContain("Remove hooks from ZCode");
    expect(one).toContain("Unpair 1 phone");
  });

  it("le scelte dell'utente si vedono sulle caselle", () => {
    const html = sheet({
      choices: { unpairPhones: false, removeHooks: false, deleteIdentity: false, keepSettings: true },
    });
    // Accese: la prima, che non si toglie, e tenerle.
    expect(inputs(html).map((tag) => tag.includes('checked=""'))).toEqual([true, false, false, false, true]);
  });
});

describe("foglio della disinstallazione: i passi", () => {
  it("appena confermato mostra i passi in attesa, senza azioni", () => {
    const html = status("running", pending);
    expect(html).toContain("Uninstalling Totum…");
    expect(html).toContain('class="dialog dialog--uninstall"');
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    for (const text of [
      "Unpair the phones",
      "Stop the daemon",
      "Remove the hooks",
      "Remove Totum from login",
      "Delete the identity and the logs",
      "Remove the settings",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(count(html, 'class="uninstall__step uninstall__step--pending"')).toBe(6);
    expect(html).not.toContain('aria-current="step"');
    expect(html).not.toContain('class="button');
    // Il foglio delle scelte non c'è più.
    expect(html).not.toContain("Choose what to remove");
    expect(html).not.toContain('class="choice');
  });

  it("mentre girano, il passo in corso lo dice e quelli fatti dicono che cosa hanno fatto", () => {
    const html = status("running", halfway);
    expect(html).toContain("2 phones unpaired");
    expect(html).toContain("Daemon stopped");
    expect(html).toContain("Removing hooks…");
    expect(html).toContain("Remove Totum from login");
    expect(count(html, 'aria-current="step"')).toBe(1);
    expect(count(html, "uninstall__step--done")).toBe(2);
    expect(count(html, "uninstall__step--running")).toBe(1);
    expect(count(html, "uninstall__step--pending")).toBe(3);
    expect(html).not.toContain('class="button');
    expect(html).toContain("Uninstalling Totum…");
  });

  it("un passo che non riesce lo dice, con «Try again» e «Close»", () => {
    const html = status("stopped", stopped);
    expect(html).toContain("The uninstall stopped");
    expect(html).toContain(
      "The step “Remove the hooks” didn't complete. Nothing after it was done; what was already done stays done.",
    );
    // L'errore del passo, con la sua etichetta e il suo dettaglio.
    expect(html).toContain('role="alert"');
    expect(html).toContain("The tool isn't installed on this computer");
    expect(html).toContain(">claude</div>");
    expect(count(html, "uninstall__step--failed")).toBe(1);
    expect(count(html, "uninstall__step--done")).toBe(2);
    expect(count(html, "uninstall__step--pending")).toBe(3);
    expect(html).toContain(">Close</button>");
    expect(html).toContain('class="button button--danger">Try again</button>');
    expect(html).not.toContain(">Uninstall</button>");
    expect(html).not.toContain(">Quit Totum</button>");
    expect(html).not.toContain("Totum is removed");
  });

  it("a disinstallazione conclusa: l'elenco, l'ultimo passo e l'uscita", () => {
    const html = status("done", completed);
    // Il foglio concluso è quello della tavola «Disinstalla»: mascotte, passi,
    // ultimo passo e azioni in fondo (AD-069).
    expect(html).toContain('class="dialog dialog--uninstall dialog--uninstallDone"');
    expect(html).toContain("Totum is removed");
    for (const text of [
      "2 phones unpaired",
      "Daemon stopped",
      "Hooks removed, settings restored",
      "Login item removed",
      "Identity, keys and logs deleted",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(count(html, "uninstall__step--done")).toBe(5);
    expect(html).toContain("Last step: drag Totum from Applications to the Trash.");
    expect(html).toContain(">Show in Finder</button>");
    expect(html).toContain('class="button button--primary">Quit Totum</button>');
    expect(html).not.toContain(">Try again</button>");
    expect(html).not.toContain(">Close</button>");
    // Nell'ordine: l'ultimo passo, poi le azioni.
    expect(html.indexOf("Last step:")).toBeLessThan(html.indexOf(">Show in Finder</button>"));
    expect(html.indexOf(">Show in Finder</button>")).toBeLessThan(html.indexOf(">Quit Totum</button>"));
  });

  it("dopo «Try again» i telefoni restano contati", () => {
    const afterRetry = status("done", mergeProgress(stopped, resumed));
    expect(afterRetry).toContain("2 phones unpaired");
    expect(afterRetry).toContain("Hooks removed, settings restored");
    expect(count(afterRetry, "uninstall__step--done")).toBe(6);
  });

  it("l'ultimo passo è quello del sistema: il disinstallatore di Windows, il pacchetto Debian o il file dell'AppImage", () => {
    // Fuori da macOS non c'è «Show in Finder», e l'uscita resta.
    const windows = status("done", completed, installerPlan);
    expect(windows).toContain("Last step: remove Totum from Apps › Installed apps.");
    expect(windows).not.toContain("Show in Finder");
    expect(windows).toContain(">Quit Totum</button>");
    expect(windows).toContain("Totum is removed");
    expect(count(windows, "uninstall__note")).toBe(1);
    // Col pacchetto Debian il comando si copia, dentro la frase tradotta.
    const deb = status("done", completed, packagePlan);
    expect(deb).toContain(
      'Last step: remove the package: <code class="uninstall__command">sudo apt remove totum</code>.',
    );
    expect(deb).not.toContain("Show in Finder");
    expect(deb).not.toContain("Apps › Installed apps");
    expect(deb).toContain(">Quit Totum</button>");
    // L'AppImage non ha disinstallatore: si cancella il file.
    const image = status("done", completed, appImagePlan);
    expect(image).toContain("Last step: delete the AppImage file.");
    expect(image).not.toContain("sudo apt remove");
    expect(image).not.toContain("Show in Finder");
  });

  it("una riga per stato, e il foglio passa da un momento all'altro", () => {
    const line = (step: StepProgress) => plain(renderToString(<StepLine step={step} />));
    expect(line({ step: "phones", state: "pending" })).toContain("Unpair the phones");
    expect(line({ step: "phones", state: "running" })).toContain("Unpairing phones…");
    expect(line({ step: "phones", state: "done", count: 3 })).toContain("3 phones unpaired");
    expect(line({ step: "phones", state: "done" })).toContain("Phones unpaired");
    expect(line({ step: "login", state: "failed", error: { kind: "autostartForeign", message: "x" } })).toContain(
      "Remove Totum from login",
    );
    expect(sheet({ phase: "running", progress: pending })).toContain("Uninstalling Totum…");
    expect(sheet({ phase: "done", progress: completed })).toContain("Totum is removed");
  });
});

describe("foglio della disinstallazione in italiano", () => {
  it("rende i testi dell'altra lingua inclusa nel pacchetto", async () => {
    await i18n.changeLanguage("it");
    const html = sheet();
    for (const text of [
      "Disinstallare Totum?",
      "Scegli cosa togliere. Niente fuori da questo elenco viene toccato.",
      "Ferma Totum e toglilo dall'accesso",
      "Sempre incluso",
      "Rimuovi gli hook da Claude Code e ZCode",
      "Ripristina le impostazioni originali di ogni agente",
      "Scollega 2 telefoni",
      "Vedranno questo computer come rimosso",
      "Elimina l'identità e i log di questo computer",
      "Una nuova installazione riparte come un computer nuovo",
      "Tieni le mie impostazioni per una reinstallazione",
      "Lingua, notifiche, aspetto",
      ">Disinstalla</button>",
      ">Annulla</button>",
    ]) {
      expect(html, text).toContain(text);
    }
    expect(html).not.toContain(">Uninstall</button>");
    const running = status("running", halfway);
    expect(running).toContain("Disinstallazione di Totum…");
    expect(running).toContain("2 telefoni scollegati");
    expect(running).toContain("Rimuovo gli hook…");
    const failed = status("stopped", stopped);
    expect(failed).toContain("La disinstallazione si è fermata");
    expect(failed).toContain(
      "Il passo «Rimuovere gli hook» non è riuscito. Niente dopo di lui è stato fatto; ciò che era già fatto resta fatto.",
    );
    expect(failed).toContain("Lo strumento non è installato su questo computer");
    expect(failed).toContain(">Riprova</button>");
    expect(failed).toContain(">Chiudi</button>");
    const done = status("done", completed);
    expect(done).toContain("Totum è stato rimosso");
    expect(done).toContain("Hook rimossi, impostazioni ripristinate");
    expect(done).toContain("Ultimo passo: trascina Totum da Applicazioni al Cestino.");
    expect(done).toContain(">Mostra nel Finder</button>");
    expect(done).toContain(">Esci da Totum</button>");
    const windows = status("done", completed, installerPlan);
    expect(windows).toContain("Ultimo passo: rimuovi Totum da App › App installate.");
    const deb = status("done", completed, packagePlan);
    expect(deb).toContain(
      'Ultimo passo: rimuovi il pacchetto: <code class="uninstall__command">sudo apt remove totum</code>.',
    );
    const image = status("done", completed, appImagePlan);
    expect(image).toContain("Ultimo passo: elimina il file AppImage.");
  });
});
