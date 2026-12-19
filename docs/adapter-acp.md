# Adapter ACP generico e profilo Gemini CLI

Stato: primo incremento del 18 dicembre 2026, implementato in
`crates/totum-adapter-acp` come libreria e binario; questo documento descrive
ciò che il crate fa oggi. Decisione: AD-056. Il secondo incremento — gli hook
di Gemini CLI per le sessioni del terminale, AD-057 — è descritto in
[adapter-acp-gemini-hooks.md](adapter-acp-gemini-hooks.md). Il terzo, del 19
dicembre 2026, è N4 di [new-session.md](new-session.md) (AD-059): l'operazione
`sessionStart`, l'abilitazione dell'adapter nella tabella chiusa di
`adapters.json` e la capacità `startTask` del runtime.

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

- Abilitazione nel daemon: dal N4 (AD-059) `gemini-cli` è ammesso nella
  tabella chiusa di `administration::adapters` — prodotto `gemini-cli`,
  superficie `acp` — e `totum agents enable gemini-cli --program … --arg …
  --confirm` lo scrive in `adapters.json`; il daemon residente lo avvia con
  gli argomenti della voce. L'applicazione desktop lo collega in un passo
  successivo.
- Decisioni da remoto sugli hook degli agenti (`BeforeTool` di Gemini e
  simili): dal secondo incremento (AD-057) le sessioni avviate a mano nel
  terminale sono osservate soltanto come stato, con gli hook di Gemini CLI.
- Lettura della cronologia, dei file, dei diff. L'avvio di nuovi task è
  arrivato col N4 (`sessionStart`): vedi «Avvio di una sessione».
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
   ritenta il collegamento. Una sessione nata da un avvio (N4) non si carica
   né si riprende: l'ha creata `session/new` ed è già collegata.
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

## Avvio di una sessione (N4, AD-059)

