// Specchio dei tipi serializzabili del processo Rust (`src-tauri/src/agents`):
// la stessa forma in camelCase, tenuta a mano allineata.

/** Gli agenti che Totum sa collegare: il nome è quello della voce in
 * `adapters.json` e dell'adapter nel riepilogo dell'hub. */
export type AgentId = "claude-code" | "zcode";

/** Su questo sistema l'agente ha il suo adapter, oppure no. */
export type AgentSupport = "supported" | "notOnWindows" | "notOnSystem";

/** Che cosa è una modifica esatta: un comando eseguito, un file scritto, una
 * voce aggiunta a `adapters.json` o una tolta. */
export type ChangeKind = "command" | "file" | "adapter" | "removal";

/** Una modifica esatta, com'è: il comando, il percorso o la voce. */
export type Change = { kind: ChangeKind; text: string };

/** La riga di un agente: dove è lo strumento, se questa build può collegarlo
 * e che cosa cambierebbe. */
export type AgentRow = {
  id: AgentId;
  support: AgentSupport;
  available: boolean;
  /** Dove è lo strumento, se è sul computer. */
  found: string | null;
  /** La voce è in `adapters.json`. */
  configured: boolean;
  /** Che cosa cambia collegandolo, nell'ordine in cui avviene. */
  connect: Change[];
  /** Che cosa cambia scollegandolo; vuoto se non è collegato. */
  disconnect: Change[];
  /** La copia dell'hook di Claude Code nel marketplace locale (DA7d):
   * `null` per chi non ha hook e per Claude Code non collegato. */
  hook: Hook | null;
};

/** Com'è la copia dell'hook: di questa versione, o di un'altra — quella che
 * l'ha composta, se il documento la ricorda — da ricollegare. */
export type Hook = { state: "current" } | { state: "stale"; version: string | null };

export type AgentsView = { agents: AgentRow[] };

/** Il passo di un collegamento o di uno scollegamento che non è riuscito. */
export type AgentStep = "marketplace" | "plugin" | "adapter" | "restart";
