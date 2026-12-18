// Le icone: la mascotte di Totum e i glifi degli stati. Sono forme, non testi.

export function Mascot({ className }: { className?: string }) {
  return (
    <svg className={className} viewBox="0 0 64 64" aria-hidden="true" focusable="false">
      <path
        d="M32 9c13.5 0 23 9.3 23 22.4C55 45 45.3 55 32 55S9 45 9 31.4C9 18.3 18.5 9 32 9z"
        fill="currentColor"
      />
      <rect className="mascot__eye" x="23" y="23" width="5" height="11" rx="2.5" />
      <rect className="mascot__eye" x="36" y="23" width="5" height="11" rx="2.5" />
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

export function PhoneIcon() {
  return (
    <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true" focusable="false">
      <rect x="6" y="2.5" width="12" height="19" rx="3" />
      <path d="M11 18.5h2" />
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

/** Il glifo delle impostazioni: un ingranaggio. */
export function SettingsIcon() {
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
      <circle cx="12" cy="12" r="3.2" />
      <path d="M10 2.8h4l.6 2.7 2.2 1.3 2.6-.9 2 3.4-2 1.9v2.6l2 1.9-2 3.4-2.6-.9-2.2 1.3-.6 2.7h-4l-.6-2.7-2.2-1.3-2.6.9-2-3.4 2-1.9v-2.6l-2-1.9 2-3.4 2.6.9 2.2-1.3z" />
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

/** Il punto di uno stato: colore e animazione vengono dal modificatore. */
export function StatusDot({ tone }: { tone: "running" | "stopped" | "pending" | "error" | "off" }) {
  return <span className={`dot dot--${tone}`} aria-hidden="true" />;
}
