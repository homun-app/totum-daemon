// La pagina delle impostazioni (DA4): lingua, aspetto, notifiche, l'ascolto
// del canale del controller — con il riavvio del daemon — e l'azzeramento
// dell'identità. Mostra soltanto ciò che il processo Rust espone: l'ascolto è
// quello letto da `channel.json`, anche a daemon fermo. Le modifiche che
// toccano il daemon o i telefoni passano da una conferma: accendere l'ascolto
// lo espone sulla rete, l'azzeramento scollega ogni telefono e non si annulla.
//
// Da DA5, in Generali, l'avvio al login — un interruttore sullo stato letto
// dal sistema, con le righe che lo spiegano — e «Show the welcome again».
// Da DA6, accanto al reset, «Uninstall Totum»: apre il foglio della
// disinstallazione, che la finestra mostra sopra la pagina.

import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { groupHex } from "../daemon/format";
import type { CommandError, DaemonView } from "../daemon/types";
import { INSTALLED, type InstalledLanguage } from "../i18n";
import type { Page } from "../navigation";
import { installedSystemLanguage, selectableLanguage } from "../settings/format";
import type {
  Appearance,
  ChannelConfig,
  Language,
  NotificationPreferences,
  ResetOutcome,
  SettingsView,
} from "../settings/types";
import { notes } from "../autostart/format";
import type { AutostartView } from "../autostart/types";
import { AutostartNotes } from "./AutostartNotes";
import { ChannelDialog } from "./ChannelDialog";
import { CloseIcon } from "./Icons";
import { ErrorNotice } from "./ErrorNotice";
import { ResetDialog } from "./ResetDialog";
import { Shell } from "./Shell";
import { Switch } from "./Switch";

/** L'azione lunga in corso: quella sull'ascolto del canale o sull'identità,
 * che fermano e riavviano il daemon. */
export type SettingsBusy = "channel" | "reset" | null;

const THEMES: readonly Appearance[] = ["system", "light", "dark"];

export type SettingsProps = {
  /** La vista del daemon: decide il testo della conferma dell'ascolto e le azioni possibili. */
  view: DaemonView | null;
  settings: SettingsView;
  /** L'ascolto configurato; `null` finché non è letto. */
  channel: ChannelConfig | null;
  busy: SettingsBusy;
  /** Un'azione sul daemon è in corso: avvio, arresto o riavvio. */
  daemonBusy: boolean;
  error: CommandError | null;
  /** L'esito dell'azzeramento riuscito. */
  outcome: ResetOutcome | null;
  onNavigate: (page: Page) => void;
  onLanguage: (language: Language) => void;
  onAppearance: (appearance: Appearance) => void;
  onNotifications: (preferences: NotificationPreferences) => void;
  /** L'avvio al login (DA5), letto dal sistema a ogni apertura; `null` finché
   * non è letto. */
  autostart: AutostartView | null;
  autostartBusy: boolean;
  /** L'utente ha cambiato l'interruttore dell'avvio al login. */
  onAutostart: (enabled: boolean) => void;
  /** «Open Login Items» e «Show the welcome again» (DA5). */
  onOpenLoginItems: () => void;
  onShowWelcome: () => void;
  /** L'utente ha confermato: accende o spegne l'ascolto. */
  onChannel: (enabled: boolean) => void;
  onRestart: () => void;
  /** L'utente ha scritto la conferma: azzera l'identità. */
  onReset: () => void;
  /** «Uninstall…» (DA6): apre il foglio della disinstallazione. */
  onUninstall: () => void;
  /** Il foglio della disinstallazione, quando è aperto: sta sopra ogni altro
   * dialogo della pagina. */
  uninstall: ReactNode;
  onDismissError: () => void;
  onDismissOutcome: () => void;
};

