// La pagina «What's new» (DA7c): il riassunto sotto il titolo, le schede delle
// integrazioni e delle funzioni nuove, e a destra le note di rilascio — la
// versione installata e, a richiesta, le precedenti — con la nota dal bordo
// tratteggiato. Mostra soltanto ciò che il processo espone in forma tipizzata:
// le note vengono dal pacchetto, nella lingua dell'interfaccia, e la webview
// non riceve mai il file.
//
// La scheda di un'integrazione porta la pillola secondo ciò che
// l'applicazione sa dell'agente, dalle righe che il processo legge sul
// computer; «Connect…» apre il foglio di DA4b, così la conferma è sempre
// dell'utente, e un passo che non riesce resta sulla scheda con «Try again».
// Nessun interruttore: niente si accende da solo.

import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AgentId, AgentRow } from "../agents/types";
import type { CommandError, DaemonView } from "../daemon/types";
import type { Page } from "../navigation";
import type { ReleaseItem, ReleaseView, WhatsNewView } from "../whatsnew/types";
import {
  cardsOf,
  installedText,
  integrationState,
  releaseDate,
  subtitle,
  type IntegrationState,
} from "../whatsnew/format";
import { AgentDialog } from "./AgentDialog";
import { AgentFailure } from "./AgentFailure";
import { AgentTile } from "./AgentTile";
import { type AgentFailure as AgentFailureState, type AgentsBusy } from "./Agents";
import { ErrorNotice } from "./ErrorNotice";
import { SparkleIcon } from "./Icons";
import { Shell } from "./Shell";

export type WhatsNewProps = {
  /** La vista del daemon: lo stato dell'adapter e la radice di stato. */
  view: DaemonView | null;
  /** La vista delle note; `null` finché il processo non l'ha letta. */
  notes: WhatsNewView | null;
  /** Le righe degli agenti, per lo stato delle integrazioni; `null` finché
   * non sono lette. */
  rows: AgentRow[] | null;
  busy: AgentsBusy;
  /** Il passo di un collegamento che non è riuscito; si mostra sulla scheda
   * del suo agente. */
  failure: AgentFailureState | null;
  error: CommandError | null;
  /** La pagina aspetta di essere vista per la versione in esecuzione. */
  unseen: boolean;
  /** L'istante da cui si decide se la versione risulta installata «today»;
   * nelle prove è fissato. */
  today?: number;
  onConnect: (agent: AgentId) => void;
  onRetry: () => void;
  onDismissFailure: () => void;
  onNavigate: (page: Page) => void;
  onDismissError: () => void;
};

export function WhatsNew({
  view,
  notes,
  rows,
  busy,
  failure,
  error,
  unseen,
  today,
  onConnect,
  onRetry,
  onDismissFailure,
  onNavigate,
  onDismissError,
}: WhatsNewProps) {
  const { t, i18n } = useTranslation();
  const locale = i18n.language;
  // Il foglio di conferma di un'integrazione, e le versioni precedenti
  // scoperte da «All release notes».
  const [sheet, setSheet] = useState<AgentId | null>(null);
  const [all, setAll] = useState(false);
  // Senza radice di stato non c'è dove scrivere la voce: il daemon va avviato
  // una volta, e niente si installa prima.
  const unset = view?.state === "error" && view.kind === "stateAbsent";
  const integrations = notes === null ? [] : cardsOf(notes, "integration");
  const features = notes === null ? [] : cardsOf(notes, "feature");
  const lead = notes === null ? null : subtitle(notes, t);
  const row = sheet === null || rows === null ? undefined : rows.find((candidate) => candidate.id === sheet);
  const connecting = sheet !== null && busy !== null && busy.agent === sheet;
  const dialog =
    sheet === null || row === undefined ? null : (
      <AgentDialog
        row={row}
        action="connect"
        running={view?.state === "running"}
        busy={connecting}
        onConfirm={() => {
          const agent = sheet;
          setSheet(null);
          onConnect(agent);
        }}
        onCancel={() => setSheet(null)}
      />
    );

  return (
    <Shell
      page="whatsNew"
      view={view}
      unseen={unseen}
      modal={dialog !== null}
      dialog={dialog}
      onNavigate={onNavigate}
    >
      <main className="content">
        <header className="whatsnew__header">
          <h1 className="content__title">{t("whatsNewPage.title")}</h1>
          {lead !== null && <p className="whatsnew__lead">{lead}</p>}
        </header>

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}

        {notes === null ? (
          <p className="whatsnew__waiting" role="status">
            {t("whatsNewPage.reading")}
          </p>
        ) : (
          <div className="whatsnew">
            <div className="whatsnew__main">
              {integrations.length > 0 && (
                <section className="whatsnew__group" aria-labelledby="whatsnew-integrations">
                  <h2 className="caption" id="whatsnew-integrations">
                    {t("whatsNewPage.integrations")}
                  </h2>
                  {integrations.map((item) => (
                    <IntegrationCard
                      key={item.title}
                      item={item}
                      state={integrationState(item, rows, view)}
                      connecting={busy !== null && busy.agent === item.agent && busy.action === "connect"}
                      locked={busy !== null || unset}
                      failure={
                        item.agent !== null &&
                        failure !== null &&
                        failure.action === "connect" &&
                        failure.agent === item.agent
                          ? failure
                          : null
                      }
                      onConnect={() => item.agent !== null && setSheet(item.agent)}
                      onRetry={onRetry}
                      onDismissFailure={onDismissFailure}
                    />
                  ))}
                </section>
              )}
              {features.length > 0 && (
                <section className="whatsnew__group" aria-labelledby="whatsnew-features">
                  <h2 className="caption" id="whatsnew-features">
                    {t("whatsNewPage.features")}
                  </h2>
                  {features.map((item) => (
                    <FeatureCard key={item.title} item={item} />
                  ))}
                </section>
              )}
            </div>
            <NotesPanel notes={notes} expanded={all} today={today} locale={locale} onToggle={() => setAll((shown) => !shown)} />
          </div>
        )}
      </main>
    </Shell>
  );
}

