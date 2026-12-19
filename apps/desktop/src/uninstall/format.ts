// Letture della disinstallazione, pure: dal piano e dall'avanzamento ai testi
// del foglio. I testi vengono dai file di lingua nei componenti, qui soltanto
// attraverso `t`.

import type { TFunction } from "i18next";
import type { AgentId } from "../agents/types";
import { joinNames } from "../autostart/format";
import type { StepProgress, UninstallChoices, UninstallProgress, UninstallStep } from "./types";

/** Tutto spuntato, come nel foglio; tenerle è l'unica scelta in più, spenta.
 * Sono le stesse scelte iniziali di `uninstall.rs`. */
export const DEFAULT_CHOICES: UninstallChoices = {
  unpairPhones: true,
  removeHooks: true,
  deleteIdentity: true,
  keepSettings: false,
};

/** La riga degli hook nomina soltanto gli agenti collegati; senza, la riga
 * non c'è. */
export function hooksText(agents: readonly AgentId[], t: TFunction): string | null {
  if (agents.length === 0) {
    return null;
  }
  const names = agents.map((id) => t(`agentsPage.names.${id}`));
  return t("uninstall.sheet.hooks", { agents: joinNames(names, t("common.and")) });
}

/** Quanti telefoni il foglio conta: `null` quando non si sanno, e la riga dice
 * «every phone». Senza telefoni la riga non c'è. */
export function phonesText(phones: number | null, t: TFunction): string | null {
  if (phones === null) {
    return t("uninstall.sheet.phonesEvery");
  }
  return phones > 0 ? t("uninstall.sheet.phones", { count: phones }) : null;
}

/** Il passo che ha fermato la disinstallazione, se c'è. */
export function failedStep(progress: UninstallProgress): StepProgress | null {
  return progress.steps.find((step) => step.state === "failed") ?? null;
}

/** Da quale passo riprendere con «Try again». */
export function resumeFrom(progress: UninstallProgress): UninstallStep | null {
  return failedStep(progress)?.step ?? null;
}

/** L'ultimo passo con il pacchetto Debian (DA7f), in tre parti: la frase
 * prima del comando, il comando — `sudo apt remove totum`, che non si
 * traduce e si copia — e ciò che la frase ha dopo. La frase intera sta nei
 * file di lingua, con il comando come segnaposto; il componente lo mostra in
 * `<code>`. */
export function packageCommandText(t: TFunction): { before: string; command: string; after: string } {
  const command = t("uninstall.sheet.done.packageCommand");
  const [before = "", after = ""] = t("uninstall.sheet.done.package", { command }).split(command);
  return { before, command, after };
}

/** Ciò che un passo concluso ha fatto: i telefoni col loro numero, gli altri
 * con la loro riga. Un passo concluso in un'esecuzione precedente non
 * reinventa il conteggio. */
export function doneText(step: StepProgress, t: TFunction): string {
  if (step.step === "phones" && step.count !== undefined) {
    return t("uninstall.step.phones.done", { count: step.count });
  }
  return t(`uninstall.step.${step.step}.done`);
}

/** I passi che la disinstallazione farà, prima che cominci: quelli scelti e,
 * sempre, fermare il daemon e togliere l'avvio al login. È lo stesso elenco
 * che compone il processo (`Choices::steps`), e serve alla finestra per
 * mostrarli in attesa appena si conferma. */
export function plannedSteps(choices: UninstallChoices): StepProgress[] {
  const steps: UninstallStep[] = [];
  if (choices.unpairPhones) {
    steps.push("phones");
  }
  steps.push("stop");
  if (choices.removeHooks) {
    steps.push("hooks");
  }
  steps.push("login");
  if (choices.deleteIdentity) {
    steps.push("identity");
  }
  if (!choices.keepSettings) {
    steps.push("settings");
  }
  return steps.map((step) => ({ step, state: "pending" }));
}

export function planned(choices: UninstallChoices): UninstallProgress {
  return { steps: plannedSteps(choices), finished: false };
}

/** L'avanzamento che il processo restituisce a «Try again» concluso: i passi
 * fatti prima del passo fallito risultano fatti, ma senza ciò che avevano
 * prodotto — il conteggio lo aveva dato l'esecuzione precedente —, così di
 * ogni passo concluso si tiene il numero che si sapeva. */
export function mergeProgress(
  previous: UninstallProgress | null,
  next: UninstallProgress,
): UninstallProgress {
  return {
    finished: next.finished,
    steps: next.steps.map((step) => {
      const before = previous?.steps.find((entry) => entry.step === step.step);
      return step.count === undefined && before?.state === "done" && before.count !== undefined
        ? { ...step, count: before.count }
        : step;
    }),
  };
}

/** Lo stato di un passo com'è arrivato dal processo, al posto di quello che
 * la finestra aveva. */
export function withStep(
  progress: UninstallProgress,
  update: StepProgress,
): UninstallProgress {
  return {
    ...progress,
    steps: progress.steps.map((entry) => (entry.step === update.step ? update : entry)),
  };
}
