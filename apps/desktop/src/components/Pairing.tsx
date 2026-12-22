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
// Dal 22 dicembre 2026 (AD-071) i permessi si scelgono dove si conferma il
// codice: [`GrantsControl`] con «See and answer my agents» acceso e
// l'interruttore delle sessioni, e il clic su «Codes match, connect» li applica
// nello stesso commit che crea la voce — nessun secondo passaggio. Da AD-070
// il foglio mostra gli stati veri: il conflitto con un telefono già attivo —
// «Revoke and pair again» — e una finestra già aperta altrove, che si annulla
// con un clic anziché bloccare.
//
// Da DA5 lo stesso componente sta nel terzo passo del benvenuto, dove non c'è
// «Close» — la finestra ha già «Skip for now». Col canale del telefono spento
// (dal 21 dicembre 2026, dal feedback sul primo DMG) il riquadro offre in
// entrambe le finestre il pulsante che accende l'ascolto dall'applicazione
// stessa, con un clic: `onEnableChannel` è il percorso delle impostazioni di
// DA4 — il daemon fermato, `channel.json` scritto sotto lock, il daemon
// riavviato —, la finestra ne segue l'avanzamento dalla vista del daemon e un
// errore resta nel riquadro, col pulsante che ritenta. Il comando da terminale
// non si mostra più. `onStart`, dove la finestra può, avvia il daemon fermo.
//
// In conferma il focus va al titolo, non al pulsante: «Codes match, connect»
// non si preme per sbaglio con Invio, e «Decline» viene prima nell'ordine di
// tabulazione.
//
// `compact` è il terzo passo del benvenuto, dove la finestra ha già il titolo:
// del codice da scansionare mostra soltanto il QR e la riga con il codice
// breve e il tempo che resta, come nella bozza.

