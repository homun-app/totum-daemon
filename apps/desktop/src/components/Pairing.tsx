// La finestra di pairing (466×598), nei suoi stati: l'attesa che il daemon
// sia pronto — fermo, o col canale del telefono spento —, il codice da
// scansionare, la conferma locale e l'esito. Mostra soltanto ciò che il
// processo Rust le dà: il QR è un disegno, mai l'URI.
//
// Il contenuto scorre sopra ([`ScrollArea`]) e le azioni — le due decisioni,
// l'esito, «New code» — stanno ferme in fondo, in una barra loro: con un
// contenuto più alto della finestra non se ne va nessun pulsante, e la
// sfumatura dice quando sotto c'è contenuto non ancora visto.
//
// Da DA5 lo stesso componente sta nel terzo passo del benvenuto: lì, col
// canale spento, il riquadro offre il pulsante che accende l'ascolto con il
// percorso delle impostazioni (`onEnableChannel`) invece del comando da
// terminale, e non c'è «Close» — la finestra ha già «Skip for now».
//
// In conferma il focus va al titolo, non al pulsante: «Codes match, connect»
// non si preme per sbaglio con Invio, e «Decline» viene prima nell'ordine di
// tabulazione.
//
// `compact` è il terzo passo del benvenuto, dove la finestra ha già il titolo:
// del codice da scansionare mostra soltanto il QR e la riga con il codice
// breve e il tempo che resta, come nella bozza.

import { useEffect, useRef, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { groupHex } from "../daemon/format";
import type { CommandError, DaemonView } from "../daemon/types";
import { countdown, fraction, groupShortCode, outcomeOf, qrSource, remainingMs } from "../pairing/format";
import type { Outcome } from "../pairing/format";
import type { PairingOpenedView, PairingView } from "../pairing/types";
import { ErrorNotice } from "./ErrorNotice";
import { DashedCircleIcon, Mascot, PhoneIcon, StatusDot } from "./Icons";
import { ScrollArea } from "./ScrollArea";
import { stateLabel, toneOf } from "./status";

export type PairingProps = {
  /** La vista del daemon: decide se il pairing può aprirsi. */
  daemon: DaemonView | null;
  /** La finestra aperta; `null` finché il processo non l'ha aperta. */
  opened: PairingOpenedView | null;
  /** L'ultima vista della finestra, dal thread che la segue. */
  status: PairingView | null;
  /** Una decisione è in corso, o è stata data e la finestra non l'ha ancora registrata. */
  busy: boolean;
  error: CommandError | null;
  /** Millisecondi dall'epoca; nelle prove è fissato. */
  now?: number;
  /** Quanto durava la finestra all'apertura: l'anello del conto alla rovescia. */
  totalMs?: number;
  onAccept: () => void;
  onDecline: () => void;
  onNewCode: () => void;
  onClose: () => void;
  onOpenConnections: () => void;
  /** L'utente vuole accendere l'ascolto del canale: il percorso delle
   * impostazioni, con la sua conferma. Assente, il riquadro mostra il comando
   * da terminale come in DA3. */
  onEnableChannel?: (() => void) | null;
  /** L'ascolto sta cambiando: il pulsante attende. */
  channelBusy?: boolean;
  /** Mostra «Close» dove l'esito non ha un'associazione: la finestra che ha
   * già un altro modo di uscire lo omette. */
  closable?: boolean;
  /** Il pairing dentro il benvenuto: soltanto il QR e la riga del codice. */
  compact?: boolean;
};

/** Porta il focus al titolo quando la conferma si presenta: l'utente deve
 * guardare i codici, non avere il pulsante già sotto mano. */
function useConfirmationTitle(state: PairingView["state"] | undefined) {
  const title = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (state === "awaitingConfirmation") {
      title.current?.focus();
    }
  }, [state]);
  return title;
}

