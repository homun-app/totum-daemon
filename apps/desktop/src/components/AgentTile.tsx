// La piastrella di un agente: la sua iniziale su un colore stabile per agente,
// come nella bozza. È una forma, non un testo da tradurre.

import type { AgentId } from "../agents/types";

const INITIAL: Record<AgentId, string> = { "claude-code": "C", zcode: "Z" };

export function AgentTile({ id, className }: { id: AgentId; className?: string }) {
  return (
    <span
      className={className === undefined ? "agentTile" : `agentTile ${className}`}
      data-agent={id}
      aria-hidden="true"
    >
      {INITIAL[id]}
    </span>
  );
}