L'operazione `sessionStart { operationId, projectId, cwd, prompt,
expiresAtUnixMs? }` arriva dall'hub, che ha già verificato grant, progetto
dell'elenco e conferma. Specifica e decisioni in
[new-session.md](new-session.md).

- **Accettazione.** Entro i due secondi che l'host concede, l'adapter risponde
  `operationRejected` — senza creare nulla — oppure `operationAccepted`, in
  quest'ordine: `requestExpired` se l'operazione è scaduta,
  `targetUnavailable` se l'agente non è pronto a creare sessioni (`initialize`
  non risposto, figlio perso, autenticazione richiesta),
  `invalidPayload` se `cwd` non sta sotto la radice osservata o il prompt è
  fuori limite (non vuoto, al più 4 096 caratteri: la regola di `reply`). Il
  dettaglio è fisso e non nomina mai il percorso. Un `sessionStart` che il
  contratto rifiuta in decodifica — per esempio col prompt oltre il limite —
  riceve lo stesso rifiuto esplicito, invece della caduta del canale.
- **Creazione.** `session/new` con il `cwd` ricevuto e `mcpServers: []`,
  entro dieci secondi. Una risposta d'errore — per esempio `auth_required` —
  è `failed` senza sessione, e un agente che chiede l'autenticazione rende il
  runtime `degraded`; un documento che non nomina una sessione rappresentabile
  — identificativo vuoto, oltre il limite o già noto — è `failed` con un
  difetto di protocollo. Nessuna risposta è `outcomeUnknown` con
  `noAcknowledgement`, il figlio perso `outcomeUnknown` con `connectionLost`,
  sempre senza sessione: una risposta tardiva non crea nulla.
- **Sessione.** La voce nasce già collegata all'agente, in modalità `managed`
  — il primo uso di quel valore — col `projectId` dell'operazione al posto di
  quello ricavato dal percorso, in stato `unknown` e senza etichetta di
  progetto: quella che il telefono vede viene dall'elenco locale (N3). Un
  `discoveryHint` la rende visibile subito e ogni discovery successiva la
  dichiara, finché vive il figlio, anche quando l'agente non annuncia
  `session/list` — come Gemini CLI oggi —; se poi l'agente la elenca, resta
  con la directory dell'operazione.
- **Primo prompt ed esito.** `session/prompt` con un solo blocco di testo.
  Entro dieci secondi il primo `session/update` del turno — di attività o no
  —, una richiesta di permesso o la risposta del prompt sono `started`, col
  descrittore della sessione nello stato corrente; un errore JSON-RPC al
  prompt è `failed`, con la sessione in `error`; nessun segno è
  `outcomeUnknown` con `runtimeUnobservable`, perché ACP non ha una ricevuta
  d'accettazione di un prompt, con la sessione in `unknown` — e il turno può
  anche andare avanti. Una scrittura fallita è `failed`, con la sessione in
  `error`; il figlio perso durante il turno è `outcomeUnknown` con
  `connectionLost`, con la sessione dichiarata in `unknown`.
- **Prima dell'`attach`.** L'adapter non invia `sessionEvent` né
  `requestRaised` per la sessione nuova finché l'hub non l'ha collegata: ne
  aggiorna lo stato al proprio interno e tiene in sospeso le richieste
  dell'agente, senza far correre la scadenza delle decisioni, che comincia al
  collegamento. Dopo, la sessione è come le altre: approvazioni, input,
  `reply` e `stop` valgono senza cambiamenti, e non si carica né si riprende.
- **Perdita.** Alla perdita del figlio la sessione passa a `unknown` e, non
  più dichiarata, a `offline` nel catalogo alla discovery successiva; dopo un
  riavvio l'adapter non ne conosce l'identificatore e non la ricarica.
- **Contenuti.** Il prompt e il percorso restano in memoria: non arrivano mai
  all'hub né allo standard error, e il titolo che l'agente dà alla sessione
  nemmeno.

## Capacità

Adapter: `discoverSessions`, `readStatus`, `receiveApproval`,
`decideApproval`, `receiveInput`, `reply`, `stop`, `startTask`. L'hello le
dichiara tutte, perché precede l'handshake con l'agente e l'host rifiuta di
mandare un `sessionStart` a un adapter che non ha dichiarato `startTask`.

Runtime: le capacità dell'adapter, meno `discoverSessions` senza
`session/list` e meno `startTask` (N4) se l'agente non è pronto a creare
sessioni — `initialize` non risposto, figlio perso, autenticazione richiesta
—; in ognuno di questi casi `health.detail` lo dice. Le capacità efficaci
restano l'intersezione dei livelli dichiarati (D7), quindi `listProjects` e
`startSession` dell'hub vedono `startTask` soltanto quando il runtime lo
dichiara.

Non disponibili su una sessione, con motivo: `readTimeline`, `readFiles`,
`readDiff`, `pause`, `resume`, `retry` (`notImplemented`). Una sessione che
l'adapter sa collegare all'agente — o che ha creato con `session/new` —
dichiara `readStatus`, `receiveApproval`, `decideApproval`, `receiveInput`,
`reply` e `stop`, e non elenca `startTask` né fra le dichiarate né fra le
assenti: è una capacità del runtime. Una sessione che non sa collegare —
l'agente non annuncia né `session/resume` né `session/load`
(`runtimeVersionUnsupported`), oppure ha rifiutato il collegamento
(`sessionNotPrepared`) — resta in modalità `observed` con la sola `readStatus`
e le cinque operazioni assenti.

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
  sessioni osservate dal terminale — finché l'hub non riavvia l'adapter. Una
  sessione nata da un avvio vive quanto il figlio che l'ha creata e non si
  ricarica.
- Dopo `auth_required` su `session/new` il runtime resta `degraded` e non
  avvia più sessioni finché l'adapter non riparte: l'adapter non autentica
  mai l'agente. Lo stesso vale per l'autenticazione richiesta su
  `session/list` o su un prompt.
- Il testo dell'errore con cui l'agente risponde a `session/new` o al primo
  prompt non si inoltra: il dettaglio di un fallimento è fisso.

## Prove

- Unitarie su argomenti, ambiente del figlio, identificativi, tipi ACP,
  mappatura degli stati, descrizione dell'azione — titolo normale, assente,
  vuoto, con caratteri ingannevoli o di controllo, lungo, con la coda che
  mostra come finisce il comando —, impronta dell'azione e scelta
  dell'opzione di permesso.
- Integrazione in `crates/totum-adapter-acp/tests/acp_flow.rs`, ventotto
  prove — le prime diciotto del primo incremento e dieci dell'avvio di una
  sessione (N4) —, con un agente ACP finto (`src/bin/fake_agent.rs`, binario
  `totum-acp-fake-agent`, soltanto di prova e documentato come tale) guidato
  dagli argomenti, dal nome della sessione, dalla cartella del `cwd` di un
  `session/new` e da una parola chiave nel testo di un prompt: handshake;
  discovery con
  paginazione e filtro della radice; agente lento, che riceve l'elenco di
  riserva entro 1,2 s e poi l'avviso; agente senza `session/list`; attach con
  `resume` e con `load` (replica ignorata); agente che non sa collegare e
  sessione rifiutata; permesso approvato, rifiutato e scaduto, opzione
  `allow_once` assente, descrizione letta dal titolo normale, assente,
  ingannevole e lungo; `reply`, risposta invalida e input scaduto; `stop` con
  permesso pendente, su sessione ferma e senza risposta; turno fallito;
  metodo `fs/read_text_file` rifiutato con `-32601` e riga malformata;
  autenticazione richiesta; figlio che termina; versione di protocollo
  diversa; errori d'uso. Le prove dell'avvio (N4): `startTask` con l'agente
  pronto e senza; `session/new` col `cwd` ricevuto e `mcpServers: []`, poi
  `session/prompt` e `started` col progetto dell'operazione; `cwd` fuori
  radice, agente assente o non pronto, operazione scaduta e prompt fuori
  limite rifiutati senza creare nulla; `auth_required` che degrada il runtime;
  `session/new` senza risposta; scrittura del prompt fallita; nessun segno
  entro la scadenza; prompt respinto; nessun `sessionEvent` né
  `requestRaised` prima dell'`attach` e permesso trattenuto oltre la scadenza
  delle decisioni; approvazione, input, `reply` e `stop` sulla sessione
  nuova, con e senza `session/list`; figlio perso durante l'avvio e dopo, con
  la sessione che passa a `unknown` e non più dichiarata; prompt e titolo
  sentinella che non raggiungono mai l'hub. I titoli delle sessioni, i
  messaggi, i comandi, il contenuto, le posizioni delle chiamate e i prompt
  portano una parola riconoscibile che non deve mai comparire verso l'hub.
  Nessuna rete, nessun agente reale.
- Prove dal vivo `tests/live.rs` `#[ignore]`, come ZCode: Gemini CLI reale in
  una radice temporanea, eseguite a mano dal proprietario; con un agente che
  non annuncia `session/list` la prima termina alla discovery vuota, e la
  seconda (N4) avvia una sessione dal canale dell'adapter con
  `TOTUM_ACP_PROMPT` e ne segue il turno.
- Il test del perimetro in `crates/totum-daemon/tests/dependency_perimeter.rs`
  ammette il nuovo crate con `totum_contract`, `serde`, `serde_json`, `sha2`.