import { useEffect, useRef, useState, type ReactNode } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { groupHex } from "../daemon/format";
import type { CommandError, DaemonView } from "../daemon/types";
import { countdown, fraction, groupShortCode, outcomeOf, qrSource, remainingMs } from "../pairing/format";
import type { Outcome } from "../pairing/format";
import type { PairingOpenedView, PairingView } from "../pairing/types";
import { DEFAULT_CHOICE } from "../permissions/grants";
import type { PermissionChoice } from "../permissions/types";
import { ErrorNotice } from "./ErrorNotice";
import { GrantsControl } from "./GrantsControl";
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
  /** «Codes match, connect», coi permessi scelti (AD-071). */
  onAccept: (choice: PermissionChoice) => void;
  onDecline: () => void;
  onNewCode: () => void;
  onClose: () => void;
  onOpenConnections: () => void;
  /** Annulla dal computer la finestra che il daemon tiene e ne apre una nuova
   * (AD-070): la via d'uscita da «una finestra di pairing è già aperta».
   * Assente, il riquadro lo dice e offre soltanto «Close». */
  onReplace?: (() => void) | null;
  /** «Revoke and pair again» (AD-070): revoca il telefono già attivo con la
   * stessa chiave e apre una finestra nuova. */
  onRevokeAndPair?: ((controllerId: string) => void) | null;
  /** L'utente ha premuto «Turn on phone channel»: il percorso delle
   * impostazioni (DA4), senza un'altra conferma — il riquadro ha già detto
   * che il daemon riavvia. Assente, il riquadro lo dice e non offre nulla. */
  onEnableChannel?: (() => void) | null;
  /** L'ascolto sta cambiando: il pulsante attende e la riga dice cosa fa il
   * daemon. */
  channelBusy?: boolean;
  /** L'ascolto non si è acceso: lo dice il riquadro, e il pulsante ritenta. */
  channelError?: CommandError | null;
  /** Avvia il daemon, dove la finestra può: col daemon fermo il riquadro lo
   * offre al posto di rimandare altrove. */
  onStart?: (() => void) | null;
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
  onReplace = null,
  onRevokeAndPair = null,
  onEnableChannel = null,
  channelBusy = false,
  channelError = null,
  onStart = null,
  closable = true,
  compact = false,
}: PairingProps) {
  const { t } = useTranslation();
  const title = useConfirmationTitle(status?.state);
  // I permessi scelti (AD-071): il valore predefinito per ogni telefono nuovo
  // che si propone, e restano quelli finché la finestra è la stessa.
  const proposed = status?.state === "awaitingConfirmation" ? status.pending.controllerId : null;
  const [choice, setChoice] = useState<PermissionChoice>(DEFAULT_CHOICE);
  useEffect(() => {
    if (proposed !== null) {
      setChoice(DEFAULT_CHOICE);
    }
  }, [proposed]);
  const replaceBusy = busy;

  // Ciò che scorre e le azioni, che stanno ferme in fondo: una coppia per
  // ogni stato della finestra. `centered` tiene al centro un contenuto breve.
  let content: ReactNode;
  let actions: ReactNode = null;
  let centered = false;
  // La conferma locale ha più aria attorno, nella pila e nella barra.
  let confirming = false;
  // AD-070: una finestra aperta altrove ha il suo riquadro, non l'avviso in
  // alto — non è un errore da correggere, è una situazione con una via d'uscita.
  const alreadyBox =
    opened === null &&
    error !== null &&
    error.kind === "pairing" &&
    error.reason === "alreadyOpen" &&
    onReplace !== null;
  if (opened === null) {
    if (alreadyBox) {
      // AD-070: una finestra aperta altrove — una conferma data da un'altra
      // esecuzione, un telefono che aspetta — non blocca mai: si annulla dal
      // computer e si apre una nuova, con un clic.
      centered = true;
      content = (
        <section className="pairing__box" aria-labelledby="pairing-already-title">
          <h1 className="pairing__boxTitle" id="pairing-already-title">
            <DashedCircleIcon className="icon icon--warning" />
            {t("pairing.alreadyOpen.title")}
          </h1>
          <p className="pairing__detail">{t("pairing.alreadyOpen.body")}</p>
          <p className="pairing__detail">{t("pairing.alreadyOpen.hint")}</p>
        </section>
      );
      actions = (
        <Actions>
          <button type="button" className="button button--primary" disabled={replaceBusy} onClick={onReplace}>
            {t("pairing.alreadyOpen.replace")}
          </button>
        </Actions>
      );
    } else if (error !== null) {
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
      const gate = gateOf(t, {
        daemon,
        busy,
        onEnableChannel,
        channelBusy,
        channelError,
        onStart,
      });
      content = gate.content;
      actions = gate.actions;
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
            {pending !== null && (
              <GrantsControl choice={choice} disabled={locked} onChange={setChoice} />
            )}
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
            <button
              type="button"
              className="button button--primary"
              disabled={locked}
              onClick={() => onAccept(choice)}
            >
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
        // AD-070: il conflitto con un telefono già attivo ha la sua via
        // d'uscita — revocarlo e associare di nuovo — quando c'è chi lo fa.
        const target = outcome.key === "alreadyPaired" ? outcome.conflict : null;
        const revoke = target != null && onRevokeAndPair !== null;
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
          <Actions compact={connected || revoke} ended={!connected && !revoke}>
            {connected ? (
              <>
                <button type="button" className="button" onClick={onOpenConnections}>
                  {t("pairing.outcome.openConnections")}
                </button>
                <button type="button" className="button button--primary" onClick={onClose}>
                  {t("pairing.outcome.done")}
                </button>
              </>
            ) : revoke && target !== null ? (
              <>
                {closable && (
                  <button type="button" className="button" onClick={onClose}>
                    {t("pairing.outcome.close")}
                  </button>
                )}
                <button
                  type="button"
                  className="button button--primary"
                  disabled={busy}
                  onClick={() => onRevokeAndPair?.(target.controllerId)}
                >
                  {t("pairing.outcome.revokeAndPair")}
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
      {error !== null && !alreadyBox && <ErrorNotice error={error} />}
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
    case "cancelledHere":
      return t("pairing.outcome.cancelledHere.title");
    case "alreadyPaired":
      return name === null
        ? t("pairing.outcome.alreadyPaired.titleNoName")
        : t("pairing.outcome.alreadyPaired.title", { name });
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
    case "cancelledHere":
      return t("pairing.outcome.cancelledHere.body");
    case "alreadyPaired":
      return t("pairing.outcome.alreadyPaired.body", {
        name: outcome.conflict?.name ?? t("common.empty"),
      });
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
 * telefono acceso. Non è un componente: restituisce il riquadro per il
 * contenuto che scorre e l'azione — accendere il canale, avviare il daemon —
 * per la barra in fondo. Mentre il canale si accende la finestra resta sul
 * suo riquadro, qualunque cosa stia facendo il daemon, e lo dice. Non è un
 * componente — restituisce una coppia, non elementi —, così non ha hook
 * propri: la traduzione gliela dà chi lo chiama. */
function gateOf(
  t: TFunction,
  {
    daemon,
    busy,
    onEnableChannel,
    channelBusy,
    channelError,
    onStart,
  }: {
    daemon: DaemonView | null;
    busy: boolean;
    onEnableChannel: (() => void) | null;
    channelBusy: boolean;
    channelError: CommandError | null;
    onStart: (() => void) | null;
  },
) {
  const channel = (
    progress: string,
    error: CommandError | null = null,
  ): { content: ReactNode; actions: ReactNode } => ({
    content: (
      <section className="pairing__box" aria-labelledby="pairing-channel-title">
        <h1 className="pairing__boxTitle" id="pairing-channel-title">
          <DashedCircleIcon className="icon icon--warning" />
          {t("pairing.channelOff.title")}
        </h1>
        <p className="pairing__detail">{t("pairing.channelOff.body")}</p>
        <p className="pairing__detail">{t("pairing.channelOff.restart")}</p>
        {error !== null && (
          <p className="pairing__error" role="alert">
            {t(`errors.${error.kind}`)}
            {error.message !== "" && <span className="pairing__errorDetail">{error.message}</span>}
          </p>
        )}
        {progress !== "" && (
          <p className="pairing__note pairing__progress" role="status">
            <StatusDot tone="pending" />
            {progress}
          </p>
        )}
        <p className="pairing__note">{t("pairing.channelOff.waiting")}</p>
      </section>
    ),
    actions:
      onEnableChannel === null ? null : (
        <Actions>
          <button
            type="button"
            className="button button--primary"
            disabled={channelBusy}
            onClick={onEnableChannel}
          >
            {t("pairing.channelOff.turnOn")}
          </button>
        </Actions>
      ),
  });

  // Il canale si sta accendendo: il daemon si ferma, il file è scritto, il
  // daemon riparte — e la finestra resta qui, qualunque vista arrivi.
  if (channelBusy) {
    const state = daemon?.state;
    return channel(
      state === "stopping"
        ? t("pairing.channelOff.stopping")
        : state === "starting"
          ? t("pairing.channelOff.starting")
          : t("pairing.channelOff.turningOn"),
    );
  }
  if (daemon === null || busy) {
    return {
      content: (
        <span className="pairing__preparing" role="status">
          <StatusDot tone="pending" />
          {t("pairing.preparing")}
        </span>
      ),
      actions: null,
    };
  }
  if (daemon.state !== "running") {
    return {
      content: (
        <>
          <div className="pairing__status">
            <StatusDot tone={toneOf(daemon)} />
            {stateLabel(daemon, t)}
          </div>
          <p className="pairing__detail pairing__detail--center">{t("pairing.daemonOff.body")}</p>
        </>
      ),
      actions:
        onStart === null ? null : (
          <Actions>
            <button type="button" className="button button--primary" onClick={onStart}>
              {t("daemon.start")}
            </button>
          </Actions>
        ),
    };
  }
  if (daemon.channel?.state === "off") {
    return channel("", channelError);
  }
  // In esecuzione col canale acceso: l'apertura sta per partire.
  return {
    content: (
      <span className="pairing__preparing" role="status">
        <StatusDot tone="pending" />
        {t("pairing.preparing")}
      </span>
    ),
    actions: null,
  };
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
