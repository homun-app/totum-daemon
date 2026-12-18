// L'errore di un'azione: l'etichetta nella lingua dell'interfaccia e, sotto,
// il dettaglio tecnico del processo. Un rifiuto del pairing ha la sua etichetta
// dal motivo, che è la categoria del rifiuto.

import { useTranslation } from "react-i18next";
import type { CommandError } from "../daemon/types";
import { CloseIcon } from "./Icons";

export function ErrorNotice({
  error,
  onDismiss,
}: {
  error: CommandError;
  onDismiss?: () => void;
}) {
  const { t } = useTranslation();
  const label =
    error.kind === "pairing" && error.reason ? t(`pairing.reason.${error.reason}`) : t(`errors.${error.kind}`);
  return (
    <div className="notice" role="alert">
      <div className="notice__text">
        <div className="notice__title">{label}</div>
        {error.message !== "" && <div className="notice__detail">{error.message}</div>}
      </div>
      {onDismiss !== undefined && (
        <button type="button" className="notice__dismiss" aria-label={t("errors.dismiss")} onClick={onDismiss}>
          <CloseIcon />
        </button>
      )}
    </div>
  );
}
