// Il foglio di conferma di un agente (DA4b): cosa cambia, «Show the exact
// changes» con i comandi e i percorsi, e la nota sulle sessioni già aperte.
// Scollegare chiede conferma con le righe inverse.
//
// Ha due forme, con lo stesso contenuto. Nella pagina Agents è un pannello
// accanto all'elenco (`AgentPanel`), come nella bozza: non copre nulla, la
// pagina resta attiva, `Escape` lo chiude e chi lo ha aperto da tastiera ci
// ritrova il focus alla chiusura. Nella pagina «What's new» — dove la bozza non
// lo mostra e le schede non gli lasciano posto accanto — resta il dialogo
// modale (`AgentDialog`): la finestra sotto è `inert` e il focus entra su
// «Cancel», largo e con le due azioni eguali come il foglio della bozza.

import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import type { AgentRow, Change } from "../agents/types";
import { groupChanges, type AgentAction } from "../agents/format";
import { ConfirmDialog } from "./ConfirmDialog";
import { AgentTile } from "./AgentTile";

export type AgentSheetProps = {
  row: AgentRow;
  action: AgentAction;
  /** Il daemon è in esecuzione: la modifica lo riavvia. */
  running: boolean;
  /** Collegamento o scollegamento in corso: i pulsanti attendono. */
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

/** Ciò che il foglio dice, per l'agente e l'azione dati. */
function sheet(row: AgentRow, action: AgentAction, running: boolean, busy: boolean, t: TFunction) {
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

  const confirm = connecting
    ? busy
      ? t("agentsPage.sheet.connecting")
      : t("agentsPage.sheet.connect")
    : busy
      ? t("agentsPage.sheet.disconnecting")
      : t("agentsPage.disconnect");
  const className = connecting ? "button--primary" : "button--danger-fill";
  return {
    connecting,
    title: connecting
      ? t("agentsPage.sheet.connectTitle", { name })
      : t("agentsPage.sheet.disconnectTitle", { name }),
    intro: connecting
      ? t(`agentsPage.sheet.connectIntro.${row.id}`)
      : t(`agentsPage.sheet.disconnectIntro.${row.id}`),
    lines,
    changes: connecting ? row.connect : row.disconnect,
    confirm,
    className,
  };
}

/** Il dialogo modale, per la pagina «What's new». */
export function AgentDialog({ row, action, running, busy, onConfirm, onCancel }: AgentSheetProps) {
  const { t } = useTranslation();
  const said = sheet(row, action, running, busy, t);
  return (
    <ConfirmDialog
      sheet
      split
      danger={!said.connecting}
      dangerFill={!said.connecting}
      busy={busy}
      confirmLabel={said.confirm}
      title={
        <span className="sheet__title">
          <AgentTile id={row.id} />
          {said.title}
        </span>
      }
      body={said.intro}
      onConfirm={onConfirm}
      onCancel={onCancel}
    >
      <div className="sheet">
        <SheetContent lines={said.lines} changes={said.changes} connecting={said.connecting} />
      </div>
    </ConfirmDialog>
  );
}

/** Il pannello accanto all'elenco, per la pagina Agents: non è modale. */
export function AgentPanel({ row, action, running, busy, onConfirm, onCancel }: AgentSheetProps) {
  const { t } = useTranslation();
  const id = useId();
  const cancel = useRef<HTMLButtonElement>(null);
  const said = sheet(row, action, running, busy, t);

  // Il focus entra sull'azione sicura: chi apre il pannello da tastiera lo
  // trova subito, e `Escape` — che qui dentro chiude — funziona da subito.
  useEffect(() => {
    cancel.current?.focus();
  }, []);

  return (
    <aside
      className="sheetPanel"
      role="region"
      aria-labelledby={`${id}-title`}
      onKeyDown={(event: KeyboardEvent<HTMLElement>) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          onCancel();
        }
      }}
    >
      <h2 className="dialog__title" id={`${id}-title`}>
        <span className="sheet__title">
          <AgentTile id={row.id} />
          {said.title}
        </span>
      </h2>
      <p className="dialog__body sheetPanel__body">{said.intro}</p>
      <SheetContent lines={said.lines} changes={said.changes} connecting={said.connecting} />
      <div className="sheetPanel__actions">
        <button type="button" className="button" ref={cancel} disabled={busy} onClick={onCancel}>
          {t("common.cancel")}
        </button>
        <button
          type="button"
          className={`button ${said.className}`}
          disabled={busy}
          onClick={onConfirm}
        >
          {said.confirm}
        </button>
      </div>
    </aside>
  );
}

/** Cosa cambia, «Show the exact changes» e la nota sulle sessioni: la parte
   che il dialogo e il pannello hanno in comune. */
function SheetContent({
  lines,
  changes,
  connecting,
}: {
  lines: { marker: "add" | "remove" | "daemon"; text: string }[];
  changes: Change[];
  connecting: boolean;
}) {
  const { t } = useTranslation();
  const [exact, setExact] = useState(false);
  const markers = { add: "+", remove: "−", daemon: "↺" } as const;
  return (
    <>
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
    </>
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
