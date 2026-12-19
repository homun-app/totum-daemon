// La pagina Agents (DA4b): una riga per ogni agente che Totum sa collegare —
// Claude Code e ZCode — con lo stato, il dettaglio e l'azione; in fondo la
// riga «Looking for another tool?» con «Rescan». Lo stato dell'adapter viene
// dalla vista del daemon, aggiornata dall'evento; il resto dalle righe che il
// processo legge sul computer.
//
// Collegare e scollegare passano dal foglio di conferma. Un passo che non
// riesce lascia gli altri come sono: la riga lo dice, con «Try again». Chi
// aspetta di riprovare offre «Diagnostics» accanto alle altre azioni.
//
// `unseen` dice se la pagina «What's new» aspetta di essere vista (DA7c): lo
// mostra il puntino sulla sua voce della barra laterale. Da DA7d la riga di
// Claude Code dice se la copia dell'hook è di una versione precedente — dopo
// un aggiornamento che non l'ha rinfrescata — e invita a ricollegare.

import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AgentId, AgentRow } from "../agents/types";
import {
  agentAction,
  agentDetail,
  agentDot,
  agentState,
  agentStateKey,
  type AgentAction,
} from "../agents/format";
import type { CommandError, DaemonView } from "../daemon/types";
import type { Page } from "../navigation";
import { AgentDialog } from "./AgentDialog";
import { AgentFailure } from "./AgentFailure";
import { AgentTile } from "./AgentTile";
import { StatusDot } from "./Icons";
import { ErrorNotice } from "./ErrorNotice";
import { Shell } from "./Shell";
import { agentDetailText } from "./summaries";
import { canStart } from "./status";

/** L'azione lunga in corso su un agente, oppure `null`. */
export type AgentsBusy = { agent: AgentId; action: AgentAction } | null;

/** Il passo che non è riuscito, con l'azione da ripetere. */
export type AgentFailure = { agent: AgentId; action: AgentAction; error: CommandError };

export type AgentsProps = {
  view: DaemonView | null;
  /** Le righe degli agenti; `null` finché il processo non le ha lette. */
  rows: AgentRow[] | null;
  /** Una lettura delle righe è in corso. */
  scanning: boolean;
  busy: AgentsBusy;
  /** Un'azione sul daemon è in corso: avvio, arresto o riavvio. */
  daemonBusy: boolean;
  /** L'errore dell'ultima azione o lettura, fuori dai passi. */
  error: CommandError | null;
  /** Il passo che non è riuscito; si mostra sulla riga dell'agente. */
  failure: AgentFailure | null;
  onConnect: (agent: AgentId) => void;
  onDisconnect: (agent: AgentId) => void;
  onRetry: () => void;
  onDismissFailure: () => void;
  onStart: () => void;
  onRescan: () => void;
  onNavigate: (page: Page) => void;
  /** La riga di un agente in attesa di un nuovo tentativo rimanda alla
   * diagnostica (DA6). */
  onDiagnostics: () => void;
  onDismissError: () => void;
  /** La pagina «What's new» aspetta di essere vista (DA7c): la sua voce
   * della barra laterale porta il puntino. */
  unseen?: boolean;
};

export function Agents({
  view,
  rows,
  scanning,
  busy,
  daemonBusy,
  error,
  failure,
  onConnect,
  onDisconnect,
  onRetry,
  onDismissFailure,
  onStart,
  onRescan,
  onNavigate,
  onDiagnostics,
  onDismissError,
  unseen = false,
}: AgentsProps) {
  const { t } = useTranslation();
  // Il foglio aperto: quale agente e quale azione attendono la conferma.
  const [sheet, setSheet] = useState<{ agent: AgentId; action: AgentAction } | null>(null);
  const startable = canStart(view);
  // Senza radice di stato non c'è dove scrivere la voce: il daemon va avviato
  // una volta, e niente si installa prima.
  const unset = view?.state === "error" && view.kind === "stateAbsent";

  let dialog = null;
  if (sheet !== null && rows !== null) {
    const row = rows.find((candidate) => candidate.id === sheet.agent);
    if (row !== undefined) {
      dialog = (
        <AgentDialog
          row={row}
          action={sheet.action}
          running={view?.state === "running"}
          busy={busy !== null && busy.agent === sheet.agent}
          onConfirm={() => {
            const confirmed = sheet;
            setSheet(null);
            if (confirmed.action === "connect") {
              onConnect(confirmed.agent);
            } else {
              onDisconnect(confirmed.agent);
            }
          }}
          onCancel={() => setSheet(null)}
        />
      );
    }
  }

  const ask = (agent: AgentId, action: AgentAction) => setSheet({ agent, action });

  return (
    <Shell
      page="agents"
      view={view}
      unseen={unseen}
      modal={dialog !== null}
      dialog={dialog}
      onNavigate={onNavigate}
    >
      <main className="content">
        <header className="agents__header">
          <h1 className="content__title">{t("agentsPage.title")}</h1>
          <p className="agents__intro">{t("agentsPage.intro")}</p>
        </header>

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}

        {startable && (
          <div className="agents__daemon" role="status">
            <StatusDot tone="stopped" />
            <span className="agents__daemonText">{t("popover.empty.stopped")}</span>
            <button type="button" className="button button--small" disabled={daemonBusy} onClick={onStart}>
              {t("daemon.start")}
            </button>
          </div>
        )}

        <section className="agents" aria-labelledby="agents-on-this-computer">
          <h2 className="agents__caption" id="agents-on-this-computer">
            {t("agentsPage.onThisComputer")}
          </h2>
          {rows === null ? (
            <div className="agents__waiting">
              {error === null ? t("agentsPage.scanning") : t("agentsPage.unavailableNow")}
            </div>
          ) : (
            rows.map((row) => (
              <AgentRowView
                key={row.id}
                row={row}
                view={view}
                failure={failure !== null && failure.agent === row.id ? failure : null}
                pending={busy !== null && busy.agent === row.id ? busy.action : null}
                busy={busy !== null}
                unset={unset}
                onConnect={() => ask(row.id, "connect")}
                onDisconnect={() => ask(row.id, "disconnect")}
                onRetry={onRetry}
                onDiagnostics={onDiagnostics}
                onDismissFailure={onDismissFailure}
              />
            ))
          )}
          <div className="agents__more">
            <span>{t("agentsPage.lookingFor")}</span>
            <button
              type="button"
              className="button button--small"
              disabled={scanning || busy !== null}
              onClick={onRescan}
            >
              {t("agentsPage.rescan")}
            </button>
          </div>
        </section>
      </main>
    </Shell>
  );
}

