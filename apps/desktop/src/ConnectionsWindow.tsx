// La finestra Connections: il contenitore che collega le sei pagine —
// Connections, gli agenti (DA4b), i progetti (N6), le novità (DA7c), la
// diagnostica (DA6) e le impostazioni (DA4) — allo stato del daemon, alle
// preferenze dell'applicazione e ai comandi del processo Rust.
//
// La pagina corrente è decisa dal processo, che ne fa il titolo nativo: la
// barra laterale la chiede a lui e la webview la rilegge a ogni apertura. Le
// preferenze si cambiano soltanto passando dal processo, che scrive il
// documento; l'ascolto del canale, l'azzeramento dell'identità e le voci degli
// adapter sono lette e cambiate dalle funzioni che fermano e riavviano il
// daemon. Da DA5 anche l'avvio al login si legge dal sistema a ogni apertura —
// e lo si cambia dal suo interruttore — e «Show the welcome again» riapre il
// benvenuto. Da DA6 la diagnostica si rilegge all'apertura della sua pagina e
// con «Run again», e la disinstallazione — aperta dalle impostazioni o dal
// menu dell'icona — segue i passi che il processo annuncia. Da DA7c la pagina
// «What's new» si rilegga all'apertura e al cambio di lingua — le note stanno
// nel pacchetto, un file per lingua — e aprirla segna la versione in esecuzione
// come vista: il puntino della barra laterale sparisce. Da DA7d Settings ha la
// sezione Updates, collegata alla vista che il processo degli aggiornamenti
// emette: controllo, download e installazione, che è un'azione lunga della
// pagina come quelle che fermano il daemon. Da DA7e Settings ha la riga
// «Allow notifications», col permesso vero letto dal processo a ogni apertura
// e chiesto da «Allow…», e «Open System Settings» quando è negato.

import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { connectAgent, disconnectAgent, scanAgents } from "./agents/api";
import type { AgentId, AgentRow } from "./agents/types";
import { changeAutostart, fetchAutostart, openLoginItems } from "./autostart/api";
import type { AutostartView } from "./autostart/types";
import { Agents, type AgentFailure, type AgentsBusy } from "./components/Agents";
import { Connections } from "./components/Connections";
import { Diagnostics, type DiagnosticsNotice } from "./components/Diagnostics";
import { Projects, type ProjectsBusy } from "./components/Projects";
import { Settings, type SettingsBusy } from "./components/Settings";
import { UninstallDialog, type UninstallPhase } from "./components/UninstallDialog";
import { onWindowShown, quitApp, toCommandError } from "./daemon/api";
import type { CommandError } from "./daemon/types";
import { useDaemon } from "./daemon/useDaemon";
import { fetchDiagnostics, fetchLog, copyText, exportReport } from "./diagnostics/api";
import { reportFileName, summaryText } from "./diagnostics/format";
import type { DiagnosticsView, LogFilter, LogView } from "./diagnostics/types";
import {
  fetchNotificationPermission,
  openNotificationSettings,
  requestNotificationPermission,
} from "./notifications/api";
import type { NotificationPermission } from "./notifications/types";
import { fetchPage, showPage, type Page } from "./navigation";
import {
  addProject as addFolderToList,
  fetchProjects,
  pickFolder,
  removeProject as removeFromList,
} from "./projects/api";
import type { PickedProject, ProjectsView } from "./projects/types";
import { fetchWhatsNew, markWhatsNewSeen } from "./whatsnew/api";
import type { WhatsNewView } from "./whatsnew/types";
import { WhatsNew } from "./components/WhatsNew";
import { showPairingWindow } from "./pairing/api";
import type { Channel } from "./updates/types";
import { useUpdate } from "./updates/useUpdate";
import {
  fetchChannelConfig,
  fetchCliTool,
  installCliTool,
  resetIdentity,
  setChannel as changeChannel,
  showWelcome,
} from "./settings/api";
import type {
  Appearance,
  ChannelConfig,
  CliToolView,
  Language,
  NotificationPreferences,
  ResetOutcome,
  SettingsPatch,
} from "./settings/types";
import { updateSettings, useSettings } from "./settings/useSettings";
import {
  fetchUninstallPlan,
  onUninstallProgress,
  onUninstallRequested,
  revealInFinder,
  runUninstall,
} from "./uninstall/api";
import {
  DEFAULT_CHOICES,
  mergeProgress,
  planned,
  resumeFrom,
  withStep,
} from "./uninstall/format";
import type {
  StepProgress,
  UninstallChoices,
  UninstallPlan,
  UninstallProgress,
  UninstallStep,
} from "./uninstall/types";

