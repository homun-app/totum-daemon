// Il foglio della disinstallazione (DA6), in tre momenti: le scelte, con tutto
// spuntato e «Stop Totum and remove it from login» sempre incluso; l'avanzamento
// dei passi, mentre vengono eseguiti e annunciati dal processo; la fine, sia
// quando un passo non riesce — lo dice, con «Try again» dal passo fallito — sia
// quando Totum è rimosso, con l'ultimo passo del programma e l'uscita.
//
// Come gli altri dialoghi sta sopra la finestra, che chi lo mostra rende
// `inert`: nelle scelte il focus entra su «Cancel», dopo un fallimento su
// «Close»; mentre i passi girano, e a disinstallazione conclusa, `Escape` non
// chiude nulla.
//
// A disinstallazione conclusa il foglio è quello della tavola «Disinstalla»
// della bozza: la mascotte spenta col titolo, una riga per passo con la spunta,
// il riquadro dell'ultimo passo e le azioni in fondo.

import { useEffect, useId, useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { AgentId } from "../agents/types";
import type { CommandError } from "../daemon/types";
import { doneText, failedStep, hooksText, packageCommandText, phonesText } from "../uninstall/format";
import type {
  StepProgress,
  UninstallChoices,
  UninstallPlan,
  UninstallProgress,
} from "../uninstall/types";
import { ConfirmDialog } from "./ConfirmDialog";
import { ErrorNotice } from "./ErrorNotice";
import { CheckIcon, ErrorIcon, Mascot, StatusDot } from "./Icons";

/** I momenti del foglio: le scelte, i passi in corso, un passo fallito, la fine. */
export type UninstallPhase = "choosing" | "running" | "stopped" | "done";

export type UninstallDialogProps = {
  phase: UninstallPhase;
  plan: UninstallPlan;
  /** Gli agenti collegati: soltanto loro hanno una riga. */
  agents: readonly AgentId[];
  choices: UninstallChoices;
  progress: UninstallProgress | null;
  onChoices: (choices: UninstallChoices) => void;
  onConfirm: () => void;
  onCancel: () => void;
  onRetry: () => void;
  onClose: () => void;
  onShowInFinder: () => void;
  onQuit: () => void;
};

export function UninstallDialog({
  phase,
  plan,
  agents,
  choices,
  progress,
  onChoices,
  onConfirm,
  onCancel,
  onRetry,
  onClose,
  onShowInFinder,
  onQuit,
}: UninstallDialogProps) {
  if (phase === "choosing") {
    return (
      <UninstallSheet
        plan={plan}
        agents={agents}
        choices={choices}
        onChoices={onChoices}
        onConfirm={onConfirm}
        onCancel={onCancel}
      />
    );
  }
  return (
    <UninstallStatus
      phase={phase}
      progress={progress}
      plan={plan}
      onRetry={onRetry}
      onClose={onClose}
      onShowInFinder={onShowInFinder}
      onQuit={onQuit}
    />
  );
}

/** Una scelta del foglio: una casella, il testo e la sua nota. */
function Choice({
  checked,
  disabled = false,
  onChange,
  label,
  note,
}: {
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  note: string;
}) {
  const id = useId();
  return (
    <label className="choice" htmlFor={id}>
      <input
        type="checkbox"
        className="choice__input"
        id={id}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
      />
      <span className="choice__text">
        <span className="choice__label">{label}</span>
        <span className="choice__note">{note}</span>
      </span>
    </label>
  );
}

/** Le scelte: tutto spuntato tranne tenere le impostazioni; gli agenti
 * collegati e i telefoni associati, se ci sono. */
export function UninstallSheet({
  plan,
  agents,
  choices,
  onChoices,
  onConfirm,
  onCancel,
}: {
  plan: UninstallPlan;
  agents: readonly AgentId[];
  choices: UninstallChoices;
  onChoices: (choices: UninstallChoices) => void;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const hooks = hooksText(agents, t);
  const phones = phonesText(plan.phones, t);
  return (
    <ConfirmDialog
      className="dialog--uninstallSheet"
      title={t("uninstall.sheet.title")}
      body={t("uninstall.sheet.intro")}
      confirmLabel={t("uninstall.sheet.confirm")}
      danger
      dangerFill
      split
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div className="uninstall">
        <Choice
          checked
          disabled
          onChange={() => {}}
          label={t("uninstall.sheet.stop")}
          note={t("uninstall.sheet.alwaysIncluded")}
        />
        {hooks !== null && (
          <Choice
            checked={choices.removeHooks}
            onChange={(removeHooks) => onChoices({ ...choices, removeHooks })}
            label={hooks}
            note={t("uninstall.sheet.hooksNote")}
          />
        )}
        {phones !== null && (
          <Choice
            checked={choices.unpairPhones}
            onChange={(unpairPhones) => onChoices({ ...choices, unpairPhones })}
            label={phones}
            note={t("uninstall.sheet.phonesNote")}
          />
        )}
        <Choice
          checked={choices.deleteIdentity}
          onChange={(deleteIdentity) => onChoices({ ...choices, deleteIdentity })}
          label={t("uninstall.sheet.identity")}
          note={t("uninstall.sheet.identityNote")}
        />
        <Choice
          checked={choices.keepSettings}
          onChange={(keepSettings) => onChoices({ ...choices, keepSettings })}
          label={t("uninstall.sheet.keepSettings")}
          note={t("uninstall.sheet.keepSettingsNote")}
        />
      </div>
    </ConfirmDialog>
  );
}

/** I passi mentre girano, dopo un fallimento e a disinstallazione conclusa. */
export function UninstallStatus({
  phase,
  progress,
  plan,
  onRetry,
  onClose,
  onShowInFinder,
  onQuit,
}: {
  phase: Exclude<UninstallPhase, "choosing">;
  progress: UninstallProgress | null;
  plan: UninstallPlan;
  onRetry: () => void;
  onClose: () => void;
  onShowInFinder: () => void;
  onQuit: () => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const failed = progress === null ? null : failedStep(progress);

  // Dopo un fallimento il focus entra sull'azione sicura; a disinstallazione
  // conclusa, sul dialogo stesso, così nessun pulsante è pronto per sbaglio.
  useEffect(() => {
    if (phase === "stopped") {
      close.current?.focus();
    } else if (phase === "done") {
      dialog.current?.focus();
    }
  }, [phase]);

  const title =
    phase === "done"
      ? t("uninstall.sheet.done.title")
      : phase === "stopped"
        ? t("uninstall.sheet.stopped.title")
        : t("uninstall.sheet.running");
  const trash = plan.programRemoval === "trash";

  let head: ReactNode;
  if (phase === "done") {
    head = (
      <div className="uninstall__head">
        <Mascot className="uninstall__mascot" />
        <h2 className="dialog__title" id={`${id}-title`}>
          {title}
        </h2>
      </div>
    );
  } else {
    head = (
      <h2 className="dialog__title" id={`${id}-title`}>
        {title}
      </h2>
    );
  }

  return (
    <div className="overlay">
      <div
        className={`dialog dialog--uninstall${phase === "done" ? " dialog--uninstallDone" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        tabIndex={-1}
        ref={dialog}
        onKeyDown={(event) => {
          // Mentre i passi girano, e a fine strada, non c'è nulla da annullare.
          if (event.key === "Escape" && phase === "stopped") {
            event.stopPropagation();
            onClose();
          }
        }}
      >
        {head}
        {phase === "stopped" && failed !== null && (
          <>
            <p className="dialog__body">
              {t("uninstall.sheet.stopped.body", { step: t(`uninstall.step.${failed.step}.name`) })}
            </p>
            <ErrorNotice error={errorOf(failed)} />
          </>
        )}
        {progress !== null && (
          <ul className="uninstall__steps">
            {progress.steps.map((step) => (
              <StepLine key={step.step} step={step} />
            ))}
          </ul>
        )}
        {phase === "done" && <LastStep removal={plan.programRemoval} />}
        <div className="dialog__actions dialog__actions--split">
          {phase === "stopped" && (
            <>
              <button type="button" className="button" ref={close} onClick={onClose}>
                {t("uninstall.sheet.stopped.close")}
              </button>
              <button type="button" className="button button--danger" onClick={onRetry}>
                {t("uninstall.sheet.stopped.tryAgain")}
              </button>
            </>
          )}
          {phase === "done" && (
            <>
              {trash && (
                <button type="button" className="button" onClick={onShowInFinder}>
                  {t("uninstall.sheet.done.showInFinder")}
                </button>
              )}
              <button type="button" className="button button--primary" onClick={onQuit}>
                {t("uninstall.sheet.done.quit")}
              </button>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

/** L'errore di un passo fallito, in forma tipizzata: se il processo non ne ha
 * dato uno, è quello interno dell'applicazione. */
function errorOf(step: StepProgress): CommandError {
  return step.error ?? { kind: "internal", message: "" };
}

/** L'ultimo passo, quello dei file del programma (DA7f), nel riquadro della
 * bozza: dipende da come si tolgono su questo sistema — il Cestino, il
 * disinstallatore, il pacchetto, il file dell'AppImage —; col pacchetto Debian
 * il comando si copia. */
export function LastStep({ removal }: { removal: UninstallPlan["programRemoval"] }) {
  const { t } = useTranslation();
  if (removal !== "package") {
    return <div className="uninstall__note">{t(`uninstall.sheet.done.${removal}`)}</div>;
  }
  const { before, command, after } = packageCommandText(t);
  return (
    <div className="uninstall__note">
      {before}
      <code className="uninstall__command">{command}</code>
      {after}
    </div>
  );
}

/** Una riga dell'avanzamento: il segno dello stato e ciò che il passo fa o
 * ha fatto. */
export function StepLine({ step }: { step: StepProgress }) {
  const { t } = useTranslation();
  const text =
    step.state === "running"
      ? t(`uninstall.step.${step.step}.running`)
      : step.state === "done"
        ? doneText(step, t)
        : t(`uninstall.step.${step.step}.name`);
  return (
    <li
      className={`uninstall__step uninstall__step--${step.state}`}
      aria-current={step.state === "running" ? "step" : undefined}
    >
      <span className="uninstall__mark" aria-hidden="true">
        {step.state === "done" ? (
          <CheckIcon />
        ) : step.state === "failed" ? (
          <ErrorIcon />
        ) : step.state === "running" ? (
          <StatusDot tone="pending" />
        ) : null}
      </span>
      <span className="uninstall__stepText">{text}</span>
    </li>
  );
}
