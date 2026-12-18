// La finestra Connections: il contenitore che collega le tre pagine —
// Connections, gli agenti (DA4b) e le impostazioni (DA4) — allo stato del
// daemon, alle preferenze dell'applicazione e ai comandi del processo Rust.
//
// La pagina corrente è decisa dal processo, che ne fa il titolo nativo: la
// barra laterale la chiede a lui e la webview la rilegge a ogni apertura. Le
// preferenze si cambiano soltanto passando dal processo, che scrive il
// documento; l'ascolto del canale, l'azzeramento dell'identità e le voci degli
// adapter sono lette e cambiate dalle funzioni che fermano e riavviano il
// daemon. Da DA5 anche l'avvio al login si legge dal sistema a ogni apertura —
// e lo si cambia dal suo interruttore — e «Show the welcome again» riapre il
// benvenuto.

import { useCallback, useEffect, useState } from "react";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { connectAgent, disconnectAgent, scanAgents } from "./agents/api";
import type { AgentId, AgentRow } from "./agents/types";
import { changeAutostart, fetchAutostart, openLoginItems } from "./autostart/api";
import type { AutostartView } from "./autostart/types";
import { Agents, type AgentFailure, type AgentsBusy } from "./components/Agents";
import { Connections } from "./components/Connections";
import { Settings, type SettingsBusy } from "./components/Settings";
import { onWindowShown, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemon } from "./daemon/useDaemon";
import { fetchPage, showPage, type Page } from "./navigation";
import { showPairingWindow } from "./pairing/api";
import {
  fetchChannelConfig,
  resetIdentity,
  setChannel as changeChannel,
  showWelcome,
} from "./settings/api";
import type {
  Appearance,
  ChannelConfig,
  Language,
  NotificationPreferences,
  ResetOutcome,
  SettingsPatch,
} from "./settings/types";
import { updateSettings, useSettings } from "./settings/useSettings";