/** Il foglio della disinstallazione: in quale momento è, con che piano, che
 * scelte e che avanzamento. */
type Uninstall = {
  phase: UninstallPhase;
  plan: UninstallPlan;
  choices: UninstallChoices;
  progress: UninstallProgress | null;
};

export function ConnectionsWindow() {
  const { t, i18n } = useTranslation();
  const daemon = useDaemon();
  const settings = useSettings();
  const update = useUpdate();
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
  // La diagnostica (DA6): letta all'apertura della pagina e con «Run again».
  const [diagnostics, setDiagnostics] = useState<DiagnosticsView | null>(null);
  const [checking, setChecking] = useState(false);
  const [log, setLog] = useState<LogView | null>(null);
  const [readingLog, setReadingLog] = useState(false);
  const [logFilter, setLogFilter] = useState<LogFilter>("all");
  const [diagnosticsNotice, setDiagnosticsNotice] = useState<DiagnosticsNotice | null>(null);
  const [uninstall, setUninstall] = useState<Uninstall | null>(null);
  // Le note di rilascio (DA7c), letta all'apertura della pagina.
  const [whatsNew, setWhatsNew] = useState<WhatsNewView | null>(null);
  // I progetti (N6), letti all'apertura della pagina e dopo ogni modifica; la
  // cartella scelta col selettore attende la conferma nel foglio.
  const [projects, setProjects] = useState<ProjectsView | null>(null);
  const [picked, setPicked] = useState<PickedProject | null>(null);
  const [projectsBusy, setProjectsBusy] = useState<ProjectsBusy>(null);
  const [projectsNotice, setProjectsNotice] = useState<{ name: string } | null>(null);
  // Il permesso delle notifiche (DA7e), letto all'apertura: `null` finché il
  // processo non lo ha detto, e allora la riga offre soltanto «Allow…».
  const [permission, setPermission] = useState<NotificationPermission | null>(null);
  const [permissionBusy, setPermissionBusy] = useState(false);
  // Lo strumento da riga di comando (AD-070): un'azione facoltativa di
  // Settings, letta all'apertura; `null` finché il processo non l'ha detto.
  const [cliTool, setCliTool] = useState<CliToolView | null>(null);
  const [cliToolBusy, setCliToolBusy] = useState(false);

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

  // Una risposta del log vale soltanto se nel frattempo non è cambiato il
  // filtro: quella di un filtro vecchio si lascia perdere.
  const filter = useRef<LogFilter>("all");
  const logTicket = useRef(0);

  const readLog = useCallback(async (at: LogFilter) => {
    const request = ++logTicket.current;
    setReadingLog(true);
    try {
      const table = await fetchLog(at);
      if (request === logTicket.current) {
        setLog(table);
      }
    } catch (failure: unknown) {
      // Il comando risponde sempre con una tabella; un rifiuto è del canale
      // verso il processo, e la tabella dice che il log non si è potuto leggere.
      if (request === logTicket.current) {
        setLog({ available: false, records: [], truncated: false, fromDaemon: false });
        console.error(failure);
      }
    } finally {
      if (request === logTicket.current) {
        setReadingLog(false);
      }
    }
  }, []);

  const readDiagnostics = useCallback(async () => {
    setChecking(true);
    try {
      setDiagnostics(await fetchDiagnostics());
    } catch (failure: unknown) {
      // Una lettura che non riesce è un errore della pagina: i controlli non
      // si inventano.
      setDiagnostics(null);
      setPageError(toCommandError(failure));
    } finally {
      setChecking(false);
    }
  }, []);

  // I controlli e la tabella del log, letti insieme, come all'apertura e con
  // «Run again». Il log, a daemon fermo, si legge sotto lock: mai in polling.
  const refreshDiagnostics = useCallback(async () => {
    await Promise.all([readDiagnostics(), readLog(filter.current)]);
  }, [readDiagnostics, readLog]);

  const readWhatsNew = useCallback(async () => {
    try {
      setWhatsNew(await fetchWhatsNew());
    } catch (failure: unknown) {
      // Il comando non rifiuta per le note che mancano: lo dice la vista. Un
      // rifiuto è del canale verso il processo.
      setWhatsNew(null);
      setPageError(toCommandError(failure));
    }
  }, []);

  // Aprire la pagina la segna come vista: la versione in esecuzione diventa
  // quella nota e il puntino sparisce — con l'evento delle preferenze, in ogni
  // finestra. Una scrittura che non riesce lo dice sulla pagina.
  const openWhatsNew = useCallback(async () => {
    void readWhatsNew();
    try {
      await markWhatsNewSeen();
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    }
  }, [readWhatsNew]);

  // I progetti si leggono senza lock, anche a daemon fermo: all'apertura della
  // pagina, dopo ogni scelta e dopo ogni modifica, così dicono com'è rimasto
  // l'elenco. Una lettura che non riesce è un errore della pagina.
  const readProjects = useCallback(async () => {
    try {
      setProjects(await fetchProjects());
    } catch (failure: unknown) {
      setProjects(null);
      setPageError(toCommandError(failure));
    }
  }, []);

  // «Add…»: il selettore di sistema sceglie la cartella e il processo la
  // risolve; il foglio la mostra prima di aggiungerla. Una cartella già in
  // elenco non ha nulla da confermare: lo dice una nota.
  const chooseFolder = async () => {
    setProjectsNotice(null);
    setPageError(null);
    try {
      const chosen = await pickFolder();
      if (chosen === null) {
        return;
      }
      if (chosen.listed) {
        setProjectsNotice({ name: chosen.label });
        await readProjects();
        return;
      }
      setPicked(chosen);
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    }
  };

  // Aggiungere e togliere: con il daemon in esecuzione la modifica passa dal
  // canale amministrativo e ha effetto subito (N7); da fermo segue lo schema di
  // DA4 — la conferma è già stata data, nel foglio o sulla riga — e all'esito
  // l'elenco è riletto.
  const addFolder = async (path: string) => {
    setPicked(null);
    setProjectsNotice(null);
    setProjectsBusy({ action: "add" });
    setPageError(null);
    try {
      await addFolderToList(path);
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      await readProjects();
      setProjectsBusy(null);
    }
  };

  const removeFolder = async (projectId: string) => {
    setProjectsNotice(null);
    setProjectsBusy({ action: "remove", projectId });
    setPageError(null);
    try {
      await removeFromList(projectId);
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      await readProjects();
      setProjectsBusy(null);
    }
  };

  // Il permesso delle notifiche si rilegge a ogni apertura: l'utente lo
  // cambia da Impostazioni di Sistema. Una lettura che non riesce non è un
  // errore della pagina: la riga offre «Allow…», che è anche il modo di
  // riprovare, come nel benvenuto.
  const readPermission = useCallback(async () => {
    try {
      setPermission(await fetchNotificationPermission());
    } catch {
      setPermission(null);
    }
  }, []);

  // Lo stato del collegamento a `totum`, letto senza smuovere nulla: una
  // lettura che non riesce non è un errore della pagina, la riga non lo dice.
  const readCliTool = useCallback(async () => {
    try {
      setCliTool(await fetchCliTool());
    } catch {
      setCliTool(null);
    }
  }, []);

  // «Install…» crea il collegamento al `totum` del pacchetto; al ritorno lo
  // stato riletto dice com'è andata, e un rifiuto lo dice la pagina.
  const installCommandLineTool = async () => {
    setCliToolBusy(true);
    setPageError(null);
    try {
      setCliTool(await installCliTool());
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
      await readCliTool();
    } finally {
      setCliToolBusy(false);
    }
  };

  // «Allow…» fa la vera domanda di sistema, una volta sola; lo stato che ne
  // segue è quello che la riga mostra.
  const allowNotifications = async () => {
    setPermissionBusy(true);
    setPageError(null);
    try {
      setPermission(await requestNotificationPermission());
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    } finally {
      setPermissionBusy(false);
    }
  };

  const notificationSettings = () => {
    setPageError(null);
    void openNotificationSettings().catch((failure: unknown) =>
      setPageError(toCommandError(failure)),
    );
  };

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
        .then((next) => {
          setPage(next);
          if (next === "diagnostics") {
            void refreshDiagnostics();
          }
          if (next === "whatsNew") {
            void openWhatsNew();
          }
          if (next === "projects") {
            void readProjects();
          }
        })
        .catch(failed);
      void readChannel();
      void readAgents();
      void readAutostart();
      void readPermission();
      void readCliTool();
    };
    onWindowShown(shown).then(keep, failed);
    shown();
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [
    failed,
    readChannel,
    readAgents,
    readAutostart,
    readPermission,
    readCliTool,
    refreshDiagnostics,
    openWhatsNew,
    readProjects,
  ]);

  // Le note stanno nel pacchetto in una lingua per file: cambiar lingua le
  // rilegge, se la pagina è aperta.
  const language = settings.effectiveLanguage;
  useEffect(() => {
    if (page === "whatsNew") {
      void readWhatsNew();
    }
    // La pagina non è una dipendenza: aprirla rilegge già.
  }, [language, readWhatsNew]);

  // La barra laterale mostra la pagina subito e lo dice al processo, che ne
  // cambia il titolo nativo; la rilettura all'apertura conferma.
  const navigate = (next: Page) => {
    setPage(next);
    showPage(next).catch((failure: unknown) => setPageError(toCommandError(failure)));
    if (next === "diagnostics") {
      setDiagnosticsNotice(null);
      void refreshDiagnostics();
    }
    if (next === "whatsNew") {
      void openWhatsNew();
    }
    if (next === "projects") {
      void readProjects();
    }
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

  // Il filtro della tabella: cambiarlo rilegge il log, dal daemon o dalla
  // radice, col livello minimo nuovo.
  const changeFilter = (next: LogFilter) => {
    filter.current = next;
    setLogFilter(next);
    void readLog(next);
  };

  // «Copy summary»: il riassunto è composto qui, nella lingua dell'interfaccia,
  // dai dati tipizzati della pagina; il processo lo porta negli appunti.
  const copySummary = async () => {
    if (diagnostics === null) {
      return;
    }
    setPageError(null);
    setDiagnosticsNotice(null);
    try {
      await copyText(summaryText(diagnostics, t, i18n.language));
      setDiagnosticsNotice("copied");
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    }
  };

  // «Export report…»: il processo rilegge tutto e chiede dove salvare. Una
  // finestra chiusa non è un errore e non dice nulla.
  const exportDiagnosticReport = async () => {
    setPageError(null);
    setDiagnosticsNotice(null);
    try {
      if (await exportReport(reportFileName())) {
        setDiagnosticsNotice("reportSaved");
      }
    } catch (failure: unknown) {
      setPageError(toCommandError(failure));
    }
  };

  // La disinstallazione (DA6): il foglio si apre dalle impostazioni o dal
  // menu dell'icona, con il piano letto dal processo; i passi poi arrivano
  // dall'evento, uno stato alla volta, e l'esito dal comando.
  // Le righe degli agenti dicono chi è collegato: la lettura che le ha
  // rifiutate si rifà aprendo il foglio, così nomina gli agenti giusti.
  const agentsRead = useRef<AgentRow[] | null>(null);
  useEffect(() => {
    agentsRead.current = agentRows;
  }, [agentRows]);

  const openUninstall = useCallback(async () => {
    if (agentsRead.current === null) {
      void readAgents();
    }
    let plan: UninstallPlan;
    try {
      plan = await fetchUninstallPlan();
    } catch (failure: unknown) {
      plan = { phones: null, programRemoval: "uninstaller" };
      console.error(failure);
    }
    setUninstall({ phase: "choosing", plan, choices: DEFAULT_CHOICES, progress: null });
  }, [readAgents]);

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
    const requested = () => void openUninstall();
    const progressed = (step: StepProgress) =>
      setUninstall((current) =>
        current === null || current.progress === null
          ? current
          : { ...current, progress: withStep(current.progress, step) },
      );
    onUninstallRequested(requested).then(keep, failed);
    onUninstallProgress(progressed).then(keep, failed);
    return () => {
      disposed = true;
      for (const unlisten of unlistens) {
        unlisten();
      }
    };
  }, [failed, openUninstall]);

  // `from` è il passo da cui riprendere dopo un fallimento; `null` per
  // cominciare, con i passi selezionati già in attesa sotto gli occhi.
  const startUninstall = async (from: UninstallStep | null) => {
    const current = uninstall;
    if (current === null) {
      return;
    }
    setPageError(null);
    setDiagnosticsNotice(null);
    const base = from === null ? planned(current.choices) : (current.progress ?? planned(current.choices));
    setUninstall({ ...current, phase: "running", progress: base });
    try {
      const progress = await runUninstall(current.choices, from);
      setUninstall((latest) =>
        latest === null
          ? latest
          : {
              ...latest,
              progress: mergeProgress(latest.progress, progress),
              phase: progress.finished ? "done" : "stopped",
            },
      );
    } catch (failure: unknown) {
      // Il processo non ha eseguito: lo si dice sulla pagina, senza passi.
      setUninstall(null);
      setPageError(toCommandError(failure));
    }
  };

  const quit = () => void quitApp().catch(failed);
  const showInFinder = () => void revealInFinder().catch(failed).then(quit);

  const dismiss = () => {
    setPageError(null);
    setAgentsError(null);
    update.dismissError();
    daemon.dismissError();
  };

  if (page === "whatsNew") {
    return (
      <WhatsNew
        view={daemon.view}
        notes={whatsNew}
        rows={agentRows}
        busy={agentBusy}
        failure={agentFailure}
        error={pageError ?? daemon.error}
        unseen={settings.whatsNewUnseen}
        onConnect={(agent) => void changeAgent("connect", agent)}
        onRetry={() => {
          if (agentFailure !== null) {
            void changeAgent(agentFailure.action, agentFailure.agent);
          }
        }}
        onDismissFailure={() => setAgentFailure(null)}
        onNavigate={navigate}
        onDismissError={dismiss}
      />
    );
  }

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
        onDiagnostics={() => navigate("diagnostics")}
        onDismissError={dismiss}
        unseen={settings.whatsNewUnseen}
      />
    );
  }

  if (page === "projects") {
    return (
      <Projects
        view={daemon.view}
        projects={projects}
        picked={picked}
        busy={projectsBusy}
        daemonBusy={daemon.busy !== null}
        error={pageError ?? daemon.error}
        notice={projectsNotice}
        onAdd={() => void chooseFolder()}
        onConfirmAdd={(path) => void addFolder(path)}
        onCancelAdd={() => setPicked(null)}
        onRemove={(projectId) => void removeFolder(projectId)}
        onStart={() => void daemon.start()}
        onNavigate={navigate}
        onDismissError={dismiss}
        unseen={settings.whatsNewUnseen}
      />
    );
  }

  if (page === "diagnostics") {
    return (
      <Diagnostics
        daemon={daemon.view}
        diagnostics={diagnostics}
        checking={checking}
        log={log}
        filter={logFilter}
        readingLog={readingLog}
        notice={diagnosticsNotice}
        error={pageError ?? daemon.error}
        onNavigate={navigate}
        onRunAgain={() => void refreshDiagnostics()}
        onFilter={changeFilter}
        onCopy={() => void copySummary()}
        onExport={() => void exportDiagnosticReport()}
        onStart={() => void daemon.start()}
        onDismissError={dismiss}
        onDismissNotice={() => setDiagnosticsNotice(null)}
        unseen={settings.whatsNewUnseen}
      />
    );
  }

  if (page === "settings") {
    return (
      <Settings
        view={daemon.view}
        settings={settings}
        channel={channel}
        busy={update.view?.state === "installing" ? "update" : busy}
        daemonBusy={daemon.busy !== null}
        error={pageError ?? daemon.error ?? update.error}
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
        permission={permission}
        permissionBusy={permissionBusy}
        onAllowNotifications={() => void allowNotifications()}
        onOpenNotificationSettings={notificationSettings}
        onChannel={(enabled) => void applyChannel(enabled)}
        onRestart={() => void daemon.restart()}
        cliTool={cliTool}
        cliToolBusy={cliToolBusy}
        onInstallCliTool={() => void installCommandLineTool()}
        onReset={() => void reset()}
        onUninstall={() => void openUninstall()}
        update={update.view}
        onUpdateChannel={(channel: Channel) =>
          void change({ updates: { ...settings.updates, channel } })
        }
        onAutoDownload={(autoDownload) =>
          void change({ updates: { ...settings.updates, autoDownload } })
        }
        onCheckUpdates={() => void update.check()}
        onDownloadUpdate={() => void update.download()}
        onInstallUpdate={() => void update.install()}
        uninstall={
          uninstall === null ? null : (
            <UninstallDialog
              phase={uninstall.phase}
              plan={uninstall.plan}
              agents={(agentRows ?? []).filter((row) => row.configured).map((row) => row.id)}
              choices={uninstall.choices}
              progress={uninstall.progress}
              onChoices={(choices) =>
                setUninstall((current) => (current === null ? current : { ...current, choices }))
              }
              onConfirm={() => void startUninstall(null)}
              onCancel={() => setUninstall(null)}
              onRetry={() => void startUninstall(resumeFrom(uninstall.progress ?? planned(uninstall.choices)))}
              onClose={() => setUninstall(null)}
              onShowInFinder={showInFinder}
              onQuit={quit}
            />
          )
        }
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
      onSetPermissions={daemon.setPermissions}
      onRename={daemon.rename}
      onNavigate={navigate}
      onDismissError={daemon.dismissError}
      unseen={settings.whatsNewUnseen}
    />
  );
}