type IntegrationCardProps = {
  item: ReleaseItem;
  /** Lo stato secondo ciò che l'applicazione sa dell'agente; `null` senza
   * pillola né pulsante. */
  state: IntegrationState | null;
  /** Il collegamento di questo agente è in corso. */
  connecting: boolean;
  /** Un'azione lunga è in corso, o manca la radice di stato: il pulsante attende. */
  locked: boolean;
  failure: AgentFailureState | null;
  onConnect: () => void;
  onRetry: () => void;
  onDismissFailure: () => void;
};

/** La scheda di un'integrazione: la piastrella dell'agente, la pillola dello
 * stato, il testo e «Connect…» quando lo strumento è qui e non è collegato. */
function IntegrationCard({
  item,
  state,
  connecting,
  locked,
  failure,
  onConnect,
  onRetry,
  onDismissFailure,
}: IntegrationCardProps) {
  const { t } = useTranslation();
  return (
    <article className="newCard newCard--integration">
      {item.agent !== null ? (
        <AgentTile id={item.agent} />
      ) : (
        // Un'integrazione senza agente: la piastrella con l'iniziale del nome.
        <span className="agentTile" aria-hidden="true">
          {item.title.charAt(0).toUpperCase()}
        </span>
      )}
      <div className="newCard__text">
        <div className="newCard__head">
          <span className="newCard__title">{item.title}</span>
          {state !== null && <span className={`tag tag--${state}`}>{t(`whatsNewPage.state.${state}`)}</span>}
        </div>
        <p className="newCard__body">{item.text}</p>
        {state === "supported" && <p className="newCard__note">{t("whatsNewPage.state.notInstalled")}</p>}
        {failure !== null && (
          <AgentFailure failure={failure} busy={locked} onRetry={onRetry} onDismiss={onDismissFailure} />
        )}
      </div>
      {state === "found" && (
        <div className="newCard__actions">
          <button
            type="button"
            className="button button--small button--primary"
            disabled={locked}
            onClick={onConnect}
          >
            {connecting ? t("agentsPage.sheet.connecting") : t("agentsPage.connect")}
          </button>
        </div>
      )}
    </article>
  );
}

/** La scheda di una funzione: lo scintillio al posto della piastrella, il
 * titolo e il testo. Nessun interruttore: niente si accende da solo. */
function FeatureCard({ item }: { item: ReleaseItem }) {
  return (
    <article className="newCard newCard--feature">
      <span className="agentTile newCard__tile" aria-hidden="true">
        <SparkleIcon />
      </span>
      <div className="newCard__text">
        <div className="newCard__head">
          <span className="newCard__title">{item.title}</span>
        </div>
        <p className="newCard__body">{item.text}</p>
      </div>
    </article>
  );
}

/** La colonna delle note di rilascio: la scheda della versione installata — o
 * la frase quando non ci sono —, le versioni precedenti quando sono scoperte,
 * il comando che le scopre e la nota dal bordo tratteggiato. */
export function NotesPanel({
  notes,
  expanded,
  today,
  locale,
  onToggle,
}: {
  notes: WhatsNewView;
  /** Le versioni precedenti sono scoperte. */
  expanded: boolean;
  /** L'istante da cui si decide se la versione risulta installata «today». */
  today?: number;
  locale: string;
  onToggle: () => void;
}) {
  const { t } = useTranslation();
  return (
    <aside className="whatsnew__side" aria-labelledby="whatsnew-notes">
      <h2 className="caption" id="whatsnew-notes">
        {t("whatsNewPage.releaseNotes")}
      </h2>
      {notes.installed === null ? (
        <p className="whatsnew__missing">{t("whatsNewPage.missing")}</p>
      ) : (
        <NotesCard release={notes.installed} when={installedText(notes.installedAtMs, t, locale, today)} />
      )}
      {expanded &&
        notes.earlier.map((release) => (
          <NotesCard key={release.version} release={release} when={releaseDate(release.date, locale)} earlier />
        ))}
      {notes.earlier.length > 0 && (
        <button
          type="button"
          className="linkbutton linkbutton--accent whatsnew__toggle"
          aria-expanded={expanded}
          onClick={onToggle}
        >
          {expanded ? t("whatsNewPage.less") : t("whatsNewPage.all")}
        </button>
      )}
      <p className="whatsnew__promise">{t("whatsNewPage.promise")}</p>
    </aside>
  );
}

/** La scheda delle note di una versione: il numero, quando — la data
 * dell'installazione per quella in esecuzione, quella del rilascio per le
 * precedenti — e una riga per voce. */
function NotesCard({
  release,
  when,
  earlier = false,
}: {
  release: ReleaseView;
  when: string | null;
  earlier?: boolean;
}) {
  const { t } = useTranslation();
  const heading = earlier ? `whatsnew-earlier-${release.version}` : "whatsnew-installed";
  return (
    <section className={`notes${earlier ? " notes--earlier" : ""}`} aria-labelledby={heading}>
      <div className="notes__head">
        <span className="notes__version" id={heading}>
          {t("popover.title")} {release.version}
        </span>
        {when !== null && <span className="notes__when">{when}</span>}
      </div>
      <ul className="notes__list">
        {release.items.map((item) => (
          <li className="notes__item" key={item.title}>
            {/* Il punto dell'accento nelle note: una forma, non un testo. */}
            <span className="notes__mark" aria-hidden="true">
              •
            </span>
            <span>{item.title}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