export function Settings({
  view,
  settings,
  channel,
  busy,
  daemonBusy,
  error,
  outcome,
  onNavigate,
  onLanguage,
  onAppearance,
  onNotifications,
  autostart,
  autostartBusy,
  onAutostart,
  onOpenLoginItems,
  onShowWelcome,
  onChannel,
  onRestart,
  onReset,
  onUninstall,
  uninstall,
  onDismissError,
  onDismissOutcome,
}: SettingsProps) {
  const { t } = useTranslation();
  // L'ascolto sta per cambiare: la conferma dice se accenderlo o spegnerlo.
  const [confirming, setConfirming] = useState<boolean | null>(null);
  const [askingReset, setAskingReset] = useState(false);
  const [typed, setTyped] = useState("");
  const running = view?.state === "running";
  // Le preferenze dell'applicazione non toccano il daemon: attendono soltanto
  // un'azione lunga, perché la pagina resta una cosa sola.
  const preferencesLocked = busy !== null;
  // L'ascolto e l'identità passano dal daemon: attendono anche le sue azioni.
  const daemonLocked = busy !== null || daemonBusy;
  // Senza radice di stato non c'è nulla da accendere né da azzerare: il daemon
  // va avviato una volta.
  const unset = view?.state === "error" && view.kind === "stateAbsent";
  const selectable = selectableLanguage(settings);
  const system = installedSystemLanguage(settings);

  let dialog: ReactNode = null;
  if (uninstall !== null) {
    dialog = uninstall;
  } else if (confirming !== null) {
    dialog = (
      <ChannelDialog
        enabled={confirming}
        running={running}
        busy={busy !== null}
        onCancel={() => setConfirming(null)}
        onConfirm={() => {
          const enabled = confirming;
          setConfirming(null);
          onChannel(enabled);
        }}
      />
    );
  } else if (askingReset) {
    dialog = (
      <ResetDialog
        typed={typed}
        onTyped={setTyped}
        busy={busy !== null}
        onCancel={() => setAskingReset(false)}
        onConfirm={() => {
          setAskingReset(false);
          onReset();
        }}
      />
    );
  }

  return (
    <Shell
      page="settings"
      view={view}
      unseen={settings.whatsNewUnseen}
      modal={dialog !== null}
      dialog={dialog}
      onNavigate={onNavigate}
    >
      <main className="content">
        <h1 className="content__title">{t("settings.title")}</h1>

        {error !== null && <ErrorNotice error={error} onDismiss={onDismissError} />}
        {outcome !== null && (
          <div className="notice notice--success" role="status">
            <div className="notice__text">
              <div className="notice__title">{t("settings.reset.done.title")}</div>
              <div className="notice__detail">
                {t("settings.reset.done.body", { fingerprint: groupHex(outcome.fingerprint) })}
              </div>
            </div>
            <button
              type="button"
              className="notice__dismiss"
              aria-label={t("errors.dismiss")}
              onClick={onDismissOutcome}
            >
              <CloseIcon />
            </button>
          </div>
        )}

        <div className="settings">
          <div className="settings__column">
            <Section id="settings-language" title={t("settings.language.label")}>
              <Row label={t("settings.language.appLanguage")} htmlFor="app-language">
                <select
                  id="app-language"
                  className="select"
                  value={selectable}
                  disabled={preferencesLocked}
                  onChange={(event) => onLanguage(event.target.value as InstalledLanguage)}
                >
                  {INSTALLED.map((code) => (
                    <option key={code} value={code}>
                      {t(`settings.language.names.${code}`)}
                    </option>
                  ))}
                </select>
              </Row>
              <Row
                label={t("settings.language.useSystem")}
                htmlFor="system-language"
                note={
                  settings.language === "system"
                    ? system !== null
                      ? t("settings.language.systemInUse", { name: t(`settings.language.names.${system}`) })
                      : t("settings.language.systemMissing")
                    : undefined
                }
              >
                <Switch
                  id="system-language"
                  checked={settings.language === "system"}
                  disabled={preferencesLocked}
                  onChange={(on) => onLanguage(on ? "system" : selectable)}
                />
              </Row>
            </Section>

            <Section id="settings-general" title={t("settings.general.label")}>
              <Row label={t("settings.general.appearance")}>
                <div className="segment" role="radiogroup" aria-label={t("settings.general.appearance")}>
                  {THEMES.map((option) => (
                    <label key={option} className="segment__option">
                      <input
                        type="radio"
                        className="segment__input"
                        name="appearance"
                        value={option}
                        checked={settings.appearance === option}
                        disabled={preferencesLocked}
                        onChange={() => onAppearance(option)}
                      />
                      <span className="segment__label">{t(`settings.general.theme.${option}`)}</span>
                    </label>
                  ))}
                </div>
              </Row>
              <Row
                label={t("autostart.label")}
                htmlFor="autostart-login"
                note={
                  <>
                    {t("autostart.note")}
                    {autostart !== null && (
                      <AutostartNotes
                        notes={notes(autostart)}
                        busy={autostartBusy}
                        onRepair={() => onAutostart(true)}
                        onOpenLoginItems={onOpenLoginItems}
                      />
                    )}
                  </>
                }
              >
                <Switch
                  id="autostart-login"
                  checked={autostart?.enabled ?? false}
                  disabled={autostartBusy || autostart === null}
                  onChange={onAutostart}
                />
              </Row>
              <Row label={t("settings.welcome.label")}>
                <button type="button" className="button button--small" onClick={onShowWelcome}>
                  {t("settings.welcome.show")}
                </button>
              </Row>
            </Section>

            <Section id="settings-reset" title={t("settings.reset.label")} danger>
              <Row label={t("settings.reset.identity")} note={t("settings.reset.identityNote")}>
                <button
                  type="button"
                  className="button button--small button--danger"
                  disabled={daemonLocked || unset}
                  onClick={() => {
                    setTyped("");
                    setAskingReset(true);
                  }}
                >
                  {t("settings.reset.action")}
                </button>
              </Row>
              <Row label={t("uninstall.label")} note={t("uninstall.note")}>
                <button
                  type="button"
                  className="button button--small button--danger"
                  disabled={daemonLocked}
                  onClick={onUninstall}
                >
                  {t("uninstall.action")}
                </button>
              </Row>
            </Section>
          </div>

          <div className="settings__column">
            <Section id="settings-notifications" title={t("settings.notifications.label")}>
              <Row
                label={t("settings.notifications.phoneWaiting")}
                note={t("settings.notifications.phoneWaitingNote")}
                htmlFor="notification-phone"
              >
                {/* Sempre accesa: il pairing ha bisogno dell'utente davanti. */}
                <Switch id="notification-phone" checked disabled onChange={() => {}} />
              </Row>
              <Row label={t("settings.notifications.agentWontStart")} htmlFor="notification-agent">
                <Switch
                  id="notification-agent"
                  checked={settings.notifications.agentWontStart}
                  disabled={preferencesLocked}
                  onChange={(agentWontStart) => onNotifications({ ...settings.notifications, agentWontStart })}
                />
              </Row>
              <Row label={t("settings.notifications.daemonStopped")} htmlFor="notification-daemon">
                <Switch
                  id="notification-daemon"
                  checked={settings.notifications.daemonStopped}
                  disabled={preferencesLocked}
                  onChange={(daemonStopped) => onNotifications({ ...settings.notifications, daemonStopped })}
                />
              </Row>
            </Section>

            <Section id="settings-daemon" title={t("settings.channel.label")}>
              <Row
                label={t("settings.channel.network")}
                htmlFor="channel-network"
                note={
                  channel?.enabled === true && channel.port !== null
                    ? t("settings.channel.port", { port: channel.port })
                    : undefined
                }
              >
                <Switch
                  id="channel-network"
                  checked={channel?.enabled ?? false}
                  disabled={daemonLocked || channel === null || unset}
                  onChange={setConfirming}
                />
              </Row>
              <Row label={t("settings.channel.restart")}>
                <button
                  type="button"
                  className="button button--small"
                  disabled={daemonLocked || !running}
                  onClick={onRestart}
                >
                  {t("daemon.restart")}
                </button>
              </Row>
            </Section>
          </div>
        </div>
      </main>
    </Shell>
  );
}

/** Una scheda della pagina: un titolo e le righe separate da un filetto. */
function Section({
  id,
  title,
  danger = false,
  children,
}: {
  id: string;
  title: string;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    <section className={`card card--settings${danger ? " card--danger" : ""}`} aria-labelledby={id}>
      <h2 className="card__heading" id={id}>
        {title}
      </h2>
      {children}
    </section>
  );
}

/** Una riga: il testo a sinistra — con la sua nota, e ciò che lo stato
 * aggiunge sotto — e il controllo a destra. */
function Row({
  label,
  note,
  htmlFor,
  children,
}: {
  label: string;
  note?: ReactNode;
  htmlFor?: string;
  children: ReactNode;
}) {
  return (
    <div className="setting-row">
      <div className="setting-row__text">
        {htmlFor === undefined ? (
          <span className="setting-row__label">{label}</span>
        ) : (
          <label className="setting-row__label" htmlFor={htmlFor}>
            {label}
          </label>
        )}
        {note !== undefined && <div className="setting-row__note">{note}</div>}
      </div>
      <div className="setting-row__control">{children}</div>
    </div>
  );
}
