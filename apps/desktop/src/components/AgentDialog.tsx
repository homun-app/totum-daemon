// Il foglio di conferma di un agente (DA4b): cosa cambia, «Show the exact
// changes» con i comandi e i percorsi, e la nota sulle sessioni già aperte.
// Scollegare chiede conferma con le righe inverse. È un dialogo come quelli
// delle impostazioni — la finestra sotto è `inert` e il focus entra su
// «Cancel» —, largo e con le due azioni eguali come il foglio della bozza.

import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { AgentRow, Change } from "../agents/types";
import { groupChanges, type AgentAction } from "../agents/format";
import { ConfirmDialog } from "./ConfirmDialog";
import { AgentTile } from "./AgentTile";

export type AgentDialogProps = {
  row: AgentRow;
  action: AgentAction;
  /** Il daemon è in esecuzione: la modifica lo riavvia. */
  running: boolean;
  /** Collegamento o scollegamento in corso: i pulsanti attendono. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function AgentDialog({ row, action, running, busy, onConfirm, onCancel }: AgentDialogProps) {
  const { t } = useTranslation();
  const [exact, setExact] = useState(false);
  const connecting = action === "connect";
  const name = t(`agentsPage.names.${row.id}`);
  const plugin = row.id === "claude-code";
  const daemon = running
    ? t("settings.channel.confirmRestart")
    : t("settings.channel.confirmNextStart");

  // Cosa cambia, una riga per cosa: prima ciò che Totum aggiunge o toglie
  // nell'agente, poi l'adapter in Totum, poi il daemon.
  const lines: { marker: "add" | "remove" | "daemon"; text: string }[] = [];
  if (connecting) {
    if (plugin) {
      lines.push({ marker: "add", text: t("agentsPage.sheet.change.plugin") });
    }
    lines.push({ marker: "add", text: t("agentsPage.sheet.change.adapter", { name }) });
  } else {
    if (plugin) {
      lines.push({ marker: "remove", text: t("agentsPage.sheet.change.pluginRemoval") });
    }
    lines.push({ marker: "remove", text: t("agentsPage.sheet.change.adapterRemoval", { name }) });
  }
  lines.push({ marker: "daemon", text: daemon });

  const changes = connecting ? row.connect : row.disconnect;
  const markers = { add: "+", remove: "−", daemon: "↺" } as const;
  const confirm = connecting
    ? busy
      ? t("agentsPage.sheet.connecting")
      : t("agentsPage.sheet.connect")
    : busy
      ? t("agentsPage.sheet.disconnecting")
      : t("agentsPage.disconnect");

  return (
    <ConfirmDialog
      sheet
      split
      danger={!connecting}
      dangerFill={!connecting}
      busy={busy}
      confirmLabel={confirm}
      title={
        <span className="sheet__title">
          <AgentTile id={row.id} />
          {connecting
            ? t("agentsPage.sheet.connectTitle", { name })
            : t("agentsPage.sheet.disconnectTitle", { name })}
        </span>
      }
      body={
        connecting
          ? t(`agentsPage.sheet.connectIntro.${row.id}`)
          : t(`agentsPage.sheet.disconnectIntro.${row.id}`)
      }
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div className="sheet">
        <div className="sheet__caption">{t("agentsPage.sheet.whatsChanges")}</div>
        <ul className="sheet__changes">
          {lines.map((line) => (
            <li key={line.text} className="sheet__line">
              <span className={`sheet__marker sheet__marker--${line.marker}`} aria-hidden="true">
                {markers[line.marker]}
              </span>
              <span>{line.text}</span>
            </li>
          ))}
        </ul>
        {changes.length > 0 && (
          <button
            type="button"
            className="sheet__toggle linkbutton linkbutton--accent"
            aria-expanded={exact}
            onClick={() => setExact((shown) => !shown)}
          >
            {exact ? t("agentsPage.sheet.hideExact") : t("agentsPage.sheet.showExact")}
          </button>
        )}
        {exact && <ExactChanges changes={changes} />}
        {connecting && <div className="sheet__note">{t("agentsPage.sheet.sessionsNote")}</div>}
      </div>
    </ConfirmDialog>
  );
}

/** Le modifiche esatte, com'erano e come saranno: i comandi eseguiti, i file
 * scritti e la voce di `adapters.json`, ciascuno sotto la sua etichetta. */
export function ExactChanges({ changes }: { changes: Change[] }) {
  const { t } = useTranslation();
  return (
    <dl className="sheet__exact">
      {groupChanges(changes).map((group) => (
        <div key={group.kind} className="sheet__group">
          <dt className="sheet__groupLabel">{t(`agentsPage.sheet.exact.${group.kind}`)}</dt>
          {group.texts.map((text) => (
            <dd key={text} className="sheet__code">
              {text}
            </dd>
          ))}
        </div>
      ))}
    </dl>
  );
}
