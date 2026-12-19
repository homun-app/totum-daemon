# Hook di Gemini CLI per le sessioni del terminale

Stato: secondo incremento dell'adapter ACP, specificato e implementato il
18 dicembre 2026. Le prime sezioni sono la specifica; l'ultima, [Dove
l'implementazione si scosta](#dove-limplementazione-si-scosta), dice cosa è
stato aggiunto o cambiato rispetto al testo iniziale e perché.
Decisione: AD-057. Presuppone [adapter-acp.md](adapter-acp.md) (AD-056).

## Scopo

Le sessioni di Gemini CLI avviate a mano nel terminale non passano da ACP.
Il proprietario vuole sapere soltanto **se lavorano, se chiedono
un'autorizzazione, se aspettano una risposta e se hanno finito**, senza alcun
contenuto. Gli hook di Gemini CLI (eventi in `settings.json` o in
un'estensione, `hooks/hooks.json`) danno esattamente questi segnali. Lo schema è
quello di Claude Code: un piccolo eseguibile invocato dall'hook inoltra un
segnale minimo all'adapter su un socket locale.

## Fuori perimetro

- Decisioni da remoto sulle sessioni del terminale: l'evento `Notification`
  (`ToolPermission`) è solo osservazione, e `BeforeTool` conosce allow/deny ma
  non l'attesa della conferma dell'utente. L'approvazione resta nel terminale;
  Totum mostra lo stato `approval`.
- Installazione dell'estensione dall'app desktop o dalla CLI (passo successivo,
  come per il plugin di Claude Code in AD-054). Qui: la funzione che compone la
  cartella dell'estensione e le prove.
- Windows: le parti degli hook sono escluse e il crate deve continuare a
  compilare.
- Dipendenze nuove.

## Eseguibile `totum-gemini-hook`

Nuovo binario del crate `totum-adapter-acp`, logica in `src/hook.rs`,
involucro in `src/bin/totum-gemini-hook.rs`. Invocazione:
`totum-gemini-hook --socket <percorso assoluto>` con il payload di Gemini su
stdin.

Regole (sul modello di `totum-adapter-claude-code/src/hook.rs`):

1. **Un guasto di Totum non blocca mai Gemini.** Esce sempre con 0 e scrive su
   stdout soltanto `{}` (una riga). Mai codice 2, mai `decision`, mai
   `continue`. Argomento mancante, socket assente o rifiutato, payload non
   valido: esce subito con `{}`. Nemmeno un panico della logica cambia
   l'esito: l'involucro lo cattura, non ne stampa il corpo e scrive comunque
   `{}`.
2. **Tempo limitato**: stdin fino a 1 MiB (oltre: scarta), connessione e
   scrittura con 200 ms ciascuna, termine complessivo entro 1 s. Nessuna
   attesa di risposta.
3. **Minimizzazione**: inoltra soltanto `event`, `sessionId` (`session_id`),
   `cwd`, `pid` del processo `gemini` della sessione e, per
   `Notification` il solo `notification_type`, per `SessionStart` il solo
   `source`, per `SessionEnd` il solo `reason`. Non copia mai `prompt`,
   `prompt_response`, `tool_input`, `tool_response`, `message`, `details`,
   `transcript_path`, `mcp_context` né `tool_name`.
4. Cornice: la stessa forma di `frames.rs` di Claude Code (lunghezza più JSON,
   corpo al massimo 16 KiB, campi in allowlist con `deny_unknown_fields`).
   Il dettaglio dell'evento (`notificationType`, `source`, `reason`) è ammesso
   soltanto con il suo evento; `pid` deve essere maggiore di 1 e `cwd`
   assoluto. Hook e adapter condividono lo stesso punto di validazione
   (`hook::SignalFrame`).

## Socket nell'adapter

Nuovo argomento facoltativo `--hook-socket <percorso assoluto>`: se presente
l'adapter apre il socket con le stesse regole di
`totum-adapter-claude-code/src/hook_socket.rs` (directory dell'account a 0700,
socket 0600, sostituzione solo di un socket, peer dello stesso account
verificato, lettura con scadenza 1 s, connessioni servite in ordine, cornici
non valide scartate senza chiudere l'adapter). Si apre prima dell'hello
dell'adapter e il file si rimuove all'uscita; se non si apre — directory
aperta o estranea, oggetto che non è un socket — l'adapter esce con 2 prima
di qualunque cornice. Non esistono connessioni tenute aperte: ogni segnale è
asincrono. Il codice `unsafe` per l'UID del peer e il PID del padre resta in
un modulo `native` isolato, come in Claude Code; il resto del crate mantiene
`deny(unsafe_code)`. I moduli sono di macOS e Linux; su Windows non compaiono,
l'argomento `--hook-socket` è rifiutato con uscita 2 e il crate continua a
compilare.

## Agente ACP assente

Con `--hook-socket` l'osservazione del terminale **non dipende
dall'agente ACP**. Se il figlio non parte — un percorso inesistente, un
eseguibile che non si avvia —, non completa l'handshake — nessuna risposta a
`initialize` entro 10 s, un documento inatteso, `initialize` rifiutato, una
versione di protocollo diversa — o termina dopo l'avvio, l'adapter non esce:
resta sulla superficie C con il runtime `degraded` e il motivo nel messaggio
`health` («the agent could not be started: …», «the agent did not answer
initialize in time», «the agent process has exited»).

- Il runtime dichiara le sole capacità che non dipendono dall'agente,
  `discoverSessions` e `readStatus`: **le sessioni ACP non sono
  disponibili**. Una discovery non le dichiara, e un'operazione che l'hub
  mandasse comunque è rifiutata (`targetUnavailable` per `stop` e `reply`).
- **Il socket degli hook continua a servire** e **le sessioni osservate
  restano dichiarate**, con lo stato che gli hook hanno dato loro.
- La perdita dell'agente cambia l'elenco dichiarato: se resta una sessione
  osservata, l'adapter manda un `discoveryHint`, come per ogni altro cambio
  dell'elenco.
- Quando l'agente non parte, lo standard error riceve una riga che lo dice:
  il codice d'uscita non lo dice più, perché l'adapter non esce.

Senza `--hook-socket` nulla cambia: un agente che non parte è un errore
operativo (uscita 1), uno che si perde lascia il runtime `unavailable` e una
versione di protocollo diversa chiude l'adapter in ordine (uscita 0).

## Dai segnali agli stati

Sessione osservata, `SessionMode::Observed`, chiave `sessionId` di Gemini,
filtrata sulla radice osservata come la discovery ACP. Se la stessa sessione
compare anche in `session/list`, è un solo `SessionDescriptor`.

| Evento | Stato |
|---|---|
| `SessionStart` | sessione dichiarata, `unknown` finché non arriva un altro segnale (`resume` incluso) |
| `BeforeAgent`, `BeforeTool`, `AfterTool`, `BeforeModel` non usato | `working` |
| `Notification` con `ToolPermission` | `approval` (osservata, senza `RequestRaised` decidibile) |
| `AfterAgent` | `input`: il turno è finito e la sessione aspetta l'utente |
| `SessionEnd` | sessione non più dichiarata dalla discovery (il catalogo la porta a `offline`) |

Dopo `approval`, il primo `AfterTool`/`BeforeTool` riporta a `working`. Le
capacità della sessione osservata sono soltanto `readStatus`; `reply`, `stop` e
`decideApproval` sono dichiarate assenti con motivo, perché il processo vive
nel terminale.

**Esclusione del figlio dell'adapter.** Anche il processo `gemini --acp` avviato
dall'adapter esegue gli hook: i segnali il cui `pid` è quello del figlio sono
ignorati, perché quella sessione è già governata da ACP.

Un processo `gemini` che termina senza `SessionEnd` (chiusura brusca): alla
scadenza di un controllo periodico sulla vita del `pid` la sessione non viene
più dichiarata.

## Limiti dichiarati

- L'osservazione dice se il turno è in corso, non quale strumento lo tiene
  occupato. **Con più strumenti in parallelo lo stato può tornare `working`
  mentre un'autorizzazione è ancora aperta**: l'`AfterTool` di uno strumento
  già autorizzato riporta `working` mentre un altro aspetta ancora la conferma
  dell'utente nel terminale; se quell'ultimo è rifiutato, lo stato resta
  `approval` fino all'evento che segue.
- Il `pid` è il processo `gemini` della sessione. Gemini CLI esegue il
  comando con `/bin/sh -c`: la `sh` di macOS sostituisce se stessa con un
  comando semplice e il padre dell'hook è quel processo; su Linux non è detto
  — Debian e Ubuntu applicano a `dash` una correzione che disattiva quella
  sostituzione —, quindi l'hook risale da `/proc` la catena delle shell a cui
  è stato affidato un comando (`<shell> -c …`, che terminano insieme a lui) e
  nomina il primo antenato che non lo è. Sugli altri sistemi vale il padre: se
  una versione futura di Gemini CLI — o un comando dell'estensione scritto a
  mano con più di un comando — mettesse una shell fra l'hook e `gemini`, il
  controllo sulla vita vedrebbe un processo già terminato; la prova dal vivo
  è il controllo da ripetere a ogni versione.
- Un processo che resta uno zombie perché il padre non lo raccoglie risulta
  vivo; un PID riutilizzato da un altro processo entro l'intervallo di controllo
  anche.
- L'adapter non riavvia l'agente ACP. Quando manca, con `--hook-socket` il
  runtime resta `degraded` e le sessioni ACP non tornano disponibili finché
  l'hub non riavvia l'adapter.
- Al massimo 512 sessioni osservate sono rappresentate: quante il contratto
  permette a una discovery di dichiararne.

## Estensione di Gemini

Funzione `extension::compose(dir, hook_binary, socket)` che scrive nella
cartella data:

- `gemini-extension.json` con `name: "totum"`, `version` del crate,
  descrizione;
- `hooks/hooks.json` con un gruppo per ciascuno degli eventi della tabella,
  `type: "command"`, `command` con i percorsi assoluti dell'eseguibile e del
  socket correttamente quotati, `timeout: 2000`, `name: "totum"`.

La cartella è poi installata con `gemini extensions link <dir>` (passo
successivo). File scritti con temporaneo e sostituzione, cartella 0700.

Tre cose lette nel codice di Gemini CLI e valevoli per chi installa:

- `hooks/hooks.json` deve avere la forma di `settings.json`: la proprietà
  `hooks` è un oggetto con, per ogni evento, un elenco di gruppi, ciascuno con
  il proprio elenco `hooks`. È la forma che `compose` scrive.
- **Collegare l'estensione non basta: gli hook devono essere accesi.** In
  Gemini CLI fra la v0.15 e la v0.20 il sistema degli hook è spento per
  predefinito e gira soltanto con `tools.enableHooks: true` nelle impostazioni
  (`settings.json`): senza, gli hook di un'estensione non vengono eseguiti e
  l'estensione è collegata ma non dice nulla. Nella v0.24 l'impostazione c'è
  ancora ma è accesa per predefinito; dalla v0.28 non esiste più (stable
  verificata: v0.74.1) — gli hook di un'estensione attiva sono registrati ed
  eseguiti, al collegamento viene chiesto il consenso (`gemini extensions
  link` avverte quando l'estensione ha hook) e si spengono con `hooksConfig`
  oppure `/hooks disable`. **Il passo dell'installazione deve occuparsene**:
  accertare gli hook sulla versione installata — scrivere
  `tools.enableHooks: true` dove quell'impostazione esiste, dare il consenso
  dove non c'è più — e ripetere il controllo a ogni versione, perché Gemini
  CLI non ha un contratto per questo.

## Prove

- `hook.rs` (unitarie): per ogni evento, campi inoltrati esattamente quelli
  ammessi; payload con `prompt`, `tool_input`, `prompt_response` e
  `transcript_path` che non compaiono nella cornice; stdin oltre 1 MiB
  scartato e da 1 MiB esatto inoltrato; argomenti diversi da un solo
  `--socket` assoluto; socket assente, occupato da un file o con un listener
  che non accetta mai, entro il tempo totale; stdin che non si chiude mai;
  cornici non valide che l'adapter scarta; tabella degli stati.
- `hook_socket.rs`, `frames.rs`, `native.rs` (unitarie): apertura protetta,
  sostituzione del solo socket, rimozione con la guardia, cornici servite in
  ordine e scarti, scadenza e limiti di lettura, UID del peer locale, vita
  di un processo, riconoscimento in `/proc` di una shell a cui è stato
  affidato un comando e risalita degli antenati fino al processo che tiene
  viva la sessione.
- `extension.rs` (unitarie): JSON valido, sette gruppi con un hook ciascuno,
  percorsi con spazi, `$` e apici quotati per la shell — verificati con
  `/bin/sh` —, modi di file e cartelle, riscrittura identica a sé stessa,
  rifiuto di percorsi relativi, non UTF-8 o con le sequenze che Gemini CLI
  sostituisce, rifiuto di un collegamento al posto della cartella.
- `adapter.rs` (unitarie): capacità della sessione osservata, tabella degli
  stati e scarti, sessione che finisce e torna, `attach` a una sessione che
  non c'è più, processo terminato, perdita dell'agente; con il socket degli
  hook e l'agente assente il runtime è `degraded` con le sole capacità che non
  dipendono da lui, le sessioni dell'agente non si dichiarano, e così vale per
  l'handshake scaduto e per una versione di protocollo diversa, mentre senza
  il socket nulla cambia.
- `ids.rs` (unitarie): un testo lungo tiene l'inizio, `…` e la coda — 190 e
  65 caratteri su 256, come l'adapter di Claude Code — e si taglia fra un
  carattere e l'altro.
- Integrazione `tests/gemini_hooks.rs` (solo Unix), tredici prove — una
  soltanto su Linux —: adapter reale con `--hook-socket` in una directory
  temporanea ed eseguibile `totum-gemini-hook` reale; l'estensione composta,
  eseguita da `/bin/sh -c` come fa Gemini CLI con un eseguibile e un socket
  che hanno spazi e `$` nel percorso, guida la sequenza `SessionStart` →
  `BeforeAgent` → `Notification` → `AfterTool` → `AfterAgent` → `SessionEnd`
  con gli stati attesi sulla superficie C; segnali fuori dalla radice
  ignorati; segnali con il `pid` del figlio ACP ignorati; una sessione
  elencata dall'agente e vista dal terminale è un solo descrittore, non si
  collega all'agente e rifiuta le operazioni; un processo terminato senza
  `SessionEnd` esce dalla discovery; cornici non valide e una connessione
  muta non fermano l'adapter; l'eseguibile dell'hook esce sempre con 0 e `{}`
  entro 1 s; socket protetto, rimosso all'uscita e rifiutato con uscita 2
  quando non si apre; la perdita dell'agente lascia intatte le sessioni
  osservate, con il runtime `degraded` e le sessioni ACP non più dichiarate
  né disponibili; un agente che non parte e uno che termina prima di
  completare l'handshake non fermano l'adapter — salute `degraded` col
  motivo, nessuna sessione ACP, socket al servizio e segnali degli hook che
  arrivano comunque —; con un agente senza `session/list` — Gemini CLI oggi —
  la discovery dichiara le sole sessioni osservate e la salute del runtime lo
  dice; una sessione osservata dalla shell resta dichiarata oltre il
  controllo periodico sulla vita del suo processo, che è ciò che ha eseguito
  la shell e non la shell stessa, e su Linux una shell che attende la fine
  dell'hook non diventa il processo della sessione. Il peer di un altro
  account non è provabile in CI e resta alle prove TB-08.
- Prova dal vivo `#[ignore]` in `tests/gemini_hooks.rs`: Gemini CLI reale con
  l'estensione collegata in un `HOME` temporaneo, con
  `TOTUM_GEMINI_HOOKS_LIVE=1` e `TOTUM_GEMINI_CLI`; usa il modello e la rete,
  e la esegue a mano il proprietario. Scrive anche `tools.enableHooks: true`
  nelle impostazioni di quel `HOME`: serve alle versioni di Gemini CLI in cui
  gli hook sono spenti per predefinito ed è il controllo da ripetere sulle
  altre.

## Dove l'implementazione si scosta

Rispetto al testo iniziale della specifica, queste sono le scelte che
aggiungono o cambiano qualcosa, con il perché.

1. **Avviso di discovery.** La specifica affidava alla discovery la
   dichiarazione di una sessione che inizia e la sua uscita. L'hub rifà la
   discovery di un adapter ogni 30 secondi (`DISCOVERY_INTERVAL` del
   residente): senza altro, una sessione aperta nel terminale comparirebbe in
   Totum fino a 30 secondi dopo e una chiusa resterebbe visibile altrettanto.
   L'adapter manda quindi un `discoveryHint` quando un segnale fa entrare una
   sessione nell'elenco che la discovery dichiara, quando la fa uscire e
   quando ne cambia le capacità (una sessione elencata che diventa, o smette
   di essere, osservata). È il meccanismo che il contratto prevede proprio
   per «l'elenco di alcune sessioni è cambiato»: l'hub lo serve al giro di
   supervisione successivo, al più una discovery per avviso al secondo per
   adapter, fondendo gli avvisi arrivati nel frattempo. L'avviso non concede
   nulla: le capacità restano quelle che la discovery dichiara.
2. **Una sessione osservata non si collega mai all'agente.** La specifica dice
   che una sessione presente in `session/list` e osservata dal terminale è un
   solo descrittore. L'adapter inoltre non chiama per lei `session/resume` né
   `session/load` all'`attach` — l'agente non deve caricare una conversazione
   che un processo dell'utente ha aperta —, non apre richieste di input e
   rifiuta le operazioni con `TargetUnavailable`. Le cinque capacità di
   operazione (`receiveApproval`, `decideApproval`, `receiveInput`, `reply`,
   `stop`) sono dichiarate assenti con motivo `sessionNotPrepared`, che nel
   contratto significa esattamente «la sessione non è nata tramite Totum».
3. **Sessioni che finiscono e tornano.** L'hub collega ogni sessione dichiarata
   e non manda un secondo `attach` per una sessione che ritiene già collegata.
   Una sessione osservata che l'hub aveva collegato resta quindi nella tabella
   dell'adapter, non dichiarata, se finisce: se lo stesso `sessionId` torna
   (`resume`, `clear`) nasce di nuovo collegata, e `SessionStart` le fa emettere un
   evento anche a stato invariato, perché il catalogo la dava `offline` e
   soltanto un evento lo aggiorna. Le altre — mai collegate — si tolgono alla
   discovery successiva.
4. **Agente ACP assente.** Le sessioni osservate non dipendono dal figlio
   `gemini --acp`: quando l'agente si perde, il loro stato resta quello degli
   hook invece di passare a `unknown` come quello delle sessioni dell'agente.
   Il testo iniziale faceva uscire l'adapter con 1 quando l'agente non
   partiva, e così l'osservazione del terminale dipendeva da lui; dalla
   revisione, con `--hook-socket`, nessun difetto dell'agente ferma
   l'adapter: runtime `degraded` con il motivo nella salute, sole sessioni
   osservate dichiarate, sessioni ACP non disponibili ([Agente ACP
   assente](#agente-acp-assente)). Senza `--hook-socket` vale ciò che dice
   AD-056.
5. **`BeforeModel`.** Non è registrato nell'estensione, come dice la tabella;
   un suo segnale, se l'estensione venisse estesa a mano, vale comunque
   `working`.
6. **Controllo sulla vita del `pid`.** L'intervallo è di 2 secondi; un `pid`
   minore o uguale a 1 non è mai il processo di una sessione e la cornice che
   lo porta si scarta.
7. **Cornice più severa.** Oltre all'allowlist: `pid` maggiore di 1, `cwd`
   assoluto, identificativo di sessione entro 1024 byte, nomi di eventi e
   dettagli entro 64 caratteri ASCII stampabili, dettaglio ammesso soltanto
   con il proprio evento. Le stesse regole valgono in entrata nell'adapter e
   in uscita dall'hook.
8. **`extension::compose`.** Quota i percorsi con apici singoli; rifiuta un
   percorso che contiene `${`, `$GEMINI_PROJECT_DIR` o `$CLAUDE_PROJECT_DIR`,
   perché Gemini CLI li sostituisce nel testo del comando prima di passarlo
   alla shell e senza escape; rifiuta una cartella che è un collegamento o un
   file; impone 0700 anche a una cartella già presente e ai padri che crea.
9. **Uscita dell'adapter.** Se il socket degli hook non si apre, l'adapter
   esce con 2 prima dell'hello, come l'adapter di Claude Code: osservare in
   silenzio meno di quanto chiede l'host nasconderebbe una configurazione
   sbagliata.
10. **Su Windows** i moduli degli hook e dell'estensione non compaiono e
    `--hook-socket` è un errore d'uso; l'eseguibile `totum-gemini-hook`, se
    venisse invocato altrove, risponde `{}` ed esce con 0 come sempre.
11. **Salute del runtime senza `session/list`.** Il dettaglio che accompagnava
    la discovery vuota («discovery stays empty until the agent supports it»)
    non sarebbe più vero con il socket degli hook: quando l'agente non
    annuncia `session/list` e `--hook-socket` è presente, l'adapter dice che
    la discovery contiene le sole sessioni osservate dal terminale. Senza
    `--hook-socket` il testo non cambia.
12. **Il `pid` è il processo `gemini`, non il padre dell'hook.** La regola 3
    diceva «`pid` del processo padre», dando per scontato che `sh -c`
    sostituisca se stessa col comando: è così su macOS e nella `dash` a
    monte, ma Debian e Ubuntu applicano a `dash` una correzione del 2011 che
    disattiva quella sostituzione, quindi il padre dell'hook è una shell che
    esce appena l'hook è finito. Con quel `pid` il controllo sulla vita
    toglieva ogni sessione osservata entro due secondi dall'ultimo segnale —
    su Ubuntu in CI le prove che dichiarano una seconda sessione subito dopo
    la fine della prima fallivano quando il controllo periodico cadeva fra
    l'avviso e la discovery —, e gli hook del figlio `gemini --acp` non
    sarebbero stati riconosciuti dal PID. Su Linux l'hook risale quindi da
    `/proc` la catena degli antenati — `cmdline` per riconoscere
    `<shell> -c …`, `status` per il padre — e nomina il primo che non sia una
    shell a cui è stato affidato un comando; la lettura avviene mentre l'hook
    è in esecuzione e quella shell lo attende. Nessun codice `unsafe` nuovo e
    nessun contenuto che attraversi il socket: di `/proc` si legge il solo
    nome della shell e il `PPid`. Sugli altri sistemi resta il padre
    dell'hook: è il limite dichiarato sopra.
