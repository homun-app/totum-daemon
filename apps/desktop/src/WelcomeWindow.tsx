// La finestra di benvenuto: il contenitore che collega i tre passi allo stato
// del daemon, alle preferenze dell'applicazione e ai comandi del processo Rust
// (DA5).
//
// Il secondo passo comincia con ciò che si legge — il permesso delle
// notifiche, gli agenti sul computer — e avvia il daemon se è fermo, con lo
// stesso percorso di DA2. «Continue» applica le scelte: l'avvio al login, poi
// gli agenti uno dopo l'altro, mostrando l'avanzamento nella riga. Un agente
// che non si collega non blocca il primo avvio: la riga lo dice e rimanda ad
// Agents. Un avvio al login rifiutato resta sul passo, con il suo errore,
// finché l'utente non cambia qualcosa. Il terzo passo è il pairing di DA3:
// «Skip for now» e l'associazione riuscita concludono il primo avvio nel
// processo, che scrive `onboarding` e chiude la finestra.

import { useCallback, useEffect, useRef, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { useTranslation } from "react-i18next";
import { connectAgent, scanAgents } from "./agents/api";
import type { AgentRow } from "./agents/types";
import { changeAutostart, fetchAutostart, openLoginItems } from "./autostart/api";
import { connectable, joinNames } from "./autostart/format";
import type { AutostartView } from "./autostart/types";
import { ExactChanges } from "./components/AgentDialog";
import { ChannelDialog } from "./components/ChannelDialog";
import { ConfirmDialog } from "./components/ConfirmDialog";
import { Pairing } from "./components/Pairing";
import {
  Welcome,
  type AgentProgress,
  type WelcomeProps,
  type WelcomeStep,
} from "./components/Welcome";
import { canStart } from "./components/status";
import { onWindowShown, openConnections, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemon } from "./daemon/useDaemon";
import {
  fetchNotificationPermission,
  openNotificationSettings,
  requestNotificationPermission,
} from "./notifications/api";
import type { NotificationPermission } from "./notifications/types";
import { showPage } from "./navigation";
import { usePairing } from "./pairing/usePairing";
import { finishOnboarding, setChannel } from "./settings/api";
import { updateSettings, useSettings } from "./settings/useSettings";

/** Ogni volta che il processo mostra la finestra il benvenuto ricomincia dal
 * primo passo, con le scelte iniziali: rifare il componente azzera il suo
 * stato. L'evento di una finestra mostrata prima che questa pagina fosse
 * caricata va perso, ma allora lo stato è già quello iniziale. */
export function WelcomeWindow() {
  const [generation, setGeneration] = useState(0);

  useEffect(() => {
    let disposed = false;
    const unlistens: UnlistenFn[] = [];
    const keep = (unlisten: UnlistenFn) => {
      if (disposed) {
        unlisten();
      } else {
        unlistens.push(unlisten);
      }
    };
    const failed = (failure: unknown) => console.error(failure);
    onWindowShown(() => setGeneration((count) => count + 1)).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, []);

  return <WelcomeFlow key={generation} />;
}

function WelcomeFlow() {
  const daemon = useDaemon();
  // Le preferenze arrivano dal processo: la lingua scelta al primo passo
  // cambia subito in tutte le finestre.
  const settings = useSettings();
  const [step, setStep] = useState<WelcomeStep>(1);
  const [permission, setPermission] = useState<NotificationPermission | null>(null);
  const [permissionBusy, setPermissionBusy] = useState(false);
  const [login, setLogin] = useState(true);
  const [autostart, setAutostart] = useState<AutostartView | null>(null);
  const [agents, setAgents] = useState<AgentRow[] | null>(null);
  const [connectAgents, setConnectAgents] = useState(true);
  const [progress, setProgress] = useState<AgentProgress>({
    connecting: null,
    done: [],
    failed: [],
  });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<CommandError | null>(null);
  const [exact, setExact] = useState(false);
  const started = useRef(false);
  // Il canale del telefono, nel terzo passo: la conferma, l'attesa e l'errore.
  const [confirming, setConfirming] = useState(false);
  const [channelBusy, setChannelBusy] = useState(false);
  const [channelError, setChannelError] = useState<CommandError | null>(null);

  const failed = useCallback((failure: unknown) => setError(toCommandError(failure)), []);

  // Il secondo passo comincia con ciò che si legge: il permesso delle
  // notifiche e gli agenti sul computer. Se la lettura degli agenti non
  // riesce, la riga non si mostra e l'errore resta in alto; del permesso non
  // si sa nulla, e «Allow…» resta l'unica via.
  useEffect(() => {
    if (step !== 2) {
      return;
    }
    let disposed = false;
    fetchNotificationPermission().then(
      (state) => {
        if (!disposed) {
          setPermission(state);
        }
      },
      () => {},
    );
    scanAgents().then(
      (view) => {
        if (!disposed) {
          setAgents(view.agents);
        }
      },
      (failure: unknown) => {
        if (!disposed) {
          setAgents(null);
          failed(failure);
        }
      },
    );
    return () => {
      disposed = true;
    };
  }, [step, failed]);

  // All'ingresso nel passo il daemon parte se è fermo — lo stesso percorso di
  // DA2 — e la riga ne segue la vista. Una volta sola, anche se la vista
  // continua a cambiare.
  useEffect(() => {
    if (step !== 2 || started.current || !canStart(daemon.view)) {
      return;
    }
    started.current = true;
    void daemon.start();
  }, [step, daemon.view, daemon.start]);

  const readAutostart = async (): Promise<void> => {
    try {
      setAutostart(await fetchAutostart());
    } catch (failure: unknown) {
      failed(failure);
    }
  };

  const allow = async () => {
    setPermissionBusy(true);
    setError(null);
    try {
      setPermission(await requestNotificationPermission());
    } catch (failure: unknown) {
      failed(failure);
    } finally {
      setPermissionBusy(false);
    }
  };

  // «Continue»: l'avvio al login, poi gli agenti uno dopo l'altro. Si passa al
  // passo successivo soltanto se nulla è stato rifiutato; gli agenti già
  // tentati non si ritentano, così il «Continue» dopo un fallimento va avanti.
  const apply = async () => {
    setBusy(true);
    setError(null);
    let blocked = false;
    if (login) {
      try {
        setAutostart(await changeAutostart(true));
      } catch (failure: unknown) {
        failed(failure);
        blocked = true;
        await readAutostart();
      }
    }
    if (connectAgents) {
      const attempted = new Set([...progress.done, ...progress.failed]);
      for (const row of connectable(agents)) {
        if (attempted.has(row.id)) {
          continue;
        }
        setProgress((current) => ({ ...current, connecting: row.id }));
        try {
          await connectAgent(row.id);
          setProgress((current) => ({ ...current, done: [...current.done, row.id] }));
        } catch {
          setProgress((current) => ({ ...current, failed: [...current.failed, row.id] }));
          blocked = true;
        }
      }
      setProgress((current) => ({ ...current, connecting: null }));
    }
    setBusy(false);
    if (!blocked) {
      setStep(3);
    }
  };

  const openAgents = () => {
    void openConnections()
      .then(() => showPage("agents"))
      .catch(failed);
  };

  const loginItems = () => {
    void openLoginItems().catch(failed);
  };

  // «Open System Settings» (DA7e): il pannello delle notifiche, dove
  // l'utente riaccende quelle di Totum.
  const notificationSettings = () => {
    void openNotificationSettings().catch(failed);
  };

  // «Skip for now», o «Done» dopo l'associazione: lo dice al processo, che
  // scrive `onboarding` e chiude la finestra.
  const finish = useCallback(() => void finishOnboarding().catch(failed), [failed]);

  // Il canale del telefono si accende col percorso delle impostazioni: la
  // conferma, poi il daemon fermato, il canale acceso e il riavvio. Il
  // pairing parte da solo appena il canale risulta acceso.
  const turnOn = async () => {
    setConfirming(false);
    setChannelBusy(true);
    setChannelError(null);
    try {
      await setChannel(true);
    } catch (failure: unknown) {
      setChannelError(toCommandError(failure));
    } finally {
      setChannelBusy(false);
    }
  };

  const candidates = connectable(agents);
  let dialog = null;
  if (step === 2 && exact) {
    dialog = <ExactDialog candidates={candidates} onClose={() => setExact(false)} />;
  } else if (step === 3 && confirming) {
    dialog = (
      <ChannelDialog
        enabled
        running={daemon.view?.state === "running"}
        busy={channelBusy}
        onCancel={() => setConfirming(false)}
        onConfirm={() => void turnOn()}
      />
    );
  }

  const setup: WelcomeProps["setup"] = {
    daemon: daemon.view,
    daemonError: daemon.error,
    onStart: () => void daemon.start(),
    permission,
    permissionBusy,
    onAllow: () => void allow(),
    onOpenNotificationSettings: notificationSettings,
    login,
    onLogin: setLogin,
    autostart,
    agents,
    connectAgents,
    onConnectAgents: setConnectAgents,
    progress,
    onShowExact: () => setExact(true),
    onOpenAgents: openAgents,
    onOpenLoginItems: loginItems,
    busy,
    error,
    onContinue: () => void apply(),
  };

  return (
    <Welcome
      step={step}
      settings={settings}
      onLanguage={(language) => void updateSettings({ language }).catch(failed)}
      onGetStarted={() => setStep(2)}
      dialog={dialog}
      onSkip={finish}
      setup={step === 2 ? setup : undefined}
      pairing={
        step === 3 ? (
          <PairingStep
            channelBusy={channelBusy}
            channelError={channelError}
            onEnableChannel={() => {
              setChannelError(null);
              setConfirming(true);
            }}
            onFinish={finish}
            onError={failed}
          />
        ) : undefined
      }
    />
  );
}

/** «Show the exact changes»: lo stesso dettaglio del foglio di DA4b, per gli
 * agenti che si collegano. Un dialogo che mostra, senza scelta. */
function ExactDialog({ candidates, onClose }: { candidates: AgentRow[]; onClose: () => void }) {
  const { t } = useTranslation();
  const changes = candidates.flatMap((row) => row.connect);
  return (
    <ConfirmDialog
      wide
      cancel={false}
      title={t("welcome.setup.agents.label")}
      body={t("welcome.setup.agents.found", {
        count: candidates.length,
        names: joinNames(
          candidates.map((row) => t(`agentsPage.names.${row.id}`)),
          t("common.and"),
        ),
      })}
      confirmLabel={t("pairing.outcome.close")}
      onConfirm={onClose}
      onCancel={onClose}
    >
      <div className="sheet">
        <ExactChanges changes={changes} />
      </div>
    </ConfirmDialog>
  );
}

/** Il terzo passo: il pairing di DA3 dentro la finestra. Col canale spento il
 * riquadro offre il pulsante che accende l'ascolto — la conferma e il cambio
 * stanno in chi lo mostra — e non c'è «Close»: la finestra ha «Skip for now».
 */
function PairingStep({
  channelBusy,
  channelError,
  onEnableChannel,
  onFinish,
  onError,
}: {
  channelBusy: boolean;
  channelError: CommandError | null;
  onEnableChannel: () => void;
  onFinish: () => void;
  onError: (error: unknown) => void;
}) {
  const pairing = usePairing(false);
  const openConnectionsThenFinish = () => {
    void openConnections().then(onFinish).catch(onError);
  };
  return (
    <Pairing
      daemon={pairing.view}
      opened={pairing.opened}
      status={pairing.status}
      busy={pairing.busy}
      error={channelError ?? pairing.error}
      now={pairing.now}
      totalMs={pairing.totalMs}
      onAccept={pairing.accept}
      onDecline={pairing.decline}
      onNewCode={pairing.newCode}
      onClose={onFinish}
      onOpenConnections={openConnectionsThenFinish}
      onEnableChannel={onEnableChannel}
      channelBusy={channelBusy}
      closable={false}
      compact
    />
  );
}
