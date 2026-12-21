// La finestra di benvenuto (466×558, DA5) nei suoi tre passi: il benvenuto con
// la lingua, la preparazione del computer — notifiche, avvio al login, daemon
// e agenti — e il telefono, col pairing di DA3 dentro la finestra. Mostra
// soltanto ciò che dicono il processo e i comandi: la riga del daemon segue la
// vista, quella degli agenti il rilevamento e l'avanzamento, e una riga che
// non riesce lo dice senza fermare il resto.
//
// In ogni passo il pulsante principale sta in un piè fisso in fondo alla
// finestra e il contenuto scorre sopra ([`ScrollArea`]): la sfumatura in fondo
// dice quando c'è contenuto che l'utente non ha ancora visto, e non è un
// motivo per spegnere il pulsante. «Continue» è spento finché nella pagina
// restano passi obbligatori — le notifiche, perché l'utente abbia risposto al
// sistema, e il daemon in esecuzione — e la riga sotto il pulsante dice cosa
// manca; l'avvio al login e gli agenti sono scelte dell'utente e non lo
// spengono mai. Le scelte si applicano con «Continue»; il terzo passo è il
// pairing, con «Skip for now».

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { AgentId, AgentRow } from "../agents/types";
import { connectable, joinNames, notes } from "../autostart/format";
import type { AutostartView } from "../autostart/types";
import type { CommandError, DaemonView } from "../daemon/types";
import { INSTALLED, type InstalledLanguage } from "../i18n";
import type { NotificationPermission } from "../notifications/types";
import { selectableLanguage } from "../settings/format";
import type { Language, SettingsView } from "../settings/types";
import { AutostartNotes } from "./AutostartNotes";
import { AgentsIcon, BellIcon, CheckIcon, Mascot, PowerIcon, PulseIcon, StatusDot, WarningIcon } from "./Icons";
import { ErrorNotice } from "./ErrorNotice";
import { PermissionControl } from "./PermissionControl";
import { ScrollArea } from "./ScrollArea";
import { Switch } from "./Switch";
import { stateLabel } from "./status";

export type WelcomeStep = 1 | 2 | 3;

/** L'avanzamento del collegamento degli agenti: quale è in corso, quali sono
 * collegati e quali non si sono collegati. */
export type AgentProgress = {
  connecting: AgentId | null;
  done: AgentId[];
  failed: AgentId[];
};

/** Un passo obbligatorio del secondo passo che non è ancora fatto. */
export type Missing = "notifications" | "daemon" | "waiting";

/** Il secondo passo, «Set up this computer». */
export type SetupProps = {
  daemon: DaemonView | null;
  /** L'errore dell'ultimo avvio, se c'è. */
  daemonError: CommandError | null;
  onStart: () => void;
  /** Il permesso delle notifiche (DA5, DA7e); `null` finché il processo non
   * lo ha detto. */
  permission: NotificationPermission | null;
  permissionBusy: boolean;
  onAllow: () => void;
  /** «Open System Settings», con il permesso negato (DA7e). */
  onOpenNotificationSettings: () => void;
  /** L'interruttore dell'avvio al login, acceso di default. */
  login: boolean;
  onLogin: (on: boolean) => void;
  /** Lo stato dell'avvio al login, letto dopo «Continue»; `null` prima. */
  autostart: AutostartView | null;
  /** Le righe degli agenti; `null` finché il processo non le ha lette. */
  agents: AgentRow[] | null;
  connectAgents: boolean;
  onConnectAgents: (on: boolean) => void;
  progress: AgentProgress;
  onShowExact: () => void;
  onOpenAgents: () => void;
  onOpenLoginItems: () => void;
  /** «Continue» sta applicando le scelte. */
  busy: boolean;
  error: CommandError | null;
  onContinue: () => void;
};

