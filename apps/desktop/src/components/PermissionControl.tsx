// Il permesso delle notifiche in una riga (DA5, DA7e), nei suoi quattro stati:
// «Allow…» finché il sistema non ha una risposta dell'utente — anche prima
// che il processo lo abbia detto —, «Allowed» concesso, «Turned off in System
// Settings» con «Open System Settings» negato, e «Available in the installed
// app» fuori dall'applicazione installata, dove non si può sapere né chiedere.
// Lo mostrano il secondo passo del benvenuto e Settings → Notifications, con
// gli stessi testi (`notificationPermission.*`, come `autostart.*` per la riga
// dell'avvio al login) e ciascuno con le proprie classi: `state` è quella
// dell'elemento che dice lo stato, e `done` e `off` le sue varianti.

import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { NotificationPermission } from "../notifications/types";
import { CheckIcon } from "./Icons";

export type PermissionControlProps = {
  permission: NotificationPermission | null;
  /** Un'azione è in corso: i pulsanti attendono. */
  busy: boolean;
  onAllow: () => void;
  onOpenSettings: () => void;
  classes: { state: string; done: string; off: string };
};

export function PermissionControl({
  permission,
  busy,
  onAllow,
  onOpenSettings,
  classes,
}: PermissionControlProps) {
  const { t } = useTranslation();
  const state = (tone: "done" | "off", children: ReactNode) => (
    <span
      className={`${classes.state} ${tone === "done" ? classes.done : classes.off}`}
      role="status"
    >
      {children}
    </span>
  );
  if (permission === "authorized") {
    return state(
      "done",
      <>
        <CheckIcon />
        {t("notificationPermission.allowed")}
      </>,
    );
  }
  if (permission === "denied") {
    return state(
      "off",
      <>
        {t("notificationPermission.denied")}
        <button type="button" className="linkbutton" disabled={busy} onClick={onOpenSettings}>
          {t("notificationPermission.openSettings")}
        </button>
      </>,
    );
  }
  if (permission === "unavailable") {
    return state("off", t("notificationPermission.unavailable"));
  }
  return (
    <button
      type="button"
      className="button button--small button--primary"
      disabled={busy}
      onClick={onAllow}
    >
      {t("notificationPermission.allow")}
    </button>
  );
}