export function Pairing({
  daemon,
  opened,
  status,
  busy,
  error,
  now = Date.now(),
  totalMs = 0,
  onAccept,
  onDecline,
  onNewCode,
  onClose,
  onOpenConnections,
  onEnableChannel = null,
  channelBusy = false,
  closable = true,
  compact = false,
}: PairingProps) {
  const { t } = useTranslation();
  const title = useConfirmationTitle(status?.state);

  // Ciò che scorre e le azioni, che stanno ferme in fondo: una coppia per
  // ogni stato della finestra. `centered` tiene al centro un contenuto breve.
  let content: ReactNode;
  let actions: ReactNode = null;
  let centered = false;
  // La conferma locale ha più aria attorno, nella pila e nella barra.
  let confirming = false;
  if (opened === null) {
    if (error !== null) {
      // Senza finestra aperta e con un rifiuto: lo dice l'avviso in alto, e
      // restano le due vie.
      content = null;
      actions = (
        <Actions ended>
          <button type="button" className="button button--primary" onClick={onNewCode}>
            {t("pairing.outcome.newCode")}
          </button>
          {closable && (
            <button type="button" className="button" onClick={onClose}>
              {t("pairing.outcome.close")}
            </button>
          )}
        </Actions>
      );
    } else {
      // L'attesa che il daemon sia pronto: fermo, o col canale spento.
      centered = true;
      content = (
        <Gate
          daemon={daemon}
          busy={busy}
          onEnableChannel={onEnableChannel}
          channelBusy={channelBusy}
        />
      );
    }
  } else {
    switch (status?.state) {
      case "awaitingConfirmation":
      case "committing": {
        const pending = status.state === "awaitingConfirmation" ? status.pending : null;
        const name = pending?.name ?? (status.state === "committing" ? status.name : null) ?? "";
        const expiresAtMs = status.state === "awaitingConfirmation" ? status.expiresAtMs : null;
        // In scrittura la decisione è già presa: i pulsanti restano spenti.
        const locked = busy || status.state === "committing";
        confirming = true;
        content = (
          <>
            <header className="pairing__phone">
              <span className="pairing__tile">
                <PhoneIcon />
              </span>
              <div className="pairing__phoneText">
                <h1 className="pairing__title pairing__title--phone" ref={title} tabIndex={-1}>
                  {t("pairing.confirm.title", { name })}
                </h1>
                {pending !== null && (
                  <div className="pairing__detail">
                    {t("pairing.confirm.fingerprint")}{" "}
                    <span className="pairing__mono">{groupHex(pending.fingerprint)}</span>
                  </div>
                )}
              </div>
            </header>
            {pending !== null && (
              <section className="pairing__box" aria-label={t("pairing.confirm.code")}>
                <div className="pairing__detail">{t("pairing.confirm.code")}</div>
                <div className="pairing__verify">{groupHex(pending.code)}</div>
                <div className="pairing__detail pairing__detail--center">
                  {t("pairing.confirm.codeHint")}
                  <br />
                  {t("pairing.confirm.codeHintDecline")}
                </div>
              </section>
            )}
            <p className="pairing__detail">{t("pairing.confirm.permissions")}</p>
            {status.state === "committing" && (
              <p className="pairing__note" role="status">
                {t("pairing.confirm.connecting")}
              </p>
            )}
            {expiresAtMs !== null && (
              <div className="pairing__detail pairing__detail--center">
                {t("pairing.confirm.expiresIn", { time: countdown(expiresAtMs, now) })}
              </div>
            )}
          </>
        );
        actions = (
          <Actions>
            <button type="button" className="button" disabled={locked} onClick={onDecline}>
              {t("pairing.confirm.decline")}
            </button>
            <button type="button" className="button button--primary" disabled={locked} onClick={onAccept}>
              {t("pairing.confirm.accept")}
            </button>
          </Actions>
        );
        break;
      }
      case "confirmed":
      case "ended": {
        // L'esito: l'associazione è scritta, oppure la finestra si è chiusa e
        // il motivo si legge in parole.
        const outcome = outcomeOf(status);
        const connected = outcome.key === "connected";
        centered = true;
        content = (
          <>
            {connected ? (
              <Mascot className="pairing__mascot" mood="happy" />
            ) : (
              <DashedCircleIcon className="pairing__dashed" />
            )}
            <h1 className="pairing__title pairing__title--center">{outcomeTitle(t, outcome)}</h1>
            <p className="pairing__detail pairing__detail--center">{outcomeText(t, outcome)}</p>
          </>
        );
        actions = (
          <Actions compact={connected} ended={!connected}>
            {connected ? (
              <>
                <button type="button" className="button" onClick={onOpenConnections}>
                  {t("pairing.outcome.openConnections")}
                </button>
                <button type="button" className="button button--primary" onClick={onClose}>
                  {t("pairing.outcome.done")}
                </button>
              </>
            ) : (
              <>
                <button type="button" className="button button--primary" onClick={onNewCode}>
                  {t("pairing.outcome.newCode")}
                </button>
                {closable && (
                  <button type="button" className="button" onClick={onClose}>
                    {t("pairing.outcome.close")}
                  </button>
                )}
              </>
            )}
          </Actions>
        );
        break;
      }
      default: {
        // In ascolto: il QR, il conto alla rovescia e il codice breve.
        const expiresAtMs = status?.state === "listening" ? status.expiresAtMs : opened.expiresAtMs;
        const left = remainingMs(expiresAtMs, now);
        content = (
          <>
            {/* Nel benvenuto il titolo l'ha già la finestra. */}
            {!compact && (
              <header className="pairing__head">
                <h1 className="pairing__title">{t("pairing.scan.title")}</h1>
                <p className="pairing__detail pairing__detail--center">{t("pairing.scan.hint")}</p>
              </header>
            )}
            <div className="pairing__qr">
              <img
                src={qrSource(opened.qrSvg)}
                alt={t("pairing.scan.qrAlt")}
                width={compact ? 200 : 232}
                height={compact ? 200 : 232}
              />
            </div>
            {compact ? (
              // Il benvenuto ha già il titolo: una riga sola, col codice e il
              // tempo che resta.
              <div className="pairing__typeOr" role="status">
                <span>{t("pairing.scan.orType")}</span>
                <code>{groupShortCode(opened.shortCode)}</code>
                <span>· {t("pairing.scan.expiresIn", { time: countdown(expiresAtMs, now) })}</span>
              </div>
            ) : (
              <>
                <div className="pairing__expires" role="status">
                  <Ring fraction={fraction(left, totalMs)} />
                  <span>{t("pairing.scan.expiresIn", { time: countdown(expiresAtMs, now) })}</span>
                </div>
                <div className="pairing__manual">
                  <div className="pairing__detail">{t("pairing.scan.manual")}</div>
                  <div className="pairing__code">{groupShortCode(opened.shortCode)}</div>
                  {opened.channelPort !== null && (
                    <div className="pairing__note">{t("pairing.scan.tlsChannel", { port: opened.channelPort })}</div>
                  )}
                </div>
              </>
            )}
          </>
        );
        break;
      }
    }
  }

  return (
    <main className="pairing">
      {error !== null && <ErrorNotice error={error} />}
      <ScrollArea
        className={`pairing__stack${centered ? " pairing__stack--center" : ""}`}
        center={centered}
        label={t("pairing.region")}
      >
        {content}
      </ScrollArea>
      {actions !== null && (
        <div className={`pairing__bar${confirming ? " pairing__bar--confirm" : ""}`}>{actions}</div>
      )}
    </main>
  );
}

