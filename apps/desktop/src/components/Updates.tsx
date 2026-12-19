// La sezione Updates delle impostazioni (DA7d), come nella bozza: il riquadro
// dell'aggiornamento pronto con «Restart to update», il download automatico,
// il canale fra Stable e Beta e la riga della versione installata con l'ultimo
// controllo e «Check now». La vista arriva dal processo Rust, che è l'unico a
// parlare con la rete; un fallimento è una frase della lingua dell'interfaccia,
// mai un codice. Da dove non si controlla — fuori dall'applicazione
// installata, senza la chiave pubblica nel pacchetto — la sezione lo dice.

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { DaemonView } from "../daemon/types";
import {
  checkedAgo,
  daemonMismatch,
  isPreRelease,
  megabytes,
  percent,
  working,
} from "../updates/format";
import type { Channel, Release, UpdateView } from "../updates/types";
import type { UpdatePreferences } from "../updates/types";
import { Row, Section } from "./Setting";
import { Switch } from "./Switch";

const CHANNELS: readonly Channel[] = ["stable", "beta"];

export type UpdatesProps = {
  /** La vista degli aggiornamenti; `null` finché il processo non ha risposto. */
  view: UpdateView | null;
  /** Le preferenze: il canale e il download automatico. */
  updates: UpdatePreferences;
  /** La vista del daemon: se è di un'altra versione, una riga lo dice. */
  daemon: DaemonView | null;
  /** Un'altra azione lunga della pagina è in corso: tutto attende. */
  locked: boolean;
  /** L'istante di ora, per la riga dell'ultimo controllo. */
  now?: number;
  onChannel: (channel: Channel) => void;
  onAutoDownload: (on: boolean) => void;
  onCheck: () => void;
  onDownload: () => void;
  onInstall: () => void;
};

export function Updates({
  view,
  updates,
  daemon,
  locked,
  now = Date.now(),
  onChannel,
  onAutoDownload,
  onCheck,
  onDownload,
  onInstall,
}: UpdatesProps) {
  const { t } = useTranslation();
  const title = <Section id="settings-updates" title={t("updates.title")} />;
  // Prima della prima risposta del processo niente si presume.
  if (view === null) {
    return title;
  }
  const installed = t("updates.installed", { version: view.currentVersion });
  if (view.state === "unavailable") {
    return (
      <Section id="settings-updates" title={t("updates.title")}>
        <Row label={installed} note={t(`updates.unavailable.${view.reason}`)} />
      </Section>
    );
  }

  // Il canale scelto è quello delle preferenze, non quello della vista: la
  // vista lo porta soltanto quando cambia, e il controllo del canale nuovo
  // comincia appena la preferenza è scritta.
  const channel = updates.channel;
  const inProgress = working(view);
  // Mentre installa non si cambia più niente: l'applicazione sta per riavviare.
  const disabled = locked || view.state === "installing";
  const mismatch = daemonMismatch(daemon, view.currentVersion);
  const status =
    view.state === "checking" ? t("updates.checking") : checkedAgo(view.checkedAtMs, now, t);

  let lead: ReactNode = null;
  switch (view.state) {
    case "ready":
      lead = (
        <Offer
          ready
          update={view.update}
          action={t("updates.ready.action")}
          onAction={onInstall}
          disabled={locked}
        />
      );
      break;
    case "available":
      lead = (
        <Offer
          update={view.update}
          action={t("updates.available.action")}
          onAction={onDownload}
          disabled={locked}
        />
      );
      break;
    case "downloading": {
      const done = percent(view.receivedBytes, view.totalBytes);
      const label =
        done === null
          ? t("updates.downloading.size", {
              version: view.update.version,
              received: megabytes(view.receivedBytes),
            })
          : t("updates.downloading.percent", { version: view.update.version, percent: done });
      lead = (
        <Row label={label} muted>
          {done !== null && <Progress percent={done} label={label} />}
        </Row>
      );
      break;
    }
    case "installing":
      lead = <Row label={t("updates.installing")} muted />;
      break;
    case "error":
      lead = (
        <>
          <div className="updates__error" role="alert">
            {t(`updates.errors.${view.kind}`)}
          </div>
          {view.next?.action === "download" && (
            <Offer
              update={view.next.update}
              action={t("updates.available.action")}
              onAction={onDownload}
              disabled={locked}
            />
          )}
          {view.next?.action === "install" && (
            <Offer
              ready
              update={view.next.update}
              action={t("updates.ready.action")}
              onAction={onInstall}
              disabled={locked}
            />
          )}
        </>
      );
      break;
    default:
      break;
  }

  return (
    <Section id="settings-updates" title={t("updates.title")}>
      {lead}
      <Row label={t("updates.autoDownload")} htmlFor="updates-automatic">
        <Switch
          id="updates-automatic"
          checked={updates.autoDownload}
          disabled={disabled}
          onChange={onAutoDownload}
        />
      </Row>
      <Row label={t("updates.channel.label")}>
        <div className="segment" role="radiogroup" aria-label={t("updates.channel.label")}>
          {CHANNELS.map((option) => (
            <label key={option} className="segment__option">
              <input
                type="radio"
                className="segment__input"
                name="update-channel"
                value={option}
                checked={channel === option}
                disabled={disabled}
                onChange={() => onChannel(option)}
              />
              <span className="segment__label">{t(`updates.channel.${option}`)}</span>
            </label>
          ))}
        </div>
      </Row>
      {channel === "stable" && isPreRelease(view.currentVersion) && (
        <Row label={t("updates.channel.onBeta")} muted />
      )}
      {mismatch !== null && (
        <Row label={t("updates.daemonMismatch", { version: mismatch })} muted />
      )}
      <Row label={`${installed} · ${status}`}>
        <button
          type="button"
          className="linkbutton linkbutton--accent"
          disabled={inProgress || locked}
          onClick={onCheck}
        >
          {t("updates.checkNow")}
        </button>
      </Row>
    </Section>
  );
}

/** Il riquadro di un aggiornamento: pronto — scaricato e verificato, si
 * installa al riavvio — oppure disponibile, da scaricare. */
function Offer({
  ready = false,
  update,
  action,
  onAction,
  disabled,
}: {
  ready?: boolean;
  update: Release;
  action: string;
  onAction: () => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const title = ready
    ? t("updates.ready.title", { version: update.version })
    : t("updates.available.title", { version: update.version });
  return (
    <div
      className={`updateBox${ready ? "" : " updateBox--quiet"}`}
      role={ready ? "status" : undefined}
    >
      <div className="updateBox__text">
        <div className="updateBox__title">{title}</div>
        {ready && <div className="updateBox__body">{t("updates.ready.body")}</div>}
      </div>
      <button
        type="button"
        className={`button button--small${ready ? " button--primary" : ""}`}
        disabled={disabled}
        onClick={onAction}
      >
        {action}
      </button>
    </div>
  );
}

/** La barra di avanzamento, con la percentuale dichiarata dal server. */
function Progress({ percent: done, label }: { percent: number; label: string }) {
  return (
    <div
      className="updates__bar"
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={done}
    >
      <span className="updates__barFill" style={{ width: `${done}%` }} />
    </div>
  );
}