export type WelcomeProps = {
  step: WelcomeStep;
  settings: SettingsView;
  onLanguage: (language: Language) => void;
  onGetStarted: () => void;
  /** Un dialogo modale è aperto: la finestra non prende il focus. */
  dialog?: ReactNode;
  /** Il secondo passo; assente negli altri. */
  setup?: SetupProps;
  /** Il terzo passo, il pairing di DA3; assente negli altri. */
  pairing?: ReactNode;
  /** «Skip for now», o «Done» dopo l'associazione. */
  onSkip: () => void;
};

export function Welcome({
  step,
  settings,
  onLanguage,
  onGetStarted,
  dialog = null,
  setup,
  pairing,
  onSkip,
}: WelcomeProps) {
  const { t } = useTranslation();

  let page: ReactNode;
  let footer: ReactNode;
  let scrolled = true;
  if (step === 1) {
    page = (
      <>
        <Mascot className="welcome__mascot" />
        <h1 className="welcome__tagline">{t("popover.tagline")}</h1>
        <p className="welcome__lead">{t("welcome.intro")}</p>
      </>
    );
    footer = (
      <>
        <button
          type="button"
          className="button button--primary welcome__primary"
          onClick={onGetStarted}
        >
          {t("welcome.getStarted")}
        </button>
        <label className="welcome__language">
          <span>{t("settings.language.label")}</span>
          <select
            className="select welcome__select"
            value={selectableLanguage(settings)}
            onChange={(event) => onLanguage(event.target.value as InstalledLanguage)}
          >
            {INSTALLED.map((code) => (
              <option key={code} value={code}>
                {t(`settings.language.names.${code}`)}
              </option>
            ))}
          </select>
        </label>
        <Dots step={1} />
      </>
    );
  } else if (step === 2) {
    page = (
      <>
        <h1 className="welcome__title">{t("welcome.setup.title")}</h1>
        <p className="welcome__lead welcome__lead--start">{t("welcome.setup.intro")}</p>
        {setup !== undefined && <Setup {...setup} />}
      </>
    );
    footer =
      setup !== undefined ? (
        <Continue {...setup} />
      ) : (
        <Dots step={2} />
      );
  } else {
    // Il terzo passo non scorre da sé: scorre il pairing, che ha le sue
    // azioni in una barra sua, fissa sopra il piè.
    scrolled = false;
    page = (
      <>
        <header className="welcome__head">
          <h1 className="welcome__title">{t("welcome.pairing.title")}</h1>
          <p className="welcome__lead">{t("welcome.pairing.intro")}</p>
        </header>
        {pairing}
      </>
    );
    footer = (
      <>
        <button type="button" className="welcome__skip" onClick={onSkip}>
          {t("welcome.pairing.skip")}
        </button>
        <Dots step={3} />
      </>
    );
  }

  return (
    <>
      <div className="welcome" inert={dialog !== null}>
        {scrolled ? (
          <ScrollArea className="welcome__page" center={step === 1} label={t("welcome.region")}>
            {page}
          </ScrollArea>
        ) : (
          <div className="welcome__fixed">{page}</div>
        )}
        <footer className={`welcome__footer${step === 3 ? " welcome__footer--pairing" : ""}`}>
          {footer}
        </footer>
      </div>
      {dialog}
    </>
  );
}

/** I passi obbligatori del secondo passo che non sono ancora fatti, nell'ordine
 * in cui la pagina li mostra. Le notifiche sono fatte quando l'utente ha
 * risposto al sistema — concesse o negate: una scelta è una scelta — o dove
 * non si possono chiedere; il daemon quando è in esecuzione. */
export function missingSteps(setup: SetupProps): Missing[] {
  const missing: Missing[] = [];
  if (setup.permission === null || setup.permission === "notDetermined") {
    missing.push("notifications");
  }
  const state = setup.daemon?.state;
  if (state !== "running") {
    missing.push(state === "starting" || state === "stopping" ? "waiting" : "daemon");
  }
  return missing;
}

/** «Continue» con la riga di ciò che manca: spento finché c'è un passo
 * obbligatorio da fare o mentre applica le scelte; la riga nomina i passi. */
