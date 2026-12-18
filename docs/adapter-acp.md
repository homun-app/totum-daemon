# Adapter ACP generico e profilo Gemini CLI

Stato: primo incremento del 18 dicembre 2026, implementato in
`crates/totum-adapter-acp` come libreria e binario, non ancora abilitato nel
daemon; questo documento descrive ciò che il crate fa oggi. Decisione:
AD-056. Il secondo incremento — gli hook di Gemini CLI per le sessioni del
terminale, AD-057 — è descritto in
[adapter-acp-gemini-hooks.md](adapter-acp-gemini-hooks.md).

## Scopo

Un solo adapter, `totum-adapter-acp`, collega a Totum ogni agente che parla
l'**Agent Client Protocol** (ACP) v1 su stdio. Il primo agente è **Gemini CLI**
(`gemini --acp`); gli altri (Qoder `qodercli --acp`, Cursor `cursor-agent acp`,
opencode `opencode acp`, GitHub Copilot CLI, Cline `cline --acp`, goose) sono
profili successivi dello stesso adapter, ciascuno con la propria prova dal vivo.

L'adapter segue la forma di `totum-adapter-zcode`: processo che parla la
superficie C su stdin/stdout verso il daemon, con un processo figlio (l'agente)
su stdio. Cambia soltanto il protocollo del figlio: JSON-RPC 2.0 ACP invece di
`app-server` di ZCode.

## Fuori perimetro in questo incremento

- Abilitazione nel daemon: nessuna modifica a `administration/adapters.rs`,
  ad `adapters.json`, alla CLI o all'applicazione desktop. Arriva in un passo
  successivo, dopo l'integrazione di DA4b.
- Decisioni da remoto sugli hook degli agenti (`BeforeTool` di Gemini e
  simili): dal secondo incremento (AD-057) le sessioni avviate a mano nel
  terminale sono osservate soltanto come stato, con gli hook di Gemini CLI.
- Lettura della cronologia, dei file, dei diff; avvio di nuovi task
  (`startTask` resta non disponibile, la superficie C non ha l'operazione).
- Autenticazione: l'adapter non invia mai `authenticate`, non legge né passa
  chiavi API. Se l'agente richiede un'autenticazione, il runtime è `degraded`
  con motivo esplicito.
- ACP v2, `fs/*` e `terminal/*` lato client (le capacità del client sono
  dichiarate assenti), MCP server (sempre `mcpServers: []`).
- Dipendenze nuove: i tipi ACP sono scritti a mano con `serde`/`serde_json`.

## Argomenti

Tutti i percorsi sono assoluti, perché l'host avvia l'adapter con l'ambiente
vuoto (come per ZCode).

| Argomento | Obbligatorio | Significato |
|---|---|---|
| `--profile <nome>` | sì | tabella chiusa; oggi soltanto `gemini` |
| `--agent <percorso>` | sì | eseguibile da avviare (per Gemini: `node` o il binario `gemini`) |
| `--agent-arg <valore>` | no, ripetibile | argomenti prima di quelli del profilo (per Gemini con `node`: il percorso di `gemini.js`) |
| `--observe-root <percorso>` | sì | radice osservata: solo sessioni con `cwd` sotto di essa |
| `--home <percorso>` | no | `HOME` del figlio (credenziali OAuth già salvate dall'agente) |
| `--path <valore>` | no | `PATH` del figlio |
| `--decision-timeout-ms <n>` | no | come ZCode: 1 000–300 000, predefinito 300 000 |
| `--hook-socket <percorso>` | no | dal secondo incremento (AD-057), su macOS e Linux: socket locale su cui `totum-gemini-hook` inoltra lo stato delle sessioni del terminale |

Il profilo aggiunge i propri argomenti dopo gli `--agent-arg`: per `gemini`
è `--acp`. Il figlio lavora con la radice osservata come directory corrente e
con l'ambiente ridotto da `env_clear` a soltanto `HOME`, `PATH` e
`NO_COLOR=1`, composto da una funzione a sé per poterlo provare. Uso
scorretto degli argomenti: uscita 2; errori operativi: uscita 1 — fra questi
un agente che non parte, salvo con `--hook-socket`, quando l'adapter resta a
osservare il terminale (AD-057, [Agente ACP
assente](adapter-acp-gemini-hooks.md#agente-acp-assente)).

Il profilo determina anche `ProductId` (`gemini-cli`), `TechnicalSurfaceId`
(`acp`) e l'identificativo del runtime (`gemini-cli.acp`).

## Protocollo verso l'agente (ACP v1)

Trasporto: una riga JSON per messaggio, `"jsonrpc":"2.0"` sempre presente in
uscita e facoltativo in ingresso, lettura con limite per riga di 8 MiB (come
`line.rs` di ZCode). Lo standard error del figlio è scartato.

1. `initialize` con `protocolVersion: 1`, `clientCapabilities: {}` (né `fs`
   né `terminal`), `clientInfo: {name: "totum", version}`. Se la versione
   risposta non è 1, il runtime è dichiarato `unavailable`, l'agente è chiuso
   in ordine e l'adapter esce con 0; se non risponde entro 10 s, la rifiuta
   o risponde con un documento inatteso, l'agente è perso e il runtime è
   `unavailable`. Con `--hook-socket` nessuno di questi esiti chiude
   l'adapter e il runtime è `degraded` (AD-057).
2. Capacità lette da `agentCapabilities`: `sessionCapabilities.list`,
   `sessionCapabilities.resume`, `loadSession`. Nessun metodo viene chiamato
   se la capacità relativa non è dichiarata.
3. **Discovery**: `session/list` con `cwd` = radice osservata e paginazione
   per `nextCursor` (al massimo 16 pagine; progetti e sessioni entro i limiti
   del contratto, 256 e 512). Il filtro per componenti sulla radice si applica
   comunque lato adapter. Il `title` della sessione non viene letto e non
   arriva mai a Totum. Una discovery è risposta entro **1,2 s**, meno dei due
   secondi che l'hub concede: se l'handshake con l'agente o le pagine non
   sono pronti, l'adapter risponde subito con l'elenco di riserva — l'ultimo
   elenco completato, altrimenti le sessioni lette finora, altrimenti nulla —
   e l'elenco continua in background per al massimo 5 s. Se poi è completo e
   diverso da quello già risposto, l'hub riceve un `discoveryHint` con le
   sessioni elencate (al massimo 256); se non arriva nemmeno entro quei 5 s
   l'elenco è abbandonato e una discovery successiva riparte da capo. A
   agente perso la discovery risponde subito con le ultime sessioni note e
   il runtime `unavailable`.
   - Senza `sessionCapabilities.list` `session/list` non viene mai chiamato e
     la discovery è vuota. `discoverSessions` sparisce dalle capacità
     dichiarate del runtime — a livello di runtime il contratto non ha
     capacità assenti con motivo — e il motivo viaggia nel messaggio
     `health`: stato `healthy`, dettaglio «the agent does not advertise
     session/list: discovery stays empty until the agent supports it».
      Con `--hook-socket` (AD-057) la discovery non è più vuota — dichiara le
      sessioni osservate dal terminale — e il dettaglio lo dice: «…discovery
      holds only the sessions observed from the terminal…».
4. **Attach**: `session/resume` se dichiarato (nessuna replica); altrimenti
   `session/load` se `loadSession` è vero, ignorando gli aggiornamenti
   replicati fino alla risposta; altrimenti l'attach è rifiutato e la
   sessione resta `unknown`. Se l'agente risponde con un errore, la sessione
   resta `unknown` con le operazioni assenti finché un nuovo attach non
   ritenta il collegamento.
5. **Stato** da `session/update`:
   - `tool_call`/`tool_call_update` con stato `pending`/`in_progress` e
     `agent_message_chunk`/`agent_thought_chunk`/`plan` → `working`;
   - risposta a `session/prompt`: `end_turn` → `input` (in attesa di un nuovo
     prompt), `cancelled` → `paused`, `refusal`/`max_tokens`/
     `max_turn_requests` → `completed`; errore JSON-RPC → `error`;
   - `session/request_permission` pendente → `approval`;
   - sessione appena collegata all'agente da `session/resume` o `session/load`
     e senza un turno in corso → `input`, come dopo `end_turn`, perché in ACP
     la sessione attende un prompt: l'adapter alza subito una richiesta
     `input`;
   - in ogni altro caso in cui l'adapter non può stabilirlo — sessione non
     collegata all'agente, agente perso, turno chiuso con un motivo ignoto,
     prompt senza segni entro la scadenza — `unknown` (AD-027).
   Nessun contenuto dei messaggi, dei pensieri, dei piani o degli strumenti
   arriva a Totum.
6. **Approvazioni**: `session/request_permission` (richiesta dal figlio) →
   `RequestRaised` di tipo `approval`. Chi approva deve capire cosa approva,
   come con gli adapter di ZCode e Claude Code: la descrizione è il titolo
   neutro della categoria di `toolCall.kind`, poi `: ` e il `toolCall.title`
   dell'agente neutralizzato — i caratteri ingannevoli, di controllo e
   bidirezionali, nell'unione degli insiemi di ZCode e di Claude Code (U+061C
   compreso), diventano spazi e gli spazi bianchi si comprimono in uno —,
   il tutto entro 256 caratteri — oltre, restano i primi 190, `…` e gli
   ultimi 65, come nell'adapter di Claude Code, così la fine di un comando
   lungo resta leggibile — (per esempio «Esecuzione di un comando o
   di codice: shell: rm -rf /tmp/build»); se `title` manca, è vuoto o resta
   vuoto dopo la neutralizzazione, la descrizione è il solo titolo neutro. Il
   `title` è l'unico testo dell'agente che arriva a Totum: `rawInput`,
   `content` e `locations` non vengono letti. L'impronta è SHA-256 dei campi
   canonici del `toolCall` ricevuto come in `action.rs` di ZCode, quindi
   lega la decisione anche a ciò che non si mostra. Classe di rischio:
   `execute`, `delete`, `move`, `edit`, `fetch` → `high`; il resto → assente
   (la policy dell'hub decide, AD-019). Una richiesta illeggibile, o per una
   sessione fuori dalla radice osservata, riceve subito `cancelled`.
   - `approve` → `{"outcome":{"outcome":"selected","optionId":X}}` con X la
     prima opzione `allow_once`; se manca, rifiuto dell'operazione con motivo
     (mai `allow_always`).
   - `reject` → prima opzione `reject_once`; se manca, `cancelled`.
   - scadenza (`--decision-timeout-ms`) → `reject_once` (o `cancelled`) e
     `RequestResolved` con `outcomeUnknown`.
   - `stop` con richieste pendenti → `cancelled` per ciascuna, poi
     `session/cancel`.
7. **Reply**: con la sessione in `input` — dopo `end_turn` o appena
   collegata — l'adapter alza una richiesta `input`; `reply` invia
   `session/prompt` con un solo blocco `{"type":"text","text":...}`. Testo
   vuoto o oltre il limite del contratto (4 096 caratteri): operazione
   rifiutata. L'esito dell'operazione è sempre `outcomeUnknown` con motivo
   `runtimeUnobservable` — `connectionLost` se la scrittura verso l'agente
   fallisce — perché ACP non ha una ricevuta d'accettazione di un prompt. La
   richiesta di input si chiude `applied` al primo aggiornamento del turno
   oppure alla risposta del prompt; `outcomeUnknown` se il prompt è stato
   respinto con un errore o non ha dato segni entro
   `--decision-timeout-ms` (e in quel caso la sessione passa a `unknown`).
   Una richiesta di input scaduta senza risposta è alzata di nuovo.
8. **Stop**: prima `cancelled` ai permessi ancora aperti, poi
   `session/cancel` (notifica). Con un turno in corso l'esito si osserva
   quando `session/prompt` risponde, entro 1,2 s: `cancelled` → `succeeded`;
   il turno finito in un altro modo → `failed`; nessuna risposta →
   `outcomeUnknown` con motivo `noAcknowledgement`. Con la sessione ferma
   non c'è nulla da osservare: la notifica parte lo stesso e l'esito è subito
   `outcomeUnknown` (`runtimeUnobservable`), senza attendere la scadenza.
9. Richieste del figlio non supportate (`fs/*`, `terminal/*`, altre):
   risposta JSON-RPC `-32601` method not found. Notifiche sconosciute:
   ignorate. Messaggi malformati o righe oltre il limite: runtime `degraded`,
   nessun panic.
10. Chiusura del figlio: runtime `unavailable`, richieste aperte chiuse come
    in ZCode, uscita ordinata alla chiusura della superficie C. Con
    `--hook-socket` il runtime è `degraded` e restano dichiarate le sole
    sessioni osservate dal terminale (AD-057).

## Capacità

Adapter: `discoverSessions` (solo con `list`), `readStatus`,
`receiveApproval`, `decideApproval`, `receiveInput`, `reply`, `stop`.
Non disponibili, con motivo: `readTimeline`, `readFiles`, `readDiff`,
`startTask`, `pause`, `resume`, `retry` (`notImplemented`).

Una sessione che l'adapter sa collegare all'agente dichiara `readStatus`,
`receiveApproval`, `decideApproval`, `receiveInput`, `reply` e `stop`. Una
sessione che non sa collegare — l'agente non annuncia né `session/resume` né
`session/load` (`runtimeVersionUnsupported`), oppure ha rifiutato il
collegamento (`sessionNotPrepared`) — resta in modalità `observed` con la
sola `readStatus` e le cinque operazioni assenti.

## Limiti dichiarati

- **Gemini CLI, oggi**, risponde a `initialize` annunciando soltanto
  `loadSession` e `sessionCapabilities.close`: né `session/list` né
  `session/resume`. Con il profilo `gemini` la discovery è dunque vuota —
  salvo, con `--hook-socket`, le sessioni osservate dal terminale (AD-057) —,
  `discoverSessions` è assente dalle capacità del runtime e il motivo sta nel
  messaggio `health`; il collegamento passerebbe da `session/load`, ma senza
  `session/list` non c'è una sessione da collegare. Totum dichiara questo
  stato invece di mostrare sessioni che non può vedere, e non cambia finché
  l'agente non annuncia `session/list`. `sessionCapabilities.close` non viene
  usato: l'adapter non chiama `session/close`. A verificarlo è la prova dal
  vivo contro l'agente reale.
- L'esito di `reply` è sempre `outcomeUnknown` e `stop` riesce soltanto su un
  `cancelled` osservato entro 1,2 s, come descritto sopra.
- Il `title` della chiamata di strumento lo scrive l'agente, non Totum: la
  neutralizzazione toglie ciò che può ingannare la lettura — controlli,
  caratteri bidirezionali, spazi — non ciò che l'agente ha scelto di scrivere.
  Per questo la descrizione apre con la categoria e la classe di rischio
  nasce da `kind`, non dal titolo.
- L'adapter non riavvia l'agente: se il figlio termina, il runtime resta
  `unavailable` — `degraded` con `--hook-socket`, quando continuano le
  sessioni osservate dal terminale — finché l'hub non riavvia l'adapter.

## Prove

- Unitarie su argomenti, ambiente del figlio, identificativi, tipi ACP,
  mappatura degli stati, descrizione dell'azione — titolo normale, assente,
  vuoto, con caratteri ingannevoli o di controllo, lungo, con la coda che
  mostra come finisce il comando —, impronta dell'azione e scelta
  dell'opzione di permesso.
- Integrazione in `crates/totum-adapter-acp/tests/acp_flow.rs`, diciotto
  prove, con un agente ACP finto (`src/bin/fake_agent.rs`, binario
  `totum-acp-fake-agent`, soltanto di prova e documentato come tale) guidato
  dagli argomenti e dal nome della sessione: handshake; discovery con
  paginazione e filtro della radice; agente lento, che riceve l'elenco di
  riserva entro 1,2 s e poi l'avviso; agente senza `session/list`; attach con
  `resume` e con `load` (replica ignorata); agente che non sa collegare e
  sessione rifiutata; permesso approvato, rifiutato e scaduto, opzione
  `allow_once` assente, descrizione letta dal titolo normale, assente,
  ingannevole e lungo; `reply`, risposta invalida e input scaduto; `stop` con
  permesso pendente, su sessione ferma e senza risposta; turno fallito;
  metodo `fs/read_text_file` rifiutato con `-32601` e riga malformata;
  autenticazione richiesta; figlio che termina; versione di protocollo
  diversa; errori d'uso. I titoli delle sessioni, i messaggi, i comandi, il
  contenuto e le posizioni delle chiamate portano una parola riconoscibile
  che non deve mai comparire verso l'hub. Nessuna rete, nessun agente reale.
- Prova dal vivo `tests/live.rs` `#[ignore]`, come ZCode: Gemini CLI reale in
  una radice temporanea, eseguita a mano dal proprietario; con un agente che
  non annuncia `session/list` termina alla discovery vuota.
- Il test del perimetro in `crates/totum-daemon/tests/dependency_perimeter.rs`
  ammette il nuovo crate con `totum_contract`, `serde`, `serde_json`, `sha2`.
