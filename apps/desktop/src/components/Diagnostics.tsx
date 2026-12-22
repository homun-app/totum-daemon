// La pagina Diagnostics (DA6): il problema in evidenza, i controlli, la scheda
// del report con «Last unexpected stop», la tabella del log e, nell'intestazione,
// «Copy summary» e «Export report…». Mostra soltanto ciò che il processo
// espone in forma tipizzata: ogni dettaglio è un caso che i file di lingua
// traducono, e dal daemon non arriva mai un testo libero — il dettaglio di
// `totum doctor` e i messaggi d'errore restano nel processo.
//
// I controlli e il log si rileggono all'apertura, con «Run again» e a ogni
// filtro: nessun polling.

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { CommandError, DaemonView } from "../daemon/types";
import {
  CHECKS,
  LOG_FILTERS,
  checkName,
  checkTexts,
  formatClock,
  formatTime,
  headlineActions,
  headlineOffersExport,
  headlineText,
  headlineTone,
  logDetail,
  logTone,
  stopText,
} from "../diagnostics/format";
import type {
  Checks,
  DiagnosticsStatus,
  DiagnosticsView,
  LogFilter,
  LogView,
  UnexpectedStop,
} from "../diagnostics/types";
import type { Page } from "../navigation";
import { shortBuildId } from "../daemon/format";
import { canStart } from "./status";
import { CheckIcon, CloseIcon, ErrorBadgeIcon, StatusDot, WarningIcon } from "./Icons";
import { ErrorNotice } from "./ErrorNotice";
import { Shell } from "./Shell";

/** Ciò che la pagina dice dopo un'azione riuscita. */
export type DiagnosticsNotice = "copied" | "reportSaved";

export type DiagnosticsProps = {
  /** La vista del daemon: decide se «Start daemon» ha senso. */
  daemon: DaemonView | null;
  /** La diagnostica; `null` finché il processo non l'ha letta. */
  diagnostics: DiagnosticsView | null;
  /** Una lettura dei controlli è in corso. */
  checking: boolean;
  /** La tabella del log col filtro corrente; `null` finché non è letta. */
  log: LogView | null;
  filter: LogFilter;
  /** Una lettura del log è in corso. */
  readingLog: boolean;
  notice: DiagnosticsNotice | null;
  error: CommandError | null;
  onNavigate: (page: Page) => void;
  onRunAgain: () => void;
  onFilter: (filter: LogFilter) => void;
  onCopy: () => void;
  onExport: () => void;
  onStart: () => void;
  onDismissError: () => void;
  onDismissNotice: () => void;
  /** La pagina «What's new» aspetta di essere vista (DA7c): la sua voce
   * della barra laterale porta il puntino. */
  unseen?: boolean;
};

export function Diagnostics({
  daemon,
  diagnostics,
  checking,
  log,
  filter,
  readingLog,
  notice,
  error,
  onNavigate,
  onRunAgain,
  onFilter,
  onCopy,
  onExport,
  onStart,
  onDismissError,
  onDismissNotice,
  unseen = false,
}: DiagnosticsProps) {
  const { t } = useTranslation();
  const waiting = diagnostics === null;
  return (
    <Shell page="diagnostics" view={daemon} unseen={unseen} onNavigate={onNavigate}>
      <main className="content">
        <div className="content__head">
          <h1 className="content__title">{t("diagnosticsPage.title")}</h1>
          <button type="button" className="button button--small" disabled={waiting} onClick={onCopy}>
            {t("diagnosticsPage.copySummary")}
          </button>
          <button
            type="button"
            className="button button--small button--primary"
            onClick={onExport}
          >
            {t("diagnosticsPage.export")}
          </button>
        </div>

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}
        {notice !== null && (
          <div className="notice notice--success" role="status">
            <div className="notice__text">
              <div className="notice__title">{t(`diagnosticsPage.${notice}.title`)}</div>
              <div className="notice__detail">{t(`diagnosticsPage.${notice}.body`)}</div>
            </div>
            <button
              type="button"
              className="notice__dismiss"
              aria-label={t("errors.dismiss")}
              onClick={onDismissNotice}
            >
              <CloseIcon />
            </button>
          </div>
        )}

        {diagnostics !== null && (
          <HeadlineBox
            view={diagnostics}
            daemon={daemon}
            onStart={onStart}
            onAgents={() => onNavigate("agents")}
            onExport={onExport}
          />
        )}

        <div className="diagnostics">
          {diagnostics !== null ? (
            <HealthChecks
              checks={diagnostics.checks}
              checkedAtMs={diagnostics.checkedAtMs}
              checking={checking}
              onRunAgain={onRunAgain}
              build={daemon?.state === "running" ? shortBuildId(daemon.buildId) : null}
            />
          ) : (
            <div className="agents__waiting" role="status">
              {t("diagnosticsPage.checks.checking")}
            </div>
          )}
          <ReportCard
            stop={diagnostics?.unexpectedStop ?? null}
            onDetails={() => onFilter("warnings")}
          />
        </div>

        <LogTable log={log} filter={filter} busy={readingLog} onFilter={onFilter} />
      </main>
    </Shell>
  );
}

