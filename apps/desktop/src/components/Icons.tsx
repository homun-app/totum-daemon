// Le icone: la mascotte di Totum e i glifi degli stati. Sono forme, non testi.

/** L'espressione della mascotte: neutra, contenta — l'associazione riuscita —
 * o con gli occhi chiusi, quando il daemon è fermo. */
export type Mood = "neutral" | "happy" | "off";

export function Mascot({ className, mood = "neutral" }: { className?: string; mood?: Mood }) {
  return (
    <svg className={className} viewBox="0 0 64 64" aria-hidden="true" focusable="false">
      <path
        d="M32 9c13.5 0 23 9.3 23 22.4C55 45 45.3 55 32 55S9 45 9 31.4C9 18.3 18.5 9 32 9z"
        fill="currentColor"
      />
      {mood === "happy" ? (
        <g className="mascot__smile">
          <path d="M21 31q4 4 8 0" />
          <path d="M35 31q4 4 8 0" />
        </g>
      ) : mood === "off" ? (
        <>
          <rect className="mascot__eye" x="23" y="28" width="5" height="3" rx="1.5" />
          <rect className="mascot__eye" x="36" y="28" width="5" height="3" rx="1.5" />
        </>
      ) : (
        <>
          <rect className="mascot__eye" x="23" y="23" width="5" height="11" rx="2.5" />
          <rect className="mascot__eye" x="36" y="23" width="5" height="11" rx="2.5" />
        </>
      )}
    </svg>
  );
}

export function WarningIcon() {
  return (
    <svg className="icon icon--warning" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <path d="M5 0.5L9.5 9H0.5z" fill="currentColor" />
    </svg>
  );
}

export function QuestionIcon() {
  return (
    <svg className="icon icon--small" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <circle cx="5" cy="5" r="3.6" fill="none" stroke="currentColor" strokeWidth="1.8" />
    </svg>
  );
}

export function ErrorIcon() {
  return (
    <svg className="icon icon--small" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <rect x="1" y="1" width="8" height="8" rx="1.5" fill="currentColor" />
    </svg>
  );
}

/** Il guasto in evidenza: il quadrato rosso con la croce, come nella bozza. */
export function ErrorBadgeIcon() {
  return (
    <svg className="icon icon--badge" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <rect x="1" y="1" width="8" height="8" rx="1.5" fill="currentColor" />
      <path d="M3.5 3.5l3 3M6.5 3.5l-3 3" stroke="var(--color-background)" strokeWidth="1.3" />
    </svg>
  );
}

export function PhoneIcon() {
  return (
    <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true" focusable="false">
      <rect x="6" y="2.5" width="12" height="19" rx="3" />
      <path d="M11 18.5h2" />
    </svg>
  );
}

/** Un telefono che si toglie: il telefono con la croce. */
export function PhoneOffIcon() {
  return (
    <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true" focusable="false">
      <rect x="6" y="2.5" width="12" height="19" rx="3" />
      <path d="M9.5 9.5l5 5M14.5 9.5l-5 5" />
    </svg>
  );
}

export function ConnectionsIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="6" cy="12" r="3" />
      <circle cx="18" cy="6" r="3" />
      <circle cx="18" cy="18" r="3" />
      <path d="M8.7 10.7l6.6-3.4M8.7 13.3l6.6 3.4" />
    </svg>
  );
}

/** Il glifo degli agenti: un terminale con il prompt. */
export function AgentsIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <rect x="3" y="4" width="18" height="14" rx="2" />
      <path d="M7 9l3 2.5L7 14M12 14h5" />
    </svg>
  );
}

/** Il glifo delle impostazioni: l'ingranaggio a otto raggi della bozza. */
export function SettingsIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <circle cx="12" cy="12" r="3" />
      <path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1" />
    </svg>
  );
}

/** Il glifo del pairing: i tre quadrati di un QR. */
export function QrIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <rect x="3" y="3" width="7" height="7" rx="1" />
      <rect x="14" y="3" width="7" height="7" rx="1" />
      <rect x="3" y="14" width="7" height="7" rx="1" />
      <path d="M14 14h3v3M21 14v.01M14 21h7v-4" />
    </svg>
  );
}

/** Il cerchio tratteggiato di ciò che non c'è: il codice scaduto, il canale spento. */
export function DashedCircleIcon({ className = "icon" }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <circle cx="5" cy="5" r="3.6" fill="none" stroke="currentColor" strokeWidth="1.4" strokeDasharray="2 1.6" />
    </svg>
  );
}

export function CloseIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M6 6l12 12M18 6L6 18" />
    </svg>
  );
}

/** Il segno di ciò che è fatto. `weight` è lo spessore del tratto: più
 * sottile dove il segno è più grande, come nei controlli della diagnostica. */
export function CheckIcon({ weight = 1.8 }: { weight?: 1.6 | 1.8 }) {
  return (
    <svg className="icon icon--check" viewBox="0 0 10 10" aria-hidden="true" focusable="false">
      <path
        d="M1.5 5.2l2.3 2.3L8.6 2.6"
        fill="none"
        stroke="currentColor"
        strokeWidth={weight}
        strokeLinecap="round"
      />
    </svg>
  );
}

/** Il glifo delle notifiche: una campana. */
export function BellIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
      <path d="M10.3 21a1.9 1.9 0 0 0 3.4 0" />
    </svg>
  );
}

/** Il glifo dell'avvio: l'interruttore di accensione. */
export function PowerIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M12 2v10M18.4 6.6a9 9 0 1 1-12.8 0" />
    </svg>
  );
}

/** Il glifo del daemon: il battito di ciò che è in esecuzione. */
export function PulseIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M3 12h4l3-7 4 14 3-7h4" />
    </svg>
  );
}

/** Il glifo dell'aggiornamento pronto: una freccia che scende su una riga. */
export function DownloadIcon() {
  return (
    <svg
      className="icon icon--small"
      viewBox="0 0 14 14"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M7 1.5v7.5M3.5 6l3.5 3.5L10.5 6M2 12.5h10" />
    </svg>
  );
}

/** Il glifo delle novità: la stella a quattro punte della bozza. */
export function SparkleIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M12 3l2.4 5.6L20 11l-5.6 2.4L12 19l-2.4-5.6L4 11l5.6-2.4z" />
    </svg>
  );
}

/** Il punto di uno stato: colore e animazione vengono dal modificatore. */
export function StatusDot({ tone }: { tone: "running" | "stopped" | "pending" | "error" | "off" }) {
  return <span className={`dot dot--${tone}`} aria-hidden="true" />;
}

/** Il glifo dei progetti: una cartella. */
export function FolderIcon() {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M3 7a2 2 0 0 1 2-2h4.2l2.3 2.6H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    </svg>
  );
}
