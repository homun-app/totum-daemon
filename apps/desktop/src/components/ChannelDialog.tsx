// La conferma di un cambio dell'ascolto del canale (DA4). Accendere espone
// l'ascolto sulla rete locale e spegnere stacca i telefoni: lo si chiede
// prima. Se il daemon è in esecuzione si riavvia e i telefoni si ricollegano
// da soli; se è fermo la modifica vale dal prossimo avvio.

import { useTranslation } from "react-i18next";

import { ConfirmDialog } from "./ConfirmDialog";

export type ChannelDialogProps = {
  /** L'ascolto sta per essere acceso o spento. */
  enabled: boolean;
  /** Il daemon è in esecuzione: la modifica lo riavvia. */
  running: boolean;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
};

export function ChannelDialog({ enabled, running, busy, onConfirm, onCancel }: ChannelDialogProps) {
  const { t } = useTranslation();
  const turn = enabled ? "TurnOn" : "TurnOff";
  return (
    <ConfirmDialog
      title={t(`settings.channel.confirm${turn}.title`)}
      body={
        <>
          {t(`settings.channel.confirm${turn}.body`)}
          <br />
          {running ? t("settings.channel.confirmRestart") : t("settings.channel.confirmNextStart")}
        </>
      }
      confirmLabel={t(`settings.channel.${enabled ? "turnOn" : "turnOff"}`)}
      busy={busy}
      onConfirm={onConfirm}
      onCancel={onCancel}
    />
  );
}
