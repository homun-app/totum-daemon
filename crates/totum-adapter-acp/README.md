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
- **Avvio di una sessione** (N4, AD-059): su `sessionStart` dell'hub l'adapter
  verifica `cwd` sotto la radice osservata, il prompt e l'agente pronto,
  crea la sessione con `session/new` (`cwd` ricevuto, `mcpServers: []`) e le
  manda il primo prompt con `session/prompt`. La sessione nasce già
  collegata all'agente, in modalità `managed` e col progetto dell'operazione;
  l'esito arriva con `sessionStartResult` e da lì approvazioni, input,
  `reply` e `stop` valgono come sulle altre. Il prompt e il percorso non
  arrivano mai all'hub.
- **Sessioni del terminale** (AD-057): con `--hook-socket` l'adapter riceve
  gli hook di Gemini CLI e dichiara anche le sessioni avviate a mano nel
  terminale, con la sola lettura dello stato — `unknown`, `working`,
  `approval`, `input` — e senza alcun contenuto. L'osservazione non dipende
  dall'agente ACP: se l'agente non parte, non completa l'handshake o termina,
  l'adapter resta attivo con il runtime `degraded`, dichiara le sole sessioni
  osservate e le sessioni ACP non sono disponibili.
- **Test**: prove unitarie e d'integrazione con un agente ACP finto
  (`totum-acp-fake-agent`, soltanto di prova, mai avviato dal daemon); la
  prova dal vivo contro Gemini CLI è ignorata e la esegue a mano il
  proprietario.

Il processo parla la superficie C su stdin/stdout. Dal N4 (AD-059) è
ammesso nella tabella chiusa di `adapters.json` come `gemini-cli`, prodotto
`gemini-cli` e superficie `acp`, e si abilita con `totum agents enable
gemini-cli --program <percorso di totum-adapter-acp> --arg <profilo, agente
e radice>... --confirm`: il daemon residente lo avvia con gli argomenti della
voce. L'applicazione desktop lo collega in un passo successivo.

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
| `--hook-socket <percorso>` | no | socket locale (macOS e Linux) su cui `totum-gemini-hook` inoltra lo stato delle sessioni del terminale |

Uso scorretto: uscita 2. Errori operativi: uscita 1. Se l'agente risponde a
`initialize` con una versione di protocollo diversa da 1, il runtime è
dichiarato `unavailable`, l'agente è chiuso in ordine e l'adapter esce con 0.
Con `--hook-socket` è diverso: un agente che non parte, non completa
l'handshake o termina non ferma l'adapter, che resta a osservare il terminale
con il runtime `degraded` e il motivo nel messaggio di salute.

## Hook di Gemini CLI

Le sessioni di Gemini CLI avviate a mano nel terminale non passano da ACP.
L'estensione di Totum per Gemini CLI — la cartella che `extension::compose`
scrive e che il passo dell'installazione collega con
`gemini extensions link` — registra un hook per ciascuno dei sette eventi che
servono; l'hook è il binario `totum-gemini-hook`, che inoltra all'adapter sul
socket dato con `--hook-socket` un segnale minimo — evento, `sessionId`,
`cwd`, PID del processo `gemini` — e risponde sempre `{}` con uscita 0, entro
1 s: un guasto di Totum non può bloccare Gemini né decidere per lui. Nessun
contenuto attraversa il socket. Su Linux il PID è il primo antenato dell'hook
che non sia la shell `sh -c` che lo ha eseguito, letto da `/proc`: su Debian e
su Ubuntu `/bin/sh` esegue il comando in un figlio e termina insieme
all'hook.

| Evento | Stato della sessione |
|---|---|
| `SessionStart` | dichiarata, `unknown` |
| `BeforeAgent`, `BeforeTool`, `AfterTool` | `working` |
| `Notification` (`ToolPermission`) | `approval`, osservata: l'approvazione resta nel terminale |
| `AfterAgent` | `input` |
| `SessionEnd` | non più dichiarata |

Le sessioni osservate hanno la sola capacità `readStatus`; non si collegano
all'agente e non ricevono operazioni. Collegare l'estensione non basta: gli
hook devono essere accesi, e di questo si occupa il passo dell'installazione.
In Gemini CLI fra la v0.15 e la v0.20 girano soltanto con
`tools.enableHooks: true` nelle impostazioni (spento per predefinito); dalla
v0.28 l'impostazione non esiste più e vale il consenso dato al collegamento,
quindi il controllo va ripetuto sulla versione installata.
Specifica, limiti e prove: [docs/adapter-acp-gemini-hooks.md](../../docs/adapter-acp-gemini-hooks.md).

