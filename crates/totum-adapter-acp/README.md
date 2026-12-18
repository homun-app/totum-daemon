# Adapter ACP (profilo Gemini CLI)

Adapter di Totum per ogni agente che parla l'**Agent Client Protocol** (ACP)
v1 su stdio. Il primo profilo è **Gemini CLI** (`gemini --acp`); gli altri
agenti ACP — Qoder, Cursor, opencode, GitHub Copilot CLI, Cline, goose — sono
profili successivi dello stesso adapter, ciascuno con la propria prova dal
vivo.

- **Runtime**: l'agente avviato come figlio con gli argomenti del profilo
  (per Gemini CLI si aggiunge `--acp`) e con l'ambiente ridotto a `HOME`,
  `PATH` e `NO_COLOR=1`.
- **Discovery**: `session/list` sulla radice osservata, con paginazione; il
  filtro per componenti sulla radice si applica comunque lato adapter e il
  titolo di una sessione non viene letto, né inviato a Totum.
- **Collegamento**: `session/resume` se l'agente lo annuncia, altrimenti
  `session/load` ignorando la storia replicata, altrimenti l'attach è
  rifiutato e la sessione dichiara le operazioni assenti con il motivo.
- **Stati**: dall'attività dell'agente (`working`), dal permesso pendente
  (`approval`), da come finisce il turno (`input`, `paused`, `completed`,
  `error`) o `unknown` quando l'adapter non può stabilirlo (AD-027).
- **Letture**: stato della sessione e richieste di permesso. Nessun contenuto
  di messaggi, pensieri, piani o strumenti arriva a Totum: l'unico testo
  dell'agente che arriva è il `title` della chiamata di strumento,
  neutralizzato, nella descrizione di una richiesta di permesso.
- **Mutazioni**: `approve`/`reject` sui permessi, con le sole opzioni
  `allow_once` e `reject_once` (mai `allow_always`); `reply` con un prompt di
  testo; `stop` con `session/cancel`.
- **Test**: prove unitarie e d'integrazione con un agente ACP finto
  (`totum-acp-fake-agent`, soltanto di prova, mai avviato dal daemon); la
  prova dal vivo contro Gemini CLI è ignorata e la esegue a mano il
  proprietario.

Il processo parla la superficie C su stdin/stdout. In questo passo non è
ancora abilitato nel daemon: `adapters.json`, la CLI e l'applicazione desktop
arrivano con un passo successivo.

## Argomenti

Tutti i percorsi sono assoluti, perché l'host avvia l'adapter con l'ambiente
vuoto.

| Argomento | Obbligatorio | Significato |
|---|---|---|
| `--profile <nome>` | sì | tabella chiusa; oggi soltanto `gemini` |
| `--agent <percorso>` | sì | eseguibile dell'agente (`node` oppure il binario `gemini`) |
| `--agent-arg <valore>` | no, ripetibile | argomenti prima di quelli del profilo (per `node`: il percorso di `gemini.js`) |
| `--observe-root <percorso>` | sì | radice osservata: solo sessioni con `cwd` sotto di essa |
| `--home <percorso>` | no | `HOME` del figlio, dove l'agente ha già salvato le credenziali |
| `--path <valore>` | no | `PATH` del figlio |
| `--decision-timeout-ms <n>` | no | da 1 000 a 300 000, predefinito 300 000 |

Uso scorretto: uscita 2. Errori operativi: uscita 1. Se l'agente risponde a
`initialize` con una versione di protocollo diversa da 1, il runtime è
dichiarato `unavailable`, l'agente è chiuso in ordine e l'adapter esce con 0.

## Ciò che l'adapter non fa

- Non invia mai `authenticate`, non legge né passa chiavi API: se l'agente
  risponde `-32000`, il runtime è `degraded` con il motivo dichiarato.
- Non dichiara capacità `fs` né `terminal`: le richieste `fs/*` e `terminal/*`
  dell'agente ricevono `-32601`.
- Non collega server MCP (`mcpServers` è sempre `[]`), non avvia sessioni
  (`startTask` non è disponibile) e non legge cronologia, file o diff.

## Limiti dichiarati

- L'esito di `reply` è sempre `outcomeUnknown`: ACP non ha una ricevuta
  d'accettazione di un prompt. La richiesta si chiude `applied` al primo
  aggiornamento del turno, oppure alla risposta del prompt.
- `stop` riesce soltanto se `session/prompt` risponde `cancelled` entro il
  budget dell'operazione; altrimenti l'esito è incerto.
- Una riga dell'agente che non si legge, o che supera il limite, degrada il
  runtime fino alla discovery che lo riporta; poi torna disponibile.
- L'adapter non riavvia l'agente: se il figlio termina, il runtime resta
  `unavailable` finché l'hub non riavvia l'adapter.