export function ConnectionsWindow() {
  const daemon = useDaemon();
  const settings = useSettings();
  const [page, setPage] = useState<Page>("connections");
  const [channel, setChannel] = useState<ChannelConfig | null>(null);
  const [autostart, setAutostart] = useState<AutostartView | null>(null);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [pageError, setPageError] = useState<CommandError | null>(null);
  const [outcome, setOutcome] = useState<ResetOutcome | null>(null);
  const [busy, setBusy] = useState<SettingsBusy>(null);
  const [agentRows, setAgentRows] = useState<AgentRow[] | null>(null);
  const [scanning, setScanning] = useState(false);
  // Il computer non si è potuto leggere: lo dice la pagina, e una lettura
  // riuscita lo porta via.
  const [agentsError, setAgentsError] = useState<CommandError | null>(null);
  const [agentBusy, setAgentBusy] = useState<AgentsBusy>(null);
  // Il passo di un collegamento che non è riuscito: sta sulla riga dell'agente.
  const [agentFailure, setAgentFailure] = useState<AgentFailure | null>(null);

  const failed = useCallback((failure: unknown) => console.error(failure), []);

  const readAgents = useCallback(async () => {
    setScanning(true);
    try {
      setAgentRows((await scanAgents()).agents);
      setAgentsError(null);
    } catch (failure: unknown) {
      // Il computer non si legge: lo dice la pagina, senza righe.
      setAgentRows(null);
      setAgentsError(toCommandError(failure));
    } finally {
      setScanning(false);
    }
  }, []);

  const readChannel = useCallback(async () => {
    try {
      setChannel(await fetchChannelConfig());
    } catch (failure: unknown) {
      // Un documento dell'ascolto inutilizzabile: lo dice la pagina delle
      // impostazioni, con l'interruttore spento.
      setChannel(null);
      setPageError(toCommandError(failure));
    }
  }, []);

  const readAutostart = useCallback(async () => {
    try {
      setAutostart(await fetchAutostart());
    } catch (failure: unknown) {
      // Lo stato non si è potuto leggere: l'interruttore resta spento e
      // inattivo, e la pagina lo dice.
      setAutostart(null);
      setPageError(toCommandError(failure));
    }
  }, []);

  // La pagina, l'ascolto e l'avvio al login si rileggono a ogni apertura: una
  // finestra mostrata prima del suo caricamento avrebbe perso l'evento, la
  // pagina può essere cambiata dal menu dell'icona o dal popover, e le
  // registrazioni possono essere cambiate da fuori.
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
    const shown = () => {
      fetchPage()
        .then(setPage)
        .catch(failed);
      void readChannel();
      void readAgents();
      void readAutostart();
    };
    onWindowShown(shown).then(keep, failed);
    shown();
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [failed, readChannel, readAgents, readAutostart]);

  // La barra laterale mostra la pagina subito e lo dice al processo, che ne
  // cambia il titolo nativo; la rilettura all'apertura conferma.
  const navigate = (next: Page) => {
    setPage(next);
    showPage(next).catch((failure: unknown) => setPageError(toCommandError(failure)));
  };

  // Collegare o scollegare un agente: la conferma è già stata data nel
  // foglio. Le righe sono rilette all'esito, riuscito o no, perché dicono com'è
  // rimasto il computer.
  const changeAgent = async (action: "connect" | "disconnect", agent: AgentId) => {
    setAgentBusy({ agent, action });
    setPageError(null);
    setAgentFailure(null);
    try {
      if (action === "connect") {
        await connectAgent(agent);
      } else {
        await disconnectAgent(agent);
      }
    } catch (failure: unknown) {
      const error = toCommandError(failure);
      if (error.step) {
        setAgentFailure({ agent, action, error });
      } else {
        setPageError(error);
      }
    } finally {
      await readAgents();
      setAgentBusy(null);
    }
  };

  const change = async (patch: Partial<SettingsPatch>) => {
    try {
      await updateSettings(patch);
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    }
  };

  // L'interruttore mostra subito la scelta; all'esito l'ascolto è riletto dal
  // documento, così dice ciò che è stato davvero scritto.
  const applyChannel = async (enabled: boolean) => {
    setBusy("channel");
    setPageError(null);
    setChannel((previous) => (previous === null ? previous : { ...previous, enabled }));
    try {
      await changeChannel(enabled);
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      await readChannel();
      setBusy(null);
    }
  };

  // L'interruttore mostra subito la scelta; all'esito lo stato è riletto dal
  // sistema, così dice ciò che è stato davvero registrato.
  const applyAutostart = async (enabled: boolean) => {
    setAutostartBusy(true);
    setPageError(null);
    setAutostart((previous) => (previous === null ? previous : { ...previous, enabled }));
    try {
      setAutostart(await changeAutostart(enabled));
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      await readAutostart();
      setAutostartBusy(false);
    }
  };

  const loginItems = () => {
    void openLoginItems().catch((failure: unknown) => setPageError(toCommandError(failure)));
  };

  const replayWelcome = () => {
    setPageError(null);
    void showWelcome().catch((failure: unknown) => setPageError(toCommandError(failure)));
  };

  const reset = async () => {
    setBusy("reset");
    setPageError(null);
    setOutcome(null);
    try {
      setOutcome(await resetIdentity());
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      setBusy(null);
    }
  };

  const dismiss = () => {
    setPageError(null);
    setAgentsError(null);
    daemon.dismissError();
  };

  if (page === "agents") {
    return (
      <Agents
        view={daemon.view}
        rows={agentRows}
        scanning={scanning}
        busy={agentBusy}
        daemonBusy={daemon.busy !== null}
        error={agentsError ?? pageError ?? daemon.error}
        failure={agentFailure}
        onConnect={(agent) => void changeAgent("connect", agent)}
        onDisconnect={(agent) => void changeAgent("disconnect", agent)}
        onRetry={() => {
          if (agentFailure !== null) {
            void changeAgent(agentFailure.action, agentFailure.agent);
          }
        }}
        onDismissFailure={() => setAgentFailure(null)}
        onStart={() => void daemon.start()}
        onRescan={() => void readAgents()}
        onNavigate={navigate}
        onDismissError={dismiss}
      />
    );
  }

  if (page === "settings") {
    return (
      <Settings
        view={daemon.view}
        settings={settings}
        channel={channel}
        busy={busy}
        daemonBusy={daemon.busy !== null}
        error={pageError ?? daemon.error}
        outcome={outcome}
        onNavigate={navigate}
        onLanguage={(language: Language) => void change({ language })}
        onAppearance={(appearance: Appearance) => void change({ appearance })}
        onNotifications={(notifications: NotificationPreferences) => void change({ notifications })}
        autostart={autostart}
        autostartBusy={autostartBusy}
        onAutostart={(enabled) => void applyAutostart(enabled)}
        onOpenLoginItems={loginItems}
        onShowWelcome={replayWelcome}
        onChannel={(enabled) => void applyChannel(enabled)}
        onRestart={() => void daemon.restart()}
        onReset={() => void reset()}
        onDismissError={dismiss}
        onDismissOutcome={() => setOutcome(null)}
      />
    );
  }

  return (
    <Connections
      view={daemon.view}
      controllers={daemon.controllers}
      controllersError={daemon.controllersError}
      busy={daemon.busy !== null}
      error={daemon.error}
      onStart={() => void daemon.start()}
      onStop={() => void daemon.stop()}
      onRestart={() => void daemon.restart()}
      onPair={() => void showPairingWindow()}
      onRevoke={daemon.revoke}
      onNavigate={navigate}
      onDismissError={daemon.dismissError}
    />
  );
}
