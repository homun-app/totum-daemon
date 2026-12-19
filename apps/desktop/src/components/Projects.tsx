// La pagina Projects (N6, AD-059): le cartelle da cui un telefono con l'azione
// `startSession` può avviare un agente — l'elenco locale che la CLI scrive con
// `totum projects` — con «Add…», che apre il selettore di cartelle di sistema, e
// «Remove», che chiede conferma sulla riga.
//
// L'elenco mostra etichetta e percorso: il percorso resta sul computer
// dell'utente, al telefono arrivano soltanto identificativo ed etichetta. Una
// cartella fuori dalla radice osservata di un adapter porta l'avviso: da lì
// quell'agente non potrà essere avviato. L'elenco si legge anche a daemon
// fermo. Da N7, con il daemon in esecuzione le modifiche passano dal canale
// amministrativo e hanno effetto subito; da fermo valgono dal prossimo avvio,
// e il foglio e la riga lo dicono soltanto allora.
//
// `unseen` dice se la pagina «What's new» aspetta di essere vista (DA7c): lo
// mostra il puntino sulla sua voce della barra laterale.

import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { CommandError, DaemonView } from "../daemon/types";
import type { Page } from "../navigation";
import { outsideNotes, unaddable } from "../projects/format";
import type { PickedProject, ProjectView, ProjectsView } from "../projects/types";
import { ErrorNotice } from "./ErrorNotice";
import { StatusDot, WarningIcon } from "./Icons";
import { ProjectDialog } from "./ProjectDialog";
import { Shell } from "./Shell";
import { canStart } from "./status";

/** L'azione lunga in corso: un'aggiunta, oppure la rimozione di un progetto. */
export type ProjectsBusy = { action: "add" } | { action: "remove"; projectId: string } | null;

export type ProjectsProps = {
  view: DaemonView | null;
  /** L'elenco; `null` finché il processo non l'ha letto, o se non ha potuto. */
  projects: ProjectsView | null;
  /** La cartella scelta col selettore, che attende la conferma. */
  picked: PickedProject | null;
  busy: ProjectsBusy;
  /** Un'azione sul daemon è in corso: avvio, arresto, riavvio o una modifica. */
  daemonBusy: boolean;
  /** L'errore dell'ultima azione o lettura. */
  error: CommandError | null;
  /** Una cartella scelta era già in elenco: la pagina lo dice e non apre il foglio. */
  notice: { name: string } | null;
  onAdd: () => void;
  onConfirmAdd: (path: string) => void;
  onCancelAdd: () => void;
  onRemove: (projectId: string) => void;
  onStart: () => void;
  onNavigate: (page: Page) => void;
  onDismissError: () => void;
  /** La pagina «What's new» aspetta di essere vista (DA7c): la sua voce
   * della barra laterale porta il puntino. */
  unseen?: boolean;
};