/** Il titolo dell'esito: col nome del telefono quando la finestra lo ha visto. */
export function outcomeTitle(t: TFunction, outcome: Outcome): string {
  const name = outcome.name;
  switch (outcome.key) {
    case "connected":
      return name === null
        ? t("pairing.outcome.connected.titleNoName")
        : t("pairing.outcome.connected.title", { name });
    case "declined":
      return name === null
        ? t("pairing.outcome.declined.titleNoName")
        : t("pairing.outcome.declined.title", { name });
    case "cancelled":
      return name === null
        ? t("pairing.outcome.cancelled.titleNoName")
        : t("pairing.outcome.cancelled.title", { name });
    case "expired":
      return t("pairing.outcome.expired.title");
    case "attempts":
      return t("pairing.outcome.attempts.title");
    case "linkLost":
      return t("pairing.outcome.linkLost.title");
    case "failed":
      return t("pairing.outcome.failed.title");
    default:
      return t("pairing.outcome.interrupted.title");
  }
}

/** Il testo dell'esito, in parole. */
export function outcomeText(t: TFunction, outcome: Outcome): string {
  switch (outcome.key) {
    case "connected":
      return t("pairing.outcome.connected.body");
    case "declined":
      return t("pairing.outcome.declined.body");
    case "cancelled":
      return t("pairing.outcome.cancelled.body");
    case "expired":
      return t("pairing.outcome.expired.body");
    case "attempts":
      return t("pairing.outcome.attempts.body");
    case "linkLost":
      return t("pairing.outcome.linkLost.body");
    case "failed":
      return t("pairing.outcome.failed.body");
    default:
      return t("pairing.outcome.interrupted.body");
  }
}

