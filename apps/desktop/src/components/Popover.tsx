// Il popover (360×560): intestazione con nome, stato e l'ingranaggio che
// apre le impostazioni (DA4), ciò che aspetta l'utente, i conteggi delle
// sessioni, i telefoni associati, gli agenti, il banner «Update ready» quando
// c'è un pacchetto pronto (DA7d) e, in fondo, «Pair a phone», «Connections…»
// e «Quit Totum». Con il daemon fermo mostra lo stato vuoto con «Start
// daemon». Non mostra ciò che il daemon non espone.

import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import type { AdapterView, CommandError, ControllerEntry, DaemonView } from "../daemon/types";
import {
  PILL_KEYS,
  PILL_STATES,
  WAITING_STATES,
  countByState,
  tileInitial,
  tileTone,
  waitingCount,
} from "../daemon/format";
import type { UpdateView } from "../updates/types";
import { ErrorNotice } from "./ErrorNotice";
import {
  DownloadIcon,
  ErrorIcon,
  Mascot,
  PhoneIcon,
  QrIcon,
  QuestionIcon,
  SettingsIcon,
  StatusDot,
  WarningIcon,
} from "./Icons";
import { agentName, agentStatus, shortPermissions } from "./summaries";
import { canStart, statusLabel, toneOf } from "./status";

export type PopoverProps = {
  view: DaemonView | null;
  /** I controller, soltanto con il daemon in esecuzione. */
  controllers: ControllerEntry[] | null;
  busy: boolean;
  error: CommandError | null;
  onStart: () => void;
  /** «Pair a phone»: apre la finestra di pairing. */
  onPair: () => void;
  onConnections: () => void;
  /** «Settings…»: apre la finestra Connections sulle impostazioni. */
  onSettings: () => void;
  /** Lo stato degli aggiornamenti (DA7d): con un pacchetto pronto il banner
   * «Update ready»; `null` prima della prima risposta, e allora non c'è. */
  update?: UpdateView | null;
  /** «Restart to update»: ferma il daemon, installa e riavvia. */
  onInstallUpdate?: () => void;
  onQuit: () => void;
  onDismissError: () => void;
};

type WaitingState = (typeof WAITING_STATES)[number];

/** `1 approval, 1 question`: i tipi che aspettano, con il loro conteggio. */
export function waitingDetail(
  entries: readonly { state: WaitingState; count: number }[],
  t: TFunction,
): string {
  return entries
    .filter((entry) => entry.count > 0)
    .map((entry) => t(`sessions.pill.${PILL_KEYS[entry.state]}`, { count: entry.count }))
    .join(", ");
}

