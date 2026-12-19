// La finestra Connections: le schede «Daemon», «Phone channel» e «Sessions»,
// la tabella dei telefoni e quella degli agenti, nella cornice condivisa con
// le impostazioni (DA4). Mostra soltanto ciò che il daemon espone.
//
// È l'unico posto dell'applicazione che ferma il daemon: «Stop daemon» chiede
// prima una conferma, in un dialogo sopra la finestra. «Quit Totum» — menu e
// popover — chiude soltanto l'applicazione. Anche «Revoke» chiede conferma in
// un foglio sopra la finestra, e non dice «fatto» finché il daemon non ha
// applicato la revoca.
//
// Da N6 (AD-059) la tabella dei telefoni offre a un telefono attivo l'azione
// `startSession`, che gli permette di avviare sessioni negli agenti: anche
// questa modifica ferma e riavvia il daemon, e ha il suo dialogo di conferma.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CommandError, ControllerList, DaemonView } from "../daemon/types";
import { agentNote, PILL_KEYS, tileInitial, tileTone } from "../daemon/format";
import type { Page } from "../navigation";
import { ErrorNotice } from "./ErrorNotice";
import { PhoneRow } from "./PhoneRow";
import { RevokeDialog } from "./RevokeDialog";
import { Shell } from "./Shell";
import { StatusDot } from "./Icons";
import { StartSessionsDialog } from "./StartSessionsDialog";
import { StopDaemonDialog } from "./StopDaemonDialog";
import { agentName, agentNoteText, agentStatus } from "./summaries";
import { canStart, stateLabel, toneOf } from "./status";

export type ConnectionsProps = {
  view: DaemonView | null;
  controllers: ControllerList | null;
  controllersError: CommandError | null;
  busy: boolean;
  error: CommandError | null;
  onStart: () => void;
  onStop: () => void;
  onRestart: () => void;
  /** «Pair a phone»: apre la finestra di pairing. */
  onPair: () => void;
  /** Vero se la revoca è stata applicata o lo era già. */
  onRevoke: (controllerId: string) => Promise<boolean>;
  /** Concede a un telefono l'avvio delle sessioni, o glielo toglie (N6): vero
   * se la modifica è stata scritta. */
  onStartSessions: (controllerId: string, allowed: boolean) => Promise<boolean>;
  /** La barra laterale passa a un'altra pagina della finestra. */
  onNavigate: (page: Page) => void;
  onDismissError: () => void;
  /** La pagina «What's new» aspetta di essere vista (DA7c): la sua voce
   * della barra laterale porta il puntino. */
  unseen?: boolean;
};