/** Il segno davanti a un controllo. */
function Mark({ status }: { status: DiagnosticsStatus }) {
  if (status === "ok") {
    return <CheckIcon weight={1.6} />;
  }
  if (status === "warning") {
    return <WarningIcon />;
  }
  if (status === "failure") {
    return <ErrorBadgeIcon />;
  }
  return <StatusDot tone="off" />;
}

/** Il problema più grave in cima: una frase che dice cosa significa e le
 * azioni possibili. */
export function HeadlineBox({
  view,
  daemon,
  onStart,
  onAgents,
  onExport,
}: {
  view: DiagnosticsView;
  daemon: DaemonView | null;
  onStart: () => void;
  onAgents: () => void;
  onExport: () => void;
}) {
  const { t } = useTranslation();
  const tone = headlineTone(view.headline);
  const text = headlineText(view.headline, t);
  if (tone === null || text === null) {
    return null;
  }
  const actions = headlineActions(view.headline);
  const startable = canStart(daemon);
  const again = view.headline.problem === "daemonWontStart";
  return (
    <div className={`alert alert--${tone}`} role={tone === "error" ? "alert" : "status"}>
      <span className={`alert__icon${tone === "error" ? " alert__icon--error" : ""}`}>
        {tone === "error" ? <ErrorBadgeIcon /> : <WarningIcon />}
      </span>
      <div className="alert__text">
        <div className="alert__title">{text.title}</div>
        <div className="alert__body">{text.body}</div>
      </div>
      {(actions.includes("start") && startable) ||
      actions.includes("agents") ||
      headlineOffersExport(view.headline) ? (
        <div className="alert__actions">
          {actions.includes("start") && startable && (
            <button
              type="button"
              className={`button button--small${tone === "warning" ? " button--primary" : ""}`}
              onClick={onStart}
            >
              {again ? t("agentsPage.tryAgain") : t("daemon.start")}
            </button>
          )}
          {actions.includes("agents") && (
            <button type="button" className="button button--small button--primary" onClick={onAgents}>
              {t("welcome.setup.agents.openAgents")}
            </button>
          )}
          {headlineOffersExport(view.headline) && (
            <button type="button" className="button button--small" onClick={onExport}>
              {t("diagnosticsPage.export")}
            </button>
          )}
        </div>
      ) : null}
    </div>
  );
}

/** I sei controlli, ciascuno con il suo segno e la sua frase, e in fondo
 * «Checked HH:MM · Run again». Il controllo del daemon porta, quando il daemon
 * lo dichiara, l'identificativo di build (AD-072): è ciò che si confronta col
 * pacchetto, e sta qui accanto allo stato, mai nel report esportato. */
export function HealthChecks({
  checks,
  checkedAtMs,
  checking,
  onRunAgain,
  build = null,
  locale,
}: {
  checks: Checks;
  checkedAtMs: number;
  checking: boolean;
  onRunAgain: () => void;
  /** Le prime otto cifre dell'identificativo di build del daemon; `null` se
   * il daemon non lo dichiara. */
  build?: string | null;
  /** La lingua con cui si scrive l'ora; nelle prove è fissata. */
  locale?: string;
}) {
  const { t, i18n } = useTranslation();
  const texts = checkTexts(checks, t);
  return (
    <section className="card card--checks" aria-labelledby="diagnostics-checks">
      <h2 className="card__heading" id="diagnostics-checks">
        {t("diagnosticsPage.checks.title")}
      </h2>
      {CHECKS.map((name) => (
        <div className="check" key={name}>
          <span className={`check__mark check__mark--${checks[name].status}`}>
            <Mark status={checks[name].status} />
          </span>
          <span className="check__name">{checkName(name, t)}</span>
          <span className="check__detail">
            {texts[name]}
            {name === "daemon" && build !== null && (
              <span className="table__mono"> · {t("daemon.build", { build })}</span>
            )}
          </span>
        </div>
      ))}
      <div className="check__foot">
        {t("diagnosticsPage.checks.checked", {
          time: formatClock(checkedAtMs, locale ?? i18n.language),
        })}
        {" · "}
        <button
          type="button"
          className="linkbutton linkbutton--accent linkbutton--inline"
          disabled={checking}
          onClick={onRunAgain}
        >
          {t("diagnosticsPage.checks.runAgain")}
        </button>
      </div>
    </section>
  );
}

