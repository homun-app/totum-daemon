import { afterEach, describe, expect, it } from "vitest";
import type { TFunction } from "i18next";
import i18n from "../i18n";
import { completed, halfway, pending, resumed, stopped } from "./fixtures";
import { DEFAULT_CHOICES, doneText, failedStep, hooksText, mergeProgress, packageCommandText, phonesText, planned, plannedSteps, resumeFrom, withStep } from "./format";
import type { UninstallChoices } from "./types";

const t = i18n.t as unknown as TFunction;

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("foglio della disinstallazione", () => {
  it("tutto spuntato tranne tenere le impostazioni, come nel processo", () => {
    expect(DEFAULT_CHOICES).toEqual({ unpairPhones: true, removeHooks: true, deleteIdentity: true, keepSettings: false });
    expect(plannedSteps(DEFAULT_CHOICES).map((step) => step.step)).toEqual([
      "phones",
      "stop",
      "hooks",
      "login",
      "identity",
      "settings",
    ]);
    expect(planned(DEFAULT_CHOICES)).toEqual(pending);
  });

  it("i passi seguono le scelte, e fermare il daemon e togliere l'avvio al login ci sono sempre", () => {
    const nothing: UninstallChoices = { unpairPhones: false, removeHooks: false, deleteIdentity: false, keepSettings: true };
    expect(plannedSteps(nothing).map((step) => step.step)).toEqual(["stop", "login"]);
    const kept: UninstallChoices = { ...DEFAULT_CHOICES, keepSettings: true };
    expect(plannedSteps(kept).map((step) => step.step)).toEqual(["phones", "stop", "hooks", "login", "identity"]);
  });

  it("la riga degli hook nomina soltanto gli agenti collegati, e senza non c'è", () => {
    expect(hooksText(["claude-code"], t)).toBe("Remove hooks from Claude Code");
    expect(hooksText(["claude-code", "zcode"], t)).toBe("Remove hooks from Claude Code and ZCode");
    expect(hooksText([], t)).toBeNull();
  });

  it("i telefoni contati, oppure «every phone» se il registro non si è potuto leggere; senza, la riga non c'è", () => {
    expect(phonesText(1, t)).toBe("Unpair 1 phone");
    expect(phonesText(2, t)).toBe("Unpair 2 phones");
    expect(phonesText(null, t)).toBe("Unpair every phone");
    expect(phonesText(0, t)).toBeNull();
  });

  it("il passo fallito è quello da cui riprendere", () => {
    expect(failedStep(halfway)).toBeNull();
    expect(resumeFrom(halfway)).toBeNull();
    expect(failedStep(stopped)?.step).toBe("hooks");
    expect(resumeFrom(stopped)).toBe("hooks");
    expect(resumeFrom(pending)).toBeNull();
  });

  it("ciò che un passo concluso ha fatto: i telefoni col loro numero, gli altri con la loro riga", () => {
    expect(doneText({ step: "phones", state: "done", count: 2 }, t)).toBe("2 phones unpaired");
    expect(doneText({ step: "phones", state: "done", count: 1 }, t)).toBe("1 phone unpaired");
    // Concluso in un'esecuzione precedente: il conteggio non si reinventa.
    expect(doneText({ step: "phones", state: "done" }, t)).toBe("Phones unpaired");
    expect(doneText({ step: "stop", state: "done" }, t)).toBe("Daemon stopped");
    expect(doneText({ step: "hooks", state: "done" }, t)).toBe("Hooks removed, settings restored");
    expect(doneText({ step: "login", state: "done" }, t)).toBe("Login item removed");
    expect(doneText({ step: "identity", state: "done" }, t)).toBe("Identity, keys and logs deleted");
    expect(doneText({ step: "settings", state: "done" }, t)).toBe("Settings removed");
  });

  it("lo stato di un passo com'è arrivato dal processo prende il posto di quello che c'era", () => {
    const running = withStep(pending, { step: "phones", state: "running" });
    expect(running.steps[0]!.state).toBe("running");
    expect(running.steps[1]!.state).toBe("pending");
    expect(running.finished).toBe(false);
    // Un passo che non è nella lista non si inventa.
    expect(withStep(pending, { step: "settings", state: "done" }).steps).toHaveLength(6);
  });

  it("dopo «Try again» i passi fatti prima restano fatti col numero che si sapeva", () => {
    const merged = mergeProgress(stopped, resumed);
    expect(merged.finished).toBe(true);
    expect(merged.steps[0]!).toEqual({ step: "phones", state: "done", count: 2 });
    expect(merged.steps[2]!).toEqual({ step: "hooks", state: "done" });
    // Senza una precedente, e con un numero nuovo, vale ciò che arriva.
    expect(mergeProgress(null, resumed).steps[0]!.count).toBeUndefined();
    expect(mergeProgress(pending, completed).steps[0]!.count).toBe(2);
  });

  it("l'ultimo passo col pacchetto Debian: la frase attorno al comando, che non si traduce", () => {
    expect(packageCommandText(t)).toEqual({
      before: "Last step: remove the package: ",
      command: "sudo apt remove totum",
      after: ".",
    });
  });

  it("in italiano", async () => {
    await i18n.changeLanguage("it");
    expect(packageCommandText(t)).toEqual({
      before: "Ultimo passo: rimuovi il pacchetto: ",
      command: "sudo apt remove totum",
      after: ".",
    });
    expect(hooksText(["claude-code", "zcode"], t)).toBe("Rimuovi gli hook da Claude Code e ZCode");
    expect(phonesText(2, t)).toBe("Scollega 2 telefoni");
    expect(phonesText(1, t)).toBe("Scollega 1 telefono");
    expect(phonesText(null, t)).toBe("Scollega ogni telefono");
    expect(doneText({ step: "phones", state: "done", count: 2 }, t)).toBe("2 telefoni scollegati");
    expect(doneText({ step: "hooks", state: "done" }, t)).toBe("Hook rimossi, impostazioni ripristinate");
  });
});