function Continue(props: SetupProps) {
  const { t } = useTranslation();
  const missing = missingSteps(props);
  const blocked = props.busy || missing.length > 0;
  return (
    <>
      <button
        type="button"
        className="button button--primary welcome__primary"
        disabled={blocked}
        aria-describedby={missing.length > 0 ? "welcome-missing" : undefined}
        onClick={props.onContinue}
      >
        {t("welcome.setup.continue")}
      </button>
      {missing.length > 0 && (
        <p className="welcome__missing" id="welcome-missing">
          {t("welcome.setup.missing", {
            steps: missing.map((step) => t(`welcome.setup.missingSteps.${step}`)).join(" · "),
          })}
        </p>
      )}
      <Dots step={2} />
    </>
  );
}

/** I tre puntini del passo: quello corrente più lungo e acceso. */
function Dots({ step }: { step: WelcomeStep }) {
  const { t } = useTranslation();
  return (
    <div className="welcome__dots" role="img" aria-label={t("welcome.steps", { step, total: 3 })}>
      {[1, 2, 3].map((index) => (
        <span
          key={index}
          className={`welcome__dot${index === step ? " welcome__dot--active" : ""}`}
        />
      ))}
    </div>
  );
}

function Setup(props: SetupProps) {
  const { t } = useTranslation();
  const candidates = connectable(props.agents);
  return (
    <>
      {props.error !== null && <ErrorNotice error={props.error} />}
      <div className="setup">
        {/* Il permesso nei suoi quattro stati (DA7e), con la via per
            riaccenerlo quando è negato. */}
        <SetupRow
          icon={<BellIcon />}
          label={t("notificationPermission.label")}
          note={t("notificationPermission.note")}
        >
          <PermissionControl
            permission={props.permission}
            busy={props.busy || props.permissionBusy}
            onAllow={props.onAllow}
            onOpenSettings={props.onOpenNotificationSettings}
            classes={{ state: "setup__state", done: "setup__state--done", off: "setup__state--off" }}
          />
        </SetupRow>

        <SetupRow
          icon={<PowerIcon />}
          label={t("autostart.label")}
          note={
            <>
              {t("autostart.note")}
              {/* Su macOS in pacchetto l'interruttore porta con sé il daemon
                  (DA7e): lo dice la didascalia, quando lo stato è letto. */}
              {props.autostart?.stopsDaemon === true && <div>{t("autostart.stopsDaemon")}</div>}
              {props.autostart !== null && (
                <AutostartNotes
                  notes={notes(props.autostart)}
                  busy={props.busy}
                  onOpenLoginItems={props.onOpenLoginItems}
                />
              )}
            </>
          }
        >
          <Switch
            id="welcome-login"
            checked={props.login}
            disabled={props.busy}
            onChange={props.onLogin}
          />
        </SetupRow>

        <SetupRow
          icon={<PulseIcon />}
          label={t("welcome.setup.daemon.label")}
          note={t("welcome.setup.daemon.note")}
        >
          <DaemonControl {...props} />
        </SetupRow>

        {candidates.length > 0 && (
          <SetupRow
            icon={<AgentsIcon />}
            label={t("welcome.setup.agents.label")}
            note={<AgentsNote {...props} candidates={candidates} />}
          >
            <Switch
              id="welcome-agents"
              checked={props.connectAgents}
              disabled={props.busy || attempted(props.progress)}
              onChange={props.onConnectAgents}
            />
          </SetupRow>
        )}
      </div>
    </>
  );
}

/** Una riga del secondo passo: il glifo, il testo con la sua nota e il
 * controllo — o lo stato — a destra. */
function SetupRow({
  icon,
  label,
  note,
  children,
}: {
  icon: ReactNode;
  label: string;
  note?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="setup__row">
      <span className="setup__tile" aria-hidden="true">
        {icon}
      </span>
      <div className="setup__text">
        <div className="setup__label">{label}</div>
        {note !== undefined && <div className="setup__note">{note}</div>}
      </div>
      <div className="setup__control">{children}</div>
    </div>
  );
}

