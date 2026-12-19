// La cornice delle pagine della finestra Connections (DA4): la barra laterale
// con il marchio, la navigazione interna e lo stato del daemon, e il contenuto
// della pagina corrente. Da DA6 la barra ha anche Diagnostics, prima delle
// impostazioni; da DA7c «What's new», fra Agents e Diagnostics, con il puntino
// ambra quando la pagina aspetta di essere vista per la versione in esecuzione;
// da N6 «Projects», dopo Agents: le cartelle da cui i telefoni avviano gli
// agenti.
// I dialoghi modali passano da `dialog` e stanno fuori dalla cornice, che
// diventa `inert` finché sono aperti: il focus resta nel dialogo.
//
// In alto nella barra laterale c'è il posto dei pulsanti di sistema (AD-069):
// su macOS la barra del titolo è sovrapposta al contenuto, i tre pulsanti restano
// lì come nella bozza e la finestra si trascina da quella zona; dove la barra
// del titolo è quella del sistema il posto non c'è e il marchio sale in cima.

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { DaemonView } from "../daemon/types";
import type { Page } from "../navigation";
import { useTitleBarOverlay } from "../titleBar";
import {
  AgentsIcon,
  ConnectionsIcon,
  FolderIcon,
  Mascot,
  PulseIcon,
  SettingsIcon,
  SparkleIcon,
} from "./Icons";
import { stateLabel } from "./status";

export type ShellProps = {
  page: Page;
  /** La vista del daemon, per lo stato in fondo alla barra. */
  view: DaemonView | null;
  /** La pagina «What's new» aspetta di essere vista per la versione in
   * esecuzione (DA7c): la sua voce porta il puntino ambra. */
  unseen?: boolean;
  /** Un dialogo modale è aperto: la cornice non prende il focus. */
  modal?: boolean;
  dialog?: ReactNode;
  onNavigate: (page: Page) => void;
  children: ReactNode;
};

export function Shell({
  page,
  view,
  unseen = false,
  modal = false,
  dialog = null,
  onNavigate,
  children,
}: ShellProps) {
  const { t } = useTranslation();
  const running = view?.state === "running" ? view : null;
  const hub = running?.hub ?? null;
  const overlay = useTitleBarOverlay();

  return (
    <>
      <div className="window" inert={modal}>
        <aside className="sidebar">
          <div
            className="sidebar__head"
            data-tauri-drag-region={overlay ? "deep" : undefined}
          >
            <div className="sidebar__lights" aria-hidden="true" />
            <div className="sidebar__brand">
              <Mascot className="sidebar__mascot" />
              <span className="sidebar__wordmark">{t("popover.title")}</span>
            </div>
          </div>
          <nav className="sidebar__nav" aria-label={t("common.pages")}>
            <button
              type="button"
              className={`nav${page === "connections" ? " nav--active" : ""}`}
              aria-current={page === "connections" ? "page" : undefined}
              onClick={() => onNavigate("connections")}
            >
              <ConnectionsIcon />
              {t("connections.title")}
            </button>
            <button
              type="button"
              className={`nav${page === "agents" ? " nav--active" : ""}`}
              aria-current={page === "agents" ? "page" : undefined}
              onClick={() => onNavigate("agents")}
            >
              <AgentsIcon />
              {t("agentsPage.title")}
            </button>
            <button
              type="button"
              className={`nav${page === "projects" ? " nav--active" : ""}`}
              aria-current={page === "projects" ? "page" : undefined}
              onClick={() => onNavigate("projects")}
            >
              <FolderIcon />
              {t("projectsPage.title")}
            </button>
            <button
              type="button"
              className={`nav${page === "whatsNew" ? " nav--active" : ""}${unseen ? " nav--unseen" : ""}`}
              aria-current={page === "whatsNew" ? "page" : undefined}
              onClick={() => onNavigate("whatsNew")}
            >
              <SparkleIcon />
              {t("whatsNewPage.title")}
              {unseen && <span className="nav__dot" aria-hidden="true" />}
            </button>
            <button
              type="button"
              className={`nav${page === "diagnostics" ? " nav--active" : ""}`}
              aria-current={page === "diagnostics" ? "page" : undefined}
              onClick={() => onNavigate("diagnostics")}
            >
              <PulseIcon />
              {t("diagnosticsPage.title")}
            </button>
            <button
              type="button"
              className={`nav${page === "settings" ? " nav--active" : ""}`}
              aria-current={page === "settings" ? "page" : undefined}
              onClick={() => onNavigate("settings")}
            >
              <SettingsIcon />
              {t("settings.title")}
            </button>
          </nav>
          <div className="sidebar__foot">
            {running !== null && hub !== null ? t(`daemon.hub.${hub.state}`) : stateLabel(view, t)}
          </div>
        </aside>
        {children}
      </div>
      {dialog}
    </>
  );
}