/** L'anello del conto alla rovescia: si svuota con la finestra. */
function Ring({ fraction: left }: { fraction: number }) {
  const radius = 9;
  const circumference = 2 * Math.PI * radius;
  return (
    <svg className="pairing__ring" width="22" height="22" viewBox="0 0 22 22" aria-hidden="true" focusable="false">
      <circle cx="11" cy="11" r={radius} fill="none" stroke="var(--color-border-strong)" strokeWidth="2.5" />
      <circle
        cx="11"
        cy="11"
        r={radius}
        fill="none"
        stroke="var(--color-accent-text)"
        strokeWidth="2.5"
        strokeLinecap="round"
        strokeDasharray={`${circumference * left} ${circumference}`}
        transform="rotate(-90 11 11)"
      />
    </svg>
  );
}

/** Prima dell'apertura: il daemon deve essere in esecuzione col canale del
 * telefono acceso. In DA3 l'applicazione non lo accende da sola e mostra il
 * comando; nel benvenuto (DA5) lo accende con il percorso delle impostazioni. */
function Gate({
  daemon,
  busy,
  onEnableChannel,
  channelBusy,
}: {
  daemon: DaemonView | null;
  busy: boolean;
  onEnableChannel: (() => void) | null;
  channelBusy: boolean;
}) {
  const { t } = useTranslation();
  if (daemon === null || busy) {
    return (
      <span className="pairing__preparing" role="status">
        <StatusDot tone="pending" />
        {t("pairing.preparing")}
      </span>
    );
  }
  if (daemon.state !== "running") {
    return (
      <>
        <div className="pairing__status">
          <StatusDot tone={toneOf(daemon)} />
          {stateLabel(daemon, t)}
        </div>
        <p className="pairing__detail pairing__detail--center">{t("pairing.daemonOff.body")}</p>
      </>
    );
  }
  if (daemon.channel?.state === "off") {
    return (
      <section className="pairing__box" aria-labelledby="pairing-channel-title">
        <h1 className="pairing__boxTitle" id="pairing-channel-title">
          <DashedCircleIcon className="icon icon--warning" />
          {onEnableChannel === null ? t("pairing.channelOff.title") : t("settings.channel.network")}
        </h1>
        <p className="pairing__detail">{t("pairing.channelOff.body")}</p>
        {onEnableChannel === null ? (
          <>
            <p className="pairing__detail">{t("pairing.channelOff.command")}</p>
            <code className="pairing__command">{t("pairing.channelOff.commandLine")}</code>
          </>
        ) : (
          <button
            type="button"
            className="button button--primary"
            disabled={channelBusy}
            onClick={onEnableChannel}
          >
            {t("settings.channel.turnOn")}
          </button>
        )}
        <p className="pairing__note">{t("pairing.channelOff.waiting")}</p>
      </section>
    );
  }
  // In esecuzione col canale acceso: l'apertura sta per partire.
  return (
    <span className="pairing__preparing" role="status">
      <StatusDot tone="pending" />
      {t("pairing.preparing")}
    </span>
  );
}

/** Le azioni di uno stato, in fondo alla finestra: eguali e a tutta larghezza
 * quando sono due decisioni, larghe quanto il loro testo nell'esito. */
function Actions({
  children,
  compact = false,
  ended = false,
}: {
  children: ReactNode;
  /** L'esito con un'associazione: le azioni larghe quanto il loro testo. */
  compact?: boolean;
  /** Un esito senza associazione: «New code» e «Close», più piccole. */
  ended?: boolean;
}) {
  const variant = compact ? " pairing__actions--compact" : ended ? " pairing__actions--ended" : "";
  return <div className={`pairing__actions${variant}`}>{children}</div>;
}
