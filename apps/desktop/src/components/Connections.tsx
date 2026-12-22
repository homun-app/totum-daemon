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
// Da AD-071 la tabella dei telefoni ha «Edit permissions…» e «Rename…», con
// lo stesso controllo dei permessi del foglio di pairing: la modifica passa
// dal canale amministrativo e l'hub la applica subito — il daemon non si
// ferma mai. Da AD-070 una voce `pending` — in attesa del telefono — non conta
// fra gli attivi e si mostra a parte; e le sessioni «di stato sconosciuto»,
// osservate in una vita precedente, non sono aperte: si contano a parte.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CommandError, ControllerList, DaemonView } from "../daemon/types";
import {
  agentNote,
  openCount,
  PILL_KEYS,
  shortBuildId,
  tileInitial,
  tileTone,
  unobservedCount,
} from "../daemon/format";
import type { Page } from "../navigation";
import type { PermissionChoice } from "../permissions/types";
import { ErrorNotice } from "./ErrorNotice";
import { PermissionsDialog } from "./PermissionsDialog";
import { PhoneRow } from "./PhoneRow";
import { RenameDialog } from "./RenameDialog";
import { RevokeDialog } from "./RevokeDialog";
import { Shell } from "./Shell";
import { StatusDot } from "./Icons";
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
  /** Cambia i permessi di un telefono a caldo (AD-071): vero se l'hub li ha
   * applicati. */
  onSetPermissions: (controllerId: string, choice: PermissionChoice) => Promise<boolean>;
  /** Cambia il nome di un telefono (AD-071): vero se è scritto. */
  onRename: (controllerId: string, name: string) => Promise<boolean>;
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
  onSetPermissions,
  onRename,
  onNavigate,
  onDismissError,
  unseen = false,
}: ConnectionsProps) {
  const { t } = useTranslation();
  // La revoca di un telefono, l'arresto del daemon, i permessi di un telefono
  // e il suo nome attendono ciascuno la conferma in un dialogo sopra la
  // finestra.
  const [askingRevoke, setAskingRevoke] = useState<string | null>(null);
  const [askingStop, setAskingStop] = useState(false);
  const [editingPermissions, setEditingPermissions] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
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
      setEditingPermissions(null);
      setRenaming(null);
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

  // Il telefono del foglio dei permessi, quello del nome e quello di cui si
  // chiede la revoca.
  const of = (id: string | null) =>
    controllers?.controllers.find((phone) => phone.controllerId === id) ?? null;
  const editing = of(editingPermissions);
  const named = of(renaming);
  const revoking = of(askingRevoke);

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
  } else if (editing !== null) {
    dialog = (
      <PermissionsDialog
        phone={editing}
        busy={busy}
        onConfirm={(choice) => {
          const id = editing.controllerId;
          setEditingPermissions(null);
          void onSetPermissions(id, choice);
        }}
        onCancel={() => setEditingPermissions(null)}
      />
    );
  } else if (named !== null) {
    dialog = (
      <RenameDialog
        phone={named}
        busy={busy}
        error={error}
        onCancel={() => setRenaming(null)}
        onConfirm={(name) => {
          void onRename(named.controllerId, name).then((written) => {
            if (written) {
              setRenaming(null);
            }
          });
        }}
      />
    );
  }

  // Prima i telefoni attivi, poi quelli in attesa, poi quelli revocati:
  // ciascun gruppo nell'ordine del registro. Una voce in attesa (AD-070) non
  // conta fra gli attivi.
  const rank = { active: 0, pending: 1, revoked: 2 } as const;
  const phones = [...(controllers?.controllers ?? [])].sort(
    (first, second) => rank[first.state] - rank[second.state],
  );
  const active = phones.filter((phone) => phone.state === "active").length;
  const pending = phones.filter((phone) => phone.state === "pending").length;
  const revoked = phones.length - active - pending;
  const summary = [
    active > 0 ? t("phones.active", { count: active }) : "",
    pending > 0 ? t("phones.pending", { count: pending }) : "",
    revoked > 0 ? t("phones.revoked", { count: revoked }) : "",
  ]
    .filter(Boolean)
    .join(", ");

  // Le sessioni aperte non contano quelle non più osservate (AD-071).
  const open = hub ? openCount(hub.sessions) : null;
  const unobserved = hub ? unobservedCount(hub.sessions) : 0;
  const build = running !== null ? shortBuildId(running.buildId) : null;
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
                  {build !== null && <span className="table__mono"> · {t("daemon.build", { build })}</span>}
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
                  {unobserved > 0 && (
                    <div className="card__note">{t("sessions.unobserved", { count: unobserved })}</div>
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
                      onEditPermissions={() => setEditingPermissions(phone.controllerId)}
                      onRename={() => setRenaming(phone.controllerId)}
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