## Ciò che l'adapter non fa

- Non invia mai `authenticate`, non legge né passa chiavi API: se l'agente
  risponde `-32000`, il runtime è `degraded` con il motivo dichiarato.
- Non dichiara capacità `fs` né `terminal`: le richieste `fs/*` e `terminal/*`
  dell'agente ricevono `-32601`.
- Non collega server MCP (`mcpServers` è sempre `[]`) e non legge
  cronologia, file o diff. `startTask` è del runtime: il runtime la dichiara
  soltanto con l'agente pronto — `initialize` risposto, figlio vivo, nessuna
  autenticazione richiesta — e altrimenti `health.detail` lo dice.

## Avvio di una sessione

`sessionStart { operationId, projectId, cwd, prompt, expiresAtUnixMs? }`
arriva dall'hub. Entro i due secondi che l'host concede, l'adapter risponde
`operationRejected` — `requestExpired` se l'operazione è scaduta,
`targetUnavailable` se l'agente non è pronto a creare sessioni,
`invalidPayload` se `cwd` sta fuori dalla radice osservata o il prompt è
fuori limite — oppure `operationAccepted`, senza ancora aver creato nulla.
Poi:

1. `session/new` con il `cwd` ricevuto e `mcpServers: []`, entro dieci
   secondi. Una risposta d'errore — per esempio `auth_required`, che rende
   il runtime `degraded` — è `failed` senza sessione; nessuna risposta è
   `outcomeUnknown` con `noAcknowledgement`; il figlio perso è
   `outcomeUnknown` con `connectionLost`, sempre senza sessione.
2. La sessione nasce collegata all'agente, in modalità `managed`, col
   `projectId` dell'operazione al posto di quello ricavato dal percorso, in
   stato `unknown`; un `discoveryHint` la rende visibile all'hub e ogni
   discovery successiva la dichiara, anche senza `session/list`, finché vive
   il figlio.
3. `session/prompt` con un solo blocco di testo. Entro dieci secondi il
   primo `session/update` del turno, una richiesta di permesso o la risposta
   del prompt sono `started`; un errore JSON-RPC al prompt è `failed`, con la
   sessione in `error`; nessun segno è `outcomeUnknown` con
   `runtimeUnobservable`, con la sessione in `unknown`. Una scrittura
   fallita è `failed`, con la sessione in `error`.

Prima che l'hub colleghi la sessione l'adapter non le manda né `sessionEvent`
né `requestRaised`: ne aggiorna lo stato al proprio interno e tiene in
sospeso le richieste dell'agente, senza far correre la scadenza delle
decisioni. Alla perdita del figlio la sessione passa a `unknown` e, non più
dichiarata, a `offline` nel catalogo; dopo un riavvio l'adapter non ne conosce
l'identificatore e non la ricarica. Il prompt resta in memoria: non arriva
mai all'hub né allo standard error.

## Limiti dichiarati

- L'esito di `reply` è sempre `outcomeUnknown`: ACP non ha una ricevuta
  d'accettazione di un prompt. La richiesta si chiude `applied` al primo
  aggiornamento del turno, oppure alla risposta del prompt.
- `stop` riesce soltanto se `session/prompt` risponde `cancelled` entro il
  budget dell'operazione; altrimenti l'esito è incerto.
- Una riga dell'agente che non si legge, o che supera il limite, degrada il
  runtime fino alla discovery che lo riporta; poi torna disponibile.
- L'adapter non riavvia l'agente: se il figlio termina, il runtime resta
  `unavailable` finché l'hub non riavvia l'adapter — `degraded` con
  `--hook-socket`, quando le sessioni osservate dal terminale restano
  dichiarate e le sessioni ACP non sono disponibili. Una sessione nata da un
  avvio vive quanto il figlio che l'ha creata: persa quella, non si dichiara
  più e non si ricarica.
- Dopo `auth_required` su `session/new` il runtime resta `degraded` e non
  avvia più sessioni finché l'adapter non riparte: l'adapter non autentica
  mai l'agente.
- Delle sessioni del terminale l'adapter sa soltanto lo stato, dal processo e
  dagli hook: con più strumenti in parallelo lo stato può tornare `working`
  mentre un'autorizzazione è ancora aperta, e un processo terminato senza
  `SessionEnd` esce dalla discovery entro due secondi.