export function Connections({
  view,
  controllers,
  controllersError,
  busy,
  error,
  onStart,
  onStop,
  onRestart,
  onPair,
  onRevoke,
  onStartSessions,
  onNavigate,
  onDismissError,
  unseen = false,
}: ConnectionsProps) {
  const { t } = useTranslation();
  // La revoca di un telefono, l'arresto del daemon e l'avvio delle sessioni di
  // un telefono — concesso o tolto — attendono ciascuno la conferma in un
  // dialogo sopra la finestra.
  const [askingRevoke, setAskingRevoke] = useState<string | null>(null);
  const [askingStop, setAskingStop] = useState(false);
  const [askingStart, setAskingStart] = useState<string | null>(null);
  const stopTrigger = useRef<HTMLButtonElement>(null);
  const running = view?.state === "running" ? view : null;
  const hub = running?.hub ?? null;
  const channel = running?.channel ?? null;
  const startable = canStart(view);

  // Se il daemon non è più in esecuzione — fermato altrove, o caduto — la
  // domanda non ha più senso, e l'elenco dei telefoni se n'è andato con lui.
  useEffect(() => {
    if (view?.state !== "running") {
      setAskingRevoke(null);
      setAskingStop(false);
      setAskingStart(null);
    }
  }, [view]);

  // La conferma è stata data: il foglio resta finché il daemon non ha
  // applicato la revoca, così non dice «fatto» prima di saperlo.
  const revoke = async (controllerId: string) => {
    if (await onRevoke(controllerId)) {
      setAskingRevoke(null);
    }
  };

  const closeStop = () => {
    setAskingStop(false);
    // Il focus torna al pulsante che ha aperto la conferma, quando la
    // finestra sotto non è più `inert`.
    requestAnimationFrame(() => stopTrigger.current?.focus());
  };

  const confirmStop = () => {
    setAskingStop(false);
    onStop();
  };

  // Il telefono di cui si chiede l'avvio delle sessioni, con l'azione che ha
  // ora: il foglio concede oppure toglie; e quello di cui si chiede la revoca.
  const starting = controllers?.controllers.find((phone) => phone.controllerId === askingStart) ?? null;
  const revoking = controllers?.controllers.find((phone) => phone.controllerId === askingRevoke) ?? null;

  let dialog = null;
  if (askingStop) {
    dialog = <StopDaemonDialog busy={busy} onCancel={closeStop} onConfirm={confirmStop} />;
  } else if (revoking !== null) {
    dialog = (
      <RevokeDialog
        phone={revoking}
        busy={busy}
        onConfirm={() => {
          void revoke(revoking.controllerId);
        }}
        onCancel={() => setAskingRevoke(null)}
      />
    );
  } else if (starting !== null) {
    const allowed = starting.actions.includes("startSession");
    dialog = (
      <StartSessionsDialog
        phone={starting}
        withholding={allowed}
        running={running !== null}
        busy={busy}
        onConfirm={() => {
          setAskingStart(null);
          void onStartSessions(starting.controllerId, !allowed);
        }}
        onCancel={() => setAskingStart(null)}
      />
    );
  }

  // Prima i telefoni attivi, poi quelli revocati: ciascun gruppo nell'ordine
  // del registro.
  const phones = [...(controllers?.controllers ?? [])].sort(
    (first, second) => Number(first.state === "revoked") - Number(second.state === "revoked"),
  );
  const active = phones.filter((phone) => phone.state === "active").length;
  const revoked = phones.length - active;
  const summary = [
    active > 0 ? t("phones.active", { count: active }) : "",
    revoked > 0 ? t("phones.revoked", { count: revoked }) : "",
  ]
    .filter(Boolean)
    .join(", ");

  const open = hub ? hub.sessions.total - hub.sessions.ended : null;
  const identity =
    running?.identity.state === "present"
      ? t("daemon.identity.present", { fingerprint: running.identity.fingerprint })
      : null;

  return (
    <Shell
      page="connections"
      view={view}
      unseen={unseen}
      modal={dialog !== null}
      dialog={dialog}
      onNavigate={onNavigate}
    >
        <main className="content">
          <div className="content__head">
            <h1 className="content__title">{t("connections.title")}</h1>
            {/* Il pairing ha bisogno del daemon in esecuzione. */}
            {running !== null && (
              <button type="button" className="button button--primary" onClick={onPair}>
                {t("pairing.action")}
              </button>
            )}
          </div>

          {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}

          <div className="cards">
            <section className="card" aria-labelledby="card-daemon">
              <h2 className="card__label" id="card-daemon">
                {t("daemon.label")}
              </h2>
              <div className="card__state">
                <StatusDot tone={toneOf(view)} />
                {stateLabel(view, t)}
              </div>
              {running !== null && (
                <div className="card__detail">
                  {t("daemon.version", { version: running.hubVersion })}
                  {identity !== null && <span className="table__mono"> · {identity}</span>}
                </div>
              )}
              {view?.state === "error" && <div className="card__detail">{view.message}</div>}
              <div className="card__actions">
                {running !== null && (
                  <>
                    <button
                      type="button"
                      className="button button--small"
                      ref={stopTrigger}
                      disabled={busy}
                      onClick={() => setAskingStop(true)}
                    >
                      {t("daemon.stop")}
                    </button>
                    <button
                      type="button"
                      className="button button--small"
                      disabled={busy}
                      onClick={onRestart}
                    >
                      {t("daemon.restart")}
                    </button>
                  </>
                )}
                {startable && (
                  <button
                    type="button"
                    className="button button--small"
                    disabled={busy}
                    onClick={onStart}
                  >
                    {t("daemon.start")}
                  </button>
                )}
              </div>
            </section>

            <section className="card" aria-labelledby="card-channel">
              <h2 className="card__label" id="card-channel">
                {t("channel.label")}
              </h2>
              {running !== null && channel !== null ? (
                <>
                  <div className="card__state">
                    <StatusDot tone={channel.state === "listening" ? "running" : "off"} />
                    {channel.state === "listening" ? t("channel.listening") : t("channel.off")}
                  </div>
                  {channel.state === "listening" && (
                    <div className="card__detail">
                      {t("channel.tls")} <span className="table__mono">{channel.port}</span>
                    </div>
                  )}
                  <div className="card__note">{t("channel.note")}</div>
                </>
              ) : (
                <div className="card__state">
                  <StatusDot tone="off" />
                  {running !== null ? t("channel.unknown") : t("common.empty")}
                </div>
              )}
            </section>

            <section className="card" aria-labelledby="card-sessions">
              <h2 className="card__label" id="card-sessions">
                {t("sessions.label")}
              </h2>
              {hub !== null && open !== null ? (
                <>
                  <div className="card__state">
                    {t("sessions.openAndEnded", { open, ended: hub.sessions.ended })}
                  </div>
                  {hub.sessions.byState.length > 0 && (
                    <div className="chips">
                      {hub.sessions.byState.map((entry) => (
                        <span key={entry.state} className={`chip chip--${PILL_KEYS[entry.state]}`}>
                          {t(`sessions.pill.${PILL_KEYS[entry.state]}`, { count: entry.count })}
                        </span>
                      ))}
                    </div>
                  )}
                  <div className="card__note">{t("sessions.note")}</div>
                </>
              ) : (
                <div className="card__state">{t("common.empty")}</div>
              )}
            </section>
          </div>

          <section className="block" aria-labelledby="phones-title">
            <div className="block__head">
              <h2 className="block__title" id="phones-title">
                {t("phones.label")}
              </h2>
              {summary !== "" && <span className="block__note">{summary}</span>}
            </div>
            <table className="table table--phones">
              <thead>
                <tr>
                  <th scope="col">{t("phones.column.name")}</th>
                  <th scope="col">{t("phones.column.status")}</th>
                  <th scope="col">{t("phones.column.fingerprint")}</th>
                  <th scope="col">{t("phones.column.permissions")}</th>
                  <th scope="col">{t("phones.column.firstContact")}</th>
                  <th scope="col">
                    <span className="visually-hidden">{t("phones.revoke")}</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {controllersError !== null && (
                  <tr className="table__row table__row--muted">
                    <td colSpan={6}>{t("phones.unavailable")}</td>
                  </tr>
                )}
                {controllersError === null && phones.length === 0 && (
                  <tr className="table__row table__row--muted">
                    <td colSpan={6}>
                      {running !== null
                        ? t("phones.none")
                        : startable
                          ? t("phones.start")
                          : t("common.empty")}
                    </td>
                  </tr>
                )}
                {controllersError === null &&
                  phones.map((phone) => (
                    <PhoneRow
                      key={phone.controllerId}
                      phone={phone}
                      busy={busy}
                      onRevoke={() => setAskingRevoke(phone.controllerId)}
                      onAllowStart={() => setAskingStart(phone.controllerId)}
                      onWithholdStart={() => setAskingStart(phone.controllerId)}
                    />
                  ))}
              </tbody>
            </table>
            {controllers?.truncated === true && (
              <p className="block__note">{t("phones.truncated")}</p>
            )}
          </section>

          <section className="block" aria-labelledby="agents-title">
            <div className="block__head">
              <h2 className="block__title" id="agents-title">
                {t("agents.label")}
              </h2>
              <span className="block__note">{t("agents.subtitle")}</span>
            </div>
            <table className="table table--agents">
              <thead>
                <tr>
                  <th scope="col">{t("agents.column.agent")}</th>
                  <th scope="col">{t("agents.column.status")}</th>
                  <th scope="col">{t("agents.column.starts")}</th>
                  <th scope="col">{t("agents.column.notes")}</th>
                </tr>
              </thead>
              <tbody>
                {hub === null || hub.adapters.length === 0 ? (
                  <tr className="table__row table__row--muted">
                    <td colSpan={4}>
                      {hub !== null
                        ? t("agents.none")
                        : startable
                          ? t("agents.start")
                          : t("common.empty")}
                    </td>
                  </tr>
                ) : (
                  hub.adapters.map((adapter) => {
                    const note = agentNote(adapter);
                    return (
                      <tr key={adapter.name} className="table__row">
                        <th scope="row">
                          <span className="agent">
                            <span
                              className={`tile tile--${tileTone(adapter.name)}`}
                              data-agent={adapter.name}
                              aria-hidden="true"
                            >
                              {tileInitial(adapter.name)}
                            </span>
                            {agentName(adapter.name, t)}
                          </span>
                        </th>
                        {/* Lo stato è testo colorato dentro la cella, come in
                            «Phones»: `.state` è `inline-flex` e su una <td> la
                            toglierebbe dalla riga. */}
                        <td>
                          <span className={`state state--${adapter.state}`}>{agentStatus(adapter, t)}</span>
                        </td>
                        <td className="table__muted table__number">{adapter.generation}</td>
                        <td className="table__muted">
                          {agentNoteText(adapter, t)}
                          {/* Chi aspetta di riprovare rimanda alla diagnostica (DA6). */}
                          {note.key === "failures" && (
                            <>
                              {" · "}
                              <button
                                type="button"
                                className="linkbutton linkbutton--accent linkbutton--inline"
                                disabled={busy}
                                onClick={() => onNavigate("diagnostics")}
                              >
                                {t("agents.viewDiagnostics")}
                              </button>
                            </>
                          )}
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </section>
        </main>
    </Shell>
  );
}