function State({ tone, children }: { tone: "done" | "pending" | "off"; children: ReactNode }) {
  return (
    <span className={`setup__state setup__state--${tone}`} role="status">
      {children}
    </span>
  );
}

/** La riga del daemon segue la vista: in avvio, fatto, oppure lo stato — o
 * l'errore dell'ultimo avvio — con «Try again», lo stesso percorso di DA2. */
function DaemonControl({ daemon, daemonError, busy, onStart }: SetupProps) {
  const { t } = useTranslation();
  if (daemon === null || daemon.state === "starting" || daemon.state === "stopping") {
    return (
      <State tone="pending">
        <StatusDot tone="pending" />
        {t(`daemon.status.${daemon === null ? "starting" : daemon.state}`)}
      </State>
    );
  }
  if (daemon.state === "running") {
    return (
      <State tone="done">
        <CheckIcon />
        {t("pairing.outcome.done")}
      </State>
    );
  }
  const failure =
    daemonError ?? (daemon.state === "error" ? { kind: daemon.kind, message: daemon.message } : null);
  return (
    <span className="setup__state setup__state--error" role="alert">
      {failure === null ? <StatusDot tone="stopped" /> : <WarningIcon />}
      <span className="setup__stateText">
        {failure === null ? stateLabel(daemon, t) : t(`errors.${failure.kind}`)}
        {failure !== null && failure.message !== "" && (
          <span className="setup__detail">{failure.message}</span>
        )}
      </span>
      <button type="button" className="button button--small" disabled={busy} onClick={onStart}>
        {t("agentsPage.tryAgain")}
      </button>
    </span>
  );
}

/** Almeno un collegamento è stato tentato: da allora l'interruttore non
 * cambia più nulla. */
function attempted(progress: AgentProgress): boolean {
  return progress.connecting !== null || progress.done.length > 0 || progress.failed.length > 0;
}

/** La riga degli agenti: quelli trovati, poi l'avanzamento — quale si sta
 * collegando, quali sono collegati e quali non si sono collegati, con la
 * via per completarli dagli Agents — e, prima di «Continue», le modifiche
 * esatte. */
function AgentsNote({
  progress,
  busy,
  onShowExact,
  onOpenAgents,
  candidates,
}: SetupProps & { candidates: AgentRow[] }) {
  const { t } = useTranslation();
  const name = (id: AgentId): string => t(`agentsPage.names.${id}`);
  const and = t("common.and");
  return (
    <>
      <div>
        {t("welcome.setup.agents.found", {
          count: candidates.length,
          names: joinNames(
            candidates.map((row) => name(row.id)),
            and,
          ),
        })}
      </div>
      {progress.connecting !== null && (
        <div className="setup__result" role="status">
          <StatusDot tone="pending" />
          {t("welcome.setup.agents.connecting", { name: name(progress.connecting) })}
        </div>
      )}
      {progress.done.length > 0 && (
        <div className="setup__result setup__result--done">
          <CheckIcon />
          {t("welcome.setup.agents.done", {
            count: progress.done.length,
            names: joinNames(
              progress.done.map(name),
              and,
            ),
          })}
        </div>
      )}
      {progress.failed.length > 0 && (
        <div className="setup__result setup__result--error" role="alert">
          <WarningIcon />
          <span>
            {t("welcome.setup.agents.failed", {
              count: progress.failed.length,
              names: joinNames(
                progress.failed.map(name),
                and,
              ),
            })}
          </span>
          <button type="button" className="linkbutton" disabled={busy} onClick={onOpenAgents}>
            {t("welcome.setup.agents.openAgents")}
          </button>
        </div>
      )}
      {!attempted(progress) && (
        <button type="button" className="linkbutton" disabled={busy} onClick={onShowExact}>
          {t("agentsPage.sheet.showExact")}
        </button>
      )}
    </>
  );
}