export function Popover({
  view,
  controllers,
  busy,
  error,
  onStart,
  onPair,
  onConnections,
  onSettings,
  update = null,
  onInstallUpdate,
  onQuit,
  onDismissError,
}: PopoverProps) {
  const { t } = useTranslation();
  const running = view?.state === "running" ? view : null;
  const hub = running?.hub ?? null;
  const waiting = hub ? waitingCount(hub.sessions) : 0;
  const detail = hub
    ? waitingDetail(WAITING_STATES.map((state) => ({ state, count: countByState(hub.sessions, state) })), t)
    : "";
  const phones = controllers?.filter((entry) => entry.state === "active") ?? [];
  // Durante un avvio o un arresto il corpo aspetta l'esito; senza un dato dal
  // processo non si mostra né lo stato vuoto né i dati.
  const empty = view !== null && running === null && view.state !== "starting" && view.state !== "stopping";
  const startable = canStart(view);
  const tone = toneOf(view);
  // Fermo, o senza uno stato da mostrare: la mascotte è grigia e non c'è un
  // punto colorato accanto alle parole.
  const off = tone === "stopped" || tone === "off";

  return (
    <main className="popover">
      <header className="popover__header">
        <Mascot className={`popover__mascot${off ? " popover__mascot--off" : ""}`} mood={off ? "off" : "neutral"} />
        <div className="popover__heading">
          <div className="popover__wordmark">{t("popover.title")}</div>
          <div className={`popover__status popover__status--${tone}`}>
            {!off && <StatusDot tone={tone} />}
            {statusLabel(view, t)}
          </div>
        </div>
        <button
          type="button"
          className="popover__settings"
          aria-label={t("popover.settingsLabel")}
          title={t("popover.settings")}
          onClick={onSettings}
        >
          <SettingsIcon />
        </button>
      </header>

      <div className="popover__body">
        {running !== null && hub !== null && waiting > 0 && (
          <section className="waiting" aria-live="polite">
            <WarningIcon />
            <div>
              <div className="waiting__title">{t("sessions.waiting", { count: waiting })}</div>
              <div className="waiting__detail">
                {detail}. {t("sessions.waitingHint")}
              </div>
            </div>
          </section>
        )}

        {running !== null && hub !== null && (
          <section className="pills" aria-label={t("sessions.label")}>
            {PILL_STATES.map((state) => (
              <span key={state} className={`pill pill--${PILL_KEYS[state]}`}>
                <PillIcon state={state} />
                {t(`sessions.pill.${PILL_KEYS[state]}`, { count: countByState(hub.sessions, state) })}
              </span>
            ))}
          </section>
        )}

        {running !== null && phones.length > 0 && (
          <section className="section">
            <h2 className="section__title">{t("popover.phones")}</h2>
            <ul className="list">
              {phones.map((phone) => (
                <li key={phone.controllerId} className="list__row">
                  <PhoneIcon />
                  <div className="list__text">
                    <div className="list__name">{phone.name}</div>
                    <div className="list__note">
                      {phone.localTest ? t("phones.localTest") : shortPermissions(phone, t)}
                    </div>
                  </div>
                </li>
              ))}
            </ul>
          </section>
        )}

        {running !== null && hub !== null && hub.adapters.length > 0 && (
          <section className="section">
            <h2 className="section__title">{t("agents.label")}</h2>
            <ul className="list list--agents">
              {hub.adapters.map((adapter) => (
                <AgentRow key={adapter.name} adapter={adapter} />
              ))}
            </ul>
          </section>
        )}

        {empty && (
          <section className="empty">
            <p className="empty__title">
              {view.state === "stopped" ? t("popover.empty.stopped") : statusLabel(view, t)}
            </p>
            {view.state === "error" && <p className="empty__detail">{view.message}</p>}
            {startable && <p className="empty__hint">{t("popover.empty.hint")}</p>}
            {startable && (
              <button type="button" className="button button--primary" disabled={busy} onClick={onStart}>
                {t("daemon.start")}
              </button>
            )}
          </section>
        )}

        {update?.state === "ready" && (
          <section className="updateBanner" aria-label={t("popover.updateReady", { version: update.update.version })}>
            <DownloadIcon />
            <button type="button" className="updateBanner__text" onClick={onSettings}>
              {t("popover.updateReady", { version: update.update.version })}
            </button>
            <button
              type="button"
              className="updateBanner__action"
              disabled={busy}
              onClick={onInstallUpdate}
            >
              {t("popover.restartToUpdate")}
            </button>
          </section>
        )}

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}
      </div>

      <footer className="popover__footer">
        {/* Il pairing ha bisogno del daemon in esecuzione. */}
        {running !== null && (
          <button type="button" className="button button--primary" onClick={onPair}>
            <QrIcon />
            {t("pairing.action")}
          </button>
        )}
        <div className="popover__footerRow">
          <button type="button" className="button button--secondary" onClick={onConnections}>
            {t("popover.connections")}
          </button>
          <button type="button" className="button button--secondary" onClick={onQuit}>
            {t("popover.quit")}
          </button>
        </div>
      </footer>
    </main>
  );
}

function PillIcon({ state }: { state: (typeof PILL_STATES)[number] }) {
  if (state === "working") {
    return <StatusDot tone="running" />;
  }
  if (state === "approval") {
    return <WarningIcon />;
  }
  if (state === "input") {
    return <QuestionIcon />;
  }
  return <ErrorIcon />;
}

function AgentRow({ adapter }: { adapter: AdapterView }) {
  const { t } = useTranslation();
  return (
    <li className="list__row">
      <span
        className={`tile tile--${tileTone(adapter.name)}`}
        data-agent={adapter.name}
        aria-hidden="true"
      >
        {tileInitial(adapter.name)}
      </span>
      <span className="list__name">{agentName(adapter.name, t)}</span>
      <span className={`list__state list__state--${adapter.state}`}>{agentStatus(adapter, t)}</span>
    </li>
  );
}