export function Projects({
  view,
  projects,
  picked,
  busy,
  daemonBusy,
  error,
  notice,
  onAdd,
  onConfirmAdd,
  onCancelAdd,
  onRemove,
  onStart,
  onNavigate,
  onDismissError,
  unseen = false,
}: ProjectsProps) {
  const { t } = useTranslation();
  // La rimozione attende la conferma sulla riga, una alla volta.
  const [confirming, setConfirming] = useState<string | null>(null);
  const startable = canStart(view);
  const blocked = unaddable(view, projects);
  // Qualunque azione in corso spegne «Add…».
  const working = busy !== null;
  // Con il daemon in esecuzione una modifica ha effetto subito: non c'è
  // nulla da dire sul riavvio.
  const running = view?.state === "running";

  let dialog = null;
  if (picked !== null) {
    const chosen = picked;
    dialog = (
      <ProjectDialog
        picked={chosen}
        running={running}
        busy={working || daemonBusy}
        onConfirm={() => onConfirmAdd(chosen.path)}
        onCancel={onCancelAdd}
      />
    );
  }

  return (
    <Shell
      page="projects"
      view={view}
      unseen={unseen}
      modal={dialog !== null}
      dialog={dialog}
      onNavigate={onNavigate}
    >
      <main className="content">
        <header className="agents__header">
          <div className="content__head">
            <h1 className="content__title">{t("projectsPage.title")}</h1>
            <button
              type="button"
              className="button button--primary"
              disabled={blocked !== null || working || daemonBusy}
              onClick={onAdd}
            >
              {busy?.action === "add" ? t("projectsPage.adding") : t("projectsPage.add")}
            </button>
          </div>
          <p className="agents__intro">{t("projectsPage.intro")}</p>
        </header>

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}

        {notice !== null && (
          <div className="notice notice--success" role="status">
            <div className="notice__text">
              <div className="notice__title">{t("projectsPage.alreadyListed", { name: notice.name })}</div>
            </div>
          </div>
        )}

        {startable && (
          <div className="agents__daemon" role="status">
            <StatusDot tone="stopped" />
            <span className="agents__daemonText">{t("popover.empty.stopped")}</span>
            <button type="button" className="button button--small" disabled={daemonBusy} onClick={onStart}>
              {t("daemon.start")}
            </button>
          </div>
        )}

        {blocked === "unset" && <p className="block__note">{t("projectsPage.unset")}</p>}
        {blocked === "full" && <p className="block__note">{t("projectsPage.full")}</p>}

        <section className="block" aria-labelledby="projects-on-this-computer">
          <div className="block__head">
            <h2 className="block__title" id="projects-on-this-computer">
              {t("projectsPage.list")}
            </h2>
            <span className="block__note">{t("projectsPage.pathNote")}</span>
          </div>
          <table className="table">
            <thead>
              <tr>
                <th scope="col">{t("projectsPage.column.name")}</th>
                <th scope="col">{t("projectsPage.column.folder")}</th>
                <th scope="col">
                  <span className="visually-hidden">{t("projectsPage.remove")}</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {projects === null ? (
                <tr className="table__row table__row--muted">
                  <td colSpan={3}>
                    {error === null ? t("projectsPage.reading") : t("projectsPage.unavailableNow")}
                  </td>
                </tr>
              ) : projects.projects.length === 0 ? (
                <tr className="table__row table__row--muted">
                  <td colSpan={3}>
                    {t("projectsPage.none")} {t("projectsPage.noneHint")}
                  </td>
                </tr>
              ) : (
                projects.projects.map((project) => (
                  <ProjectRow
                    key={project.projectId}
                    project={project}
                    confirming={confirming === project.projectId}
                    running={running}
                    pending={busy?.action === "remove" && busy.projectId === project.projectId}
                    busy={working}
                    onRemove={() => setConfirming(project.projectId)}
                    onConfirm={() => {
                      setConfirming(null);
                      onRemove(project.projectId);
                    }}
                    onCancel={() => setConfirming(null)}
                  />
                ))
              )}
            </tbody>
          </table>
        </section>
      </main>
    </Shell>
  );
}

export type ProjectRowProps = {
  project: ProjectView;
  /** La rimozione di questo progetto attende la conferma. */
  confirming: boolean;
  /** Il daemon è in esecuzione: la modifica ha effetto subito. */
  running: boolean;
  /** La rimozione di questo progetto è in corso. */
  pending?: boolean;
  /** Un'azione è in corso: i pulsanti attendono. */
  busy: boolean;
  onRemove: () => void;
  onConfirm: () => void;
  onCancel: () => void;
};

/** Una riga dell'elenco: l'etichetta, il percorso con gli avvisi e «Remove».
 * Mentre la rimozione attende la conferma, con il daemon fermo la riga dice
 * che la modifica vale dal prossimo avvio. */
export function ProjectRow({
  project,
  confirming,
  running,
  pending = false,
  busy,
  onRemove,
  onConfirm,
  onCancel,
}: ProjectRowProps) {
  const { t } = useTranslation();
  const notes = outsideNotes(project.outside, t);
  const remove = pending ? t("projectsPage.removing") : t("projectsPage.remove");
  return (
    <tr className="table__row">
      <th scope="row">{project.label}</th>
      <td>
        <div className="projectRow__path">{project.path}</div>
        {notes.map((note) => (
          <div key={note} className="projectRow__note">
            <WarningIcon />
            <span>{note}</span>
          </div>
        ))}
        {confirming && !running && (
          <div className="table__note">{t("settings.channel.confirmNextStart")}</div>
        )}
      </td>
      <td className="table__actions">
        {confirming ? (
          <span className="confirm">
            <span className="confirm__text">{t("projectsPage.confirmRemove")}</span>
            <button
              type="button"
              className="button button--small button--danger"
              disabled={busy}
              onClick={onConfirm}
            >
              {remove}
            </button>
            <button type="button" className="button button--small" disabled={busy} onClick={onCancel}>
              {t("common.cancel")}
            </button>
          </span>
        ) : (
          <button type="button" className="button button--small" disabled={busy} onClick={onRemove}>
            {remove}
          </button>
        )}
      </td>
    </tr>
  );
}