type AgentRowViewProps = {
  row: AgentRow;
  view: DaemonView | null;
  /** Il passo che non è riuscito per questo agente, se c'è. */
  failure: AgentFailure | null;
  /** L'azione lunga in corso su questa riga, se c'è. */
  pending: AgentAction | null;
  busy: boolean;
  unset: boolean;
  onConnect: () => void;
  onDisconnect: () => void;
  onRetry: () => void;
  onDiagnostics: () => void;
  onDismissFailure: () => void;
};

function AgentRowView({
  row,
  view,
  failure,
  pending,
  busy,
  unset,
  onConnect,
  onDisconnect,
  onRetry,
  onDiagnostics,
  onDismissFailure,
}: AgentRowViewProps) {
  const { t } = useTranslation();
  const state = agentState(row, view);
  const key = agentStateKey(state);
  const detail = agentDetail(row, view);
  const action = agentAction(state);
  // Un'azione lunga si vede al posto dello stato: i comandi di `claude` e il
  // riavvio del daemon possono durare qualche secondo, anche a daemon fermo.
  const working =
    pending === "connect"
      ? t("agentsPage.sheet.connecting")
      : pending === "disconnect"
        ? t("agentsPage.sheet.disconnecting")
        : null;
  const dot = working !== null ? "pending" : agentDot(state);
  const connected = action === "disconnect";
  return (
    <div className={`agentRow${state === "installed" ? " agentRow--connectable" : ""}`}>
      <AgentTile id={row.id} />
      <div className="agentRow__text">
        <div className="agentRow__head">
          <span className="agentRow__name">{t(`agentsPage.names.${row.id}`)}</span>
          <span className={`agentRow__status agentRow__status--${key}`}>
            {dot !== null && <StatusDot tone={dot} />}
            {working ?? t(`agentsPage.state.${key}`)}
          </span>
        </div>
        <div className="agentRow__detail">{agentDetailText(detail, t)}</div>
        {state === "installed" && row.found !== null && <div className="agentRow__path">{row.found}</div>}
        {row.hook?.state === "stale" && (
          <div className="agentRow__hook">
            {row.hook.version !== null
              ? t("agentsPage.hookStale", { version: row.hook.version })
              : t("agentsPage.hookStaleUnknown")}{" "}
            <button type="button" className="linkbutton" disabled={busy} onClick={onDisconnect}>
              {t("agentsPage.hookReconnect")}
            </button>
          </div>
        )}
        {failure !== null && failure.error.step !== null && (
          <AgentFailure
            failure={failure}
            busy={busy}
            onRetry={onRetry}
            onDismiss={onDismissFailure}
          />
        )}
      </div>
      <div className="agentRow__actions">
        {/* La riga di un agente in attesa di un nuovo tentativo rimanda alla
            diagnostica (DA6). */}
        {state === "waiting" && (
          <button type="button" className="button button--small" disabled={busy} onClick={onDiagnostics}>
            {t("agentsPage.openDiagnostics")}
          </button>
        )}
        {action === "connect" && (
          <button
            type="button"
            className="button button--small button--primary"
            disabled={busy || unset}
            onClick={onConnect}
          >
            {t("agentsPage.connect")}
          </button>
        )}
        {connected && (
          <button type="button" className="button button--small" disabled={busy} onClick={onDisconnect}>
            {t("agentsPage.disconnect")}
          </button>
        )}
      </div>
    </div>
  );
}