/** La scheda del report: che cosa contiene e che cosa non contiene mai, e
 * l'arresto inatteso. */
export function ReportCard({
  stop,
  onDetails,
  locale,
}: {
  stop: UnexpectedStop | null;
  onDetails: () => void;
  locale?: string;
}) {
  const { t, i18n } = useTranslation();
  return (
    <section className="card card--report" aria-labelledby="diagnostics-report">
      <h2 className="card__heading" id="diagnostics-report">
        {t("diagnosticsPage.report.title")}
      </h2>
      <p className="report__intro">{t("diagnosticsPage.report.intro")}</p>
      <ul className="report__list">
        <li>
          <span className="report__mark report__mark--yes" aria-hidden="true">
            ✓
          </span>
          <span>{t("diagnosticsPage.report.included")}</span>
        </li>
        <li>
          <span className="report__mark report__mark--no" aria-hidden="true">
            ✕
          </span>
          <span>{t("diagnosticsPage.report.neverIncluded")}</span>
        </li>
      </ul>
      <div className="report__caption">{t("diagnosticsPage.report.lastStop")}</div>
      <p className="report__stop">
        {stopText(stop, t, locale ?? i18n.language)}
        {/* «Details» porta alla tabella col filtro Warnings: in coda alla frase,
            come il collegamento della bozza. */}
        {stop !== null && (
          <>
            {" "}
            <button
              type="button"
              className="linkbutton linkbutton--accent linkbutton--inline"
              onClick={onDetails}
            >
              {t("diagnosticsPage.report.details")}
            </button>
          </>
        )}
      </p>
    </section>
  );
}

/** La tabella del log, dal più recente, con i filtri All / Warnings / Errors. */
export function LogTable({
  log,
  filter,
  busy,
  onFilter,
  locale,
}: {
  log: LogView | null;
  filter: LogFilter;
  busy: boolean;
  onFilter: (filter: LogFilter) => void;
  /** La lingua con cui si scrive l'ora; nelle prove è fissata. */
  locale?: string;
}) {
  const { t, i18n } = useTranslation();
  const language = locale ?? i18n.language;
  let body: ReactNode;
  if (log === null) {
    body = (
      <tr className="table__row table__row--muted">
        <td colSpan={4}>{t("common.empty")}</td>
      </tr>
    );
  } else if (!log.available) {
    body = (
      <tr className="table__row table__row--muted">
        <td colSpan={4}>{t("diagnosticsPage.log.unavailable")}</td>
      </tr>
    );
  } else if (log.records.length === 0) {
    body = (
      <tr className="table__row table__row--muted">
        <td colSpan={4}>{t("diagnosticsPage.log.empty")}</td>
      </tr>
    );
  } else {
    // Il daemon dà i record dal più vecchio: in tabella si legge dal più
    // recente, come nella bozza.
    const newest = [...log.records].reverse();
    body = newest.map((record, index) => {
      const detail = logDetail(record);
      return (
        <tr key={`${record.timestampMs}-${record.code}-${index}`} className="table__row">
          <td className="table__mono table__note">{formatTime(record.timestampMs, language)}</td>
          <td className={`log__level log__level--${logTone(record.level)}`}>{record.level}</td>
          <td className="table__mono">{record.code}</td>
          <td className="log__detail">{detail === "" ? t("common.empty") : detail}</td>
        </tr>
      );
    });
  }
  return (
    <section className="log" aria-labelledby="diagnostics-log">
      <div className="log__head">
        <h2 className="log__title" id="diagnostics-log">
          {t("diagnosticsPage.log.title")}
        </h2>
        <div
          className="segment segment--compact"
          role="radiogroup"
          aria-label={t("diagnosticsPage.log.level")}
        >
          {LOG_FILTERS.map((option) => (
            <label key={option} className="segment__option">
              <input
                type="radio"
                className="segment__input"
                name="log-level"
                value={option}
                checked={filter === option}
                disabled={busy}
                onChange={() => onFilter(option)}
              />
              <span className="segment__label">{t(`diagnosticsPage.log.${option}`)}</span>
            </label>
          ))}
        </div>
      </div>
      <table className="table table--log">
        <thead>
          <tr>
            <th scope="col">{t("diagnosticsPage.log.column.time")}</th>
            <th scope="col">{t("diagnosticsPage.log.column.level")}</th>
            <th scope="col">{t("diagnosticsPage.log.column.code")}</th>
            <th scope="col">{t("diagnosticsPage.log.column.detail")}</th>
          </tr>
        </thead>
        <tbody>{body}</tbody>
      </table>
      {log?.truncated === true && (
        <p className="block__note">
          {t("diagnosticsPage.log.truncated", { count: log.records.length })}
        </p>
      )}
    </section>
  );
}
