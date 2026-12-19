# Avvio di una sessione dal controller

**Specifica del 18 dicembre 2026, autorizzata dal proprietario il 18 dicembre 2026, in attuazione.** Decisione: [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller). Stato del piano: N1 — Contratto, N2 — Amministrazione, N3 — Hub e daemon, N4 — Adapter ACP, N6 — App e N7 — A daemon acceso sono attuati ([esito](#esito-dellimplementazione)); N5 resta da attuare. Riferimenti: AD-019 (classe effettiva e conferma esplicita), AD-027 (stato `unknown` e capability assenti), AD-029 (hub a proprietario unico), AD-031 (grant gerarchici), AD-044 (superficie B sul canale), D8 P4 (idempotenza dei comandi), AD-050 (amministrazione dal vivo), AD-053, AD-056 e AD-057 (adapter).

## Scopo

Dal telefono un controller associato avvia una **nuova sessione** di un agente collegato a Totum, in una cartella dichiarata localmente e con un primo prompt; poi ne vede soltanto lo stato — lavora, chiede un'autorizzazione, aspetta una risposta, ha finito — come per ogni altra sessione. Oggi la superficie C non ha l'operazione (`startTask` è riconosciuta ma dichiarata assente da tutti gli adapter) e la superficie B non ha il comando.

Tre regole reggono il passo:

- **Il telefono non sceglie mai un percorso.** Sceglie un identificativo opaco di progetto fra quelli dell'elenco locale.
- **Un avvio è sempre di classe `high`.** Richiede la conferma esplicita e un'azione concessa al controller.
- **L'esito del comando e lo stato della sessione sono due cose.** Il comando dice se la sessione è nata e che fine ha fatto il primo prompt; ciò che l'agente fa da lì in avanti arriva con `sessionUpdate`, senza contenuti.

## Fuori perimetro

- Un percorso inviato dal telefono, la creazione di cartelle, un progetto che l'amministrazione locale non ha dichiarato.
- Il prompt successivo a una sessione esistente (è già `reply`), `pause`, `resume`, `retry`; `stop` resta senza percorso di autorizzazione com'è oggi.
- La scelta di modello, modalità, permessi, server MCP o system prompt dell'agente: valgono i valori predefiniti e l'adapter non passa alcuna opzione che allenti i permessi.
- I contenuti: transcript, risposta dell'agente, titolo della sessione.
- L'avvio su un altro computer o tramite relay; più avvii in corso per lo stesso controller.
- Claude Code in questo incremento (sezione «Adapter») e ZCode fino alla verifica dal vivo.
- Un comando CLI per avviare una sessione: è la domanda 3. La gestione dell'elenco con il daemon acceso, domanda 2, è N7 (sezione «Superficie A: l'elenco locale»).
- L'applicazione mobile, privata: qui sta il contratto che parlerà.

## Contratto

Le versioni restano `1.0` sulle tre superfici, per la ragione di AD-027. Sulla superficie B, inoltre, ogni tipo nuovo viaggia soltanto se il client lo ha chiesto: un telefono con una versione precedente non lo riceve mai.

### Superficie B: `startSession`

Controller → hub, soltanto sulla superficie `controller`, senza `correlationId`, ammesso soltanto a stream aperto come `commandSubmit`. Condivide con i comandi lo spazio degli identificatori: un `commandId` già usato da un `commandSubmit` è un conflitto.

```json
{
  "type": "startSession",
  "commandId": "cmd-1765800123456-4242-3",
  "productId": "gemini-cli",
  "projectId": "prj.5e1d9c4b7a3028f6",
  "prompt": "Spiega cosa cambia in questa branch.",
  "confirmed": true
}
```

| Campo | Regola |
| --- | --- |
| `commandId` | obbligatorio, stessa regola di `commandSubmit` |
| `productId` | obbligatorio: l'agente da avviare, lo stesso `productId` delle viste di sessione |
| `projectId` | obbligatorio: un identificativo dell'elenco locale (sezione «Autorizzazione»), mai un percorso |
| `prompt` | obbligatorio: non vuoto, al più 4096 caratteri, con la regola del testo di `reply` |
| `confirmed` | obbligatorio: la conferma esplicita |
| `expiresAtUnixMs` | facoltativo, maggiore di zero |

Un campo `path` o simile, se un client lo mandasse, viene ignorato: l'hub legge soltanto i campi della tabella.

Le risposte sono quelle dei comandi: `commandReceipt` e, dopo una disconnessione fra invio e ricevuta, `commandLookup`/`commandLookupResult`, che risponde soltanto al controller che ha registrato il comando. `commandReceipt` guadagna il campo facoltativo `sessionId`, l'identificatore **Totum** della sessione nata dal comando: si scrive soltanto negli stati `succeeded`, `failed` e `outcomeUnknown` di un avvio, quando l'adapter ha dichiarato la sessione; in ogni altro stato è un errore sul campo.

| Ricevuta | Quando | Registrato |
| --- | --- | --- |
| `rejected`, `permissionDenied` con dettaglio `projectNotGranted` | il grant non copre il progetto; è la prima verifica, quindi per chi non ha `hub` un progetto sconosciuto e uno non concesso hanno la stessa risposta | no |
| `rejected`, `permissionDenied` con `actionNotGranted` | `actions` non contiene `startSession` | no |
| `rejected`, `permissionDenied` con `classAboveGrant` o `suspended` | classe massima sotto `high`, oppure decisioni remote dell'adapter sospese (AD-019) | no |
| `rejected`, `confirmationRequired`, riprovabile | `confirmed` falso: lo stesso comando con `confirmed` vero passa | no |
| `rejected`, `invalidPayload` | progetto fuori dall'elenco, oppure prodotto servito da più di un adapter pronto | no |
| `rejected`, `targetUnavailable`, riprovabile | nessun adapter pronto dichiara quel prodotto | no |
| `rejected`, `unsupportedCapability`, riprovabile | il runtime dell'adapter non ha `startTask` efficace | no |
| `rejected`, `rateLimited`, riprovabile | un altro avvio dello stesso controller è ancora in corso | no |
| `rejected`, con l'errore dell'adapter | `operationRejected`: per esempio una cartella fuori dalla radice osservata | sì |
| `expired`, con `requestExpired` | scaduto all'arrivo, senza operazione | sì |
| `dispatched` | `operationAccepted`; non porta `sessionId` | sì |
| `succeeded`, con `sessionId` | `started` | sì |
| `failed`, con `sessionId` se l'agente aveva creato la sessione | `failed` | sì |
| `outcomeUnknown`, con `sessionId` se dichiarata | `outcomeUnknown`, oppure adapter perso o riavvio con l'avvio in corso | sì |
| `cancelled` | al riavvio, un comando `accepted` mai consegnato | sì |

**Idempotenza, come in D8 P4.** Lo stesso `commandId` con lo stesso payload dallo stesso controller restituisce la ricevuta corrente, senza una seconda `sessionStart`; un payload diverso o un altro controller è un conflitto e chiude la connessione, come già oggi per `commandSubmit`. Il payload confrontato è `productId`, `projectId`, `expiresAtUnixMs` e il digest SHA-256 del prompt.

### Superficie B: `listProjects` e `projectList`

`listProjects` (controller → hub, nessun campo, a stream aperto) chiede dove il controller può avviare una sessione; `projectList` risponde con `correlationId` uguale all'`id` della richiesta.

```json
{
  "type": "projectList",
  "projects": [
    { "projectId": "prj.5e1d9c4b7a3028f6", "label": "totum-daemon", "agents": ["gemini-cli"] }
  ],
  "truncated": false
}
```

- Una voce per progetto consentito per cui l'authorizzatore ammetterebbe un avvio confermato: grant che copre il progetto (`hub` o `project:<id>`), azione `startSession` e classe massima `high`. `agents` elenca gli agenti che da lì possono partire: gli adapter `ready` con `startTask` efficace. Un controller senza l'azione riceve un elenco vuoto.
- Voci in ordine di `projectId` e al più 64, con `truncated` a vero quando qualcuna resta fuori; `agents` in ordine, distinti e al più 16; `label` facoltativa, al più 256 caratteri.
- Nessun percorso, e nulla si journala: l'elenco è calcolato dal thread dell'hub dall'elenco locale e dal catalogo.

### Superficie C: `sessionStart` e `sessionStartResult`

Un'operazione `operation` porta sempre il `sessionId` di una sessione che all'avvio non esiste ancora. Due tipi nuovi, soltanto sulla superficie `adapter`, senza `correlationId`.

`sessionStart`, hub → adapter:

```json
{
  "type": "sessionStart",
  "operationId": "totum.op.cmd-1765800123456-4242-3",
  "projectId": "prj.5e1d9c4b7a3028f6",
  "cwd": "/Users/x/totum-daemon",
  "prompt": "Spiega cosa cambia in questa branch.",
  "expiresAtUnixMs": 1765800780000
}
```

| Campo | Regola |
| --- | --- |
| `operationId` | obbligatorio: `totum.op.<commandId>`, come per le decisioni |
| `projectId` | obbligatorio: lo stesso della superficie B, che l'adapter riporterà nella sessione |
| `cwd` | obbligatorio: assoluto, al più 4096 byte, senza NUL; lo risolve l'hub dall'elenco locale |
| `prompt` | obbligatorio, con la regola della superficie B |
| `expiresAtUnixMs` | facoltativo: l'adapter rifiuta senza creare nulla se è già passato |

`cwd` è il solo percorso della superficie C e viaggia soltanto dall'hub all'adapter: mai nel journal, nei log o verso il controller.

### Superficie A: l'elenco locale

N7 porta sull'amministrazione locale le tre richieste di `totum projects`, come D14 fece per i controller ([d14-admin.md](d14-admin.md)). Tutte sulla superficie `admin`, versione `1.0`, con la correlazione obbligatoria nelle risposte e vietata nelle richieste; l'aggiunta è additiva, e un daemon precedente chiude la connessione su un tipo sconosciuto.

| Richiesta | Risposte |
| --- | --- |
| `listLocalProjects` (nessun campo) | `localProjectList`, `projectError` |
| `addProject` (`path`, `label?`, `confirmed`) | `projectAdded`, `projectError` |
| `removeProject` (`projectId`) | `projectRemoved`, `projectError` |

```json
{ "type": "localProjectList", "revision": 3, "projects": [ { "projectId": "prj.5e1d9c4b7a3028f6", "label": "totum-daemon", "path": "/Users/x/totum-daemon" } ], "truncated": false }
{ "type": "projectAdded", "projectId": "prj.5e1d9c4b7a3028f6", "changed": true, "revision": 4 }
{ "type": "projectError", "code": "confirmationRequired", "detail": "aggiungere un progetto richiede la conferma esplicita" }
```

- **Il nome.** La richiesta si chiama `listLocalProjects` e non `listProjects`: è un altro documento rispetto al `projectList` del controller — porta i percorsi, che restano sul canale dell'account — e la prova di accettazione di N1, che non si tocca, fissa che `listProjects` non esiste sulla superficie `admin`.
- **`localProjectList`** è l'elenco com'è scritto: `revision` del documento, voci in ordine di identificativo con `projectId`, `label` e `path` canonico, al più 64 e chiuse ai campi sconosciuti; un elenco che non entra in un messaggio perde le voci in coda e lo dice con `truncated`, come `controllerList`. Il percorso è assoluto nella forma, al più 4096 byte e senza NUL; l'etichetta segue la regola del contratto.
- **`addProject`** porta la cartella così come la indica il client — assoluto, al più 4096 byte, senza NUL —, l'etichetta facoltativa e la conferma esplicita: aggiungere è un ampliamento. Il daemon la risolve con la libreria (canonica, esistente) e scrive con `Administration::add_project`; `removeProject` con `remove_project`. `changed` è falso quando nulla c'era da fare — la stessa cartella, un progetto assente — e una modifica applicata avanza la `revision`.
- **`projectError`** ha `code` e `detail`: `confirmationRequired` (senza conferma nulla è scritto), `invalidPayload` (la cartella o l'etichetta rifiutate dalla libreria, o l'elenco pieno: il dettaglio è il testo della libreria, che può nominare il percorso indicato dal client), `unavailable`, `timeout` e `internal` come `controllerError` — il dettaglio di questi è una categoria, mai un percorso della radice.

**Esecuzione nel daemon.** L'elenco si legge dal thread della connessione, senza occupare lo slot dell'amministrazione. Le modifiche sono lavori del thread dell'hub, come la revoca: lì, sotto il lock di processo `administration::exclusive` che serializza le scritture del registro e dell'elenco, l'amministrazione scrive `projects.json`, pubblica `projectChanged` con la stessa regola di N2 e lascia `admin.changed` nel log del processo — con `Administration::with_log`, perché nel residente la radice non si può aprire una seconda volta —; poi l'hub prende in carico l'elenco con `Hub::replace_projects`, e `listProjects` e `startSession` vedono la modifica senza riavvio. Una pubblicazione dell'evento fallita dopo il commit non annulla la modifica: l'elenco è riletto e, se vi risulta, l'esito è la modifica applicata. L'attesa del thread dell'hub è di 4 secondi, entro lo scambio di 5: senza risposta il rifiuto è `timeout` e l'esito non è noto.

L'adapter risponde in due tempi:

1. **Entro i due secondi che l'host concede a ogni operazione**, `operationRejected` (nulla è stato creato) oppure `operationAccepted`: ha verificato `cwd` sotto la propria radice osservata, il prompt nei limiti e l'agente pronto, e non ha ancora creato nulla.
2. **Più tardi, senza che l'hub attenda**, `sessionStartResult { operationId, outcome, session? }`. `outcome` è `started`, `failed { error }` oppure `outcomeUnknown { reason }`, con i motivi di sempre; `session` è un `SessionDescriptor` completo, obbligatorio con `started` e facoltativo con gli altri esiti: presente, dice che l'agente ha creato la sessione anche se il primo prompt non è andato bene.

### Da assente a presente: `startTask`

- **Contratto.** `startTask` è già fra le capability riconosciute e non cambia.
- **Adapter.** Chi implementa l'operazione la aggiunge a `declaredCapabilities` dell'`adapterHello`; l'host rifiuta di mandare un `sessionStart` a un adapter che non l'ha dichiarata.
- **Runtime.** È una capacità del runtime, non della sessione. Il runtime la dichiara soltanto quando l'agente è pronto a creare sessioni; altrimenti resta assente e il motivo sta in `health.detail`, come oggi per `session/list`. Le capacità efficaci restano l'intersezione dei livelli dichiarati (D7).
- **Sessione.** Una sessione nuova non dichiara `startTask`: dichiara `readStatus`, `receiveApproval`, `decideApproval`, `receiveInput`, `reply` e `stop`, e non li elenca più come assenti. `pause`, `resume`, `retry` e le letture restano assenti con `notImplemented`.
- **Chi non implementa non cambia.** ZCode e Claude Code continuano a dichiararla assente da ogni sessione con `notImplemented`.
- **Hub.** Un adapter può avviare un prodotto se è `ready` e almeno uno dei suoi runtime ha `startTask` efficace; `listProjects` e `startSession` usano la stessa regola.

## Autorizzazione

### Azione e classe

- **Azione concessa.** I grant di un controller guadagnano `actions`, l'insieme delle azioni che non sono decisioni su una richiesta dell'agente: oggi il solo valore `startSession`. Un insieme vuoto non consente nulla. `kinds` resta quello di sempre: un avvio non è una richiesta `approval` o `input` e non passa da `authz::admit`. `AuthzError` guadagna `ProjectNotGranted` e `ActionNotGranted`.
- **Classe.** Un avvio è `high` per costruzione: nessuna classe riportata, nessuna policy che la abbassi. `policy.json` non cambia e la conferma esplicita è obbligatoria. Un controller con `maxClass` sotto `high` può ricevere l'azione, ma ogni avvio è respinto con `classAboveGrant`.
- **Copertura.** Valgono i grant gerarchici di AD-031: coprono l'avvio `hub` oppure `project:<projectId>`; `session:<id>` non può coprire una sessione che non esiste. Le verifiche sul grant del controller precedono ogni informazione sul progetto e sull'adapter.
- **Sospensione.** Un adapter con le decisioni remote sospese (AD-019) non riceve avvii: `suspended`.
- **Registro.** `controllers.json` passa allo schema 4: `grants.actions` facoltativo e vuoto nei documenti schema 3, che restano leggibili e vengono riscritti in schema 4 alla prima modifica e all'avvio sotto lock, come AD-042 per lo schema 3. `totum controllers grants <id> --actions <lista>` aggiunge l'azione: è un ampliamento e richiede `--confirm`. `controllerList` e il frame `welcome` portano `actions` soltanto quando non è vuoto.
- **`local-test`.** I suoi grant fissi non cambiano: aggiungere l'azione renderebbe «alterata» ogni voce già abilitata, spegnendo l'endpoint, e amplierebbe senza una nuova conferma.
- **Limiti.** Un controller ha al più un avvio in corso. Un telefono appena associato nasce con `ControllerGrants::none()`, dunque senza l'azione.

### Progetti consentiti

`projects.json`, schema 1, nella radice di stato, è l'elenco delle cartelle in cui un telefono può avviare un agente. Lo scrive soltanto l'amministrazione locale; lo legge il thread dell'hub all'avvio, e ne è l'unico proprietario.

```json
{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.5e1d9c4b7a3028f6","path":"/Users/x/totum-daemon","label":"totum-daemon"}]}
```

- `path` è assoluto, canonizzato alla registrazione, e deve essere una cartella esistente: al più 4096 byte, senza NUL e senza duplicati.
- `projectId` è `prj.` più 16 esadecimali, i primi 8 byte di `SHA-256` dei byte del percorso canonico. È deterministico: aggiungere due volte la stessa cartella non cambia nulla, e una cartella rimossa e riaggiunta riprende lo stesso identificativo, con i grant `project:<id>` ancora validi.
- `label` è facoltativa, al più 256 caratteri; senza, vale il nome dell'ultima cartella.
- Al più 64 progetti; file assente significa nessun progetto. Un documento presente ma inutilizzabile, o di schema futuro, ferma l'avvio con codice 1 e un messaggio che nomina `projects.json`, come `adapters.json`: non viene mai riparato né interpretato con valori predefiniti.
- **Scritture a daemon fermo**, sotto lock, con la regola di D10: `totum projects [list]`, `totum projects add <percorso> [--label <testo>]` e `totum projects remove <projectId>`. Aggiungere è un ampliamento — da lì un telefono può avviare un agente — e richiede `--confirm`; togliere no. Ogni modifica pubblica l'evento redatto `projectChanged` (`project`, `change`) e scrive `admin.changed` nel log. Una modifica vale dal riavvio, come per gli adapter.
- **Scritture a daemon acceso** (N7), sulla superficie A e dal thread dell'hub: le stesse funzioni della libreria, lo stesso evento, lo stesso record di log, e l'hub prende in carico l'elenco com'è rimasto scritto, senza riavvio — sezione «Superficie A: l'elenco locale». `totum projects` e la pagina Projects dell'applicazione passano da qui quando il daemon risponde.
- **Il percorso non sale mai.** Sulla superficie B ci sono soltanto `projectId` ed etichetta; nel journal e nei log soltanto l'identificativo.

**Come si sceglie la cartella.** Tre passi, e ognuno da solo può fermare l'avvio:

1. il telefono sceglie un `projectId` fra quelli di `listProjects`;
2. l'hub lo risolve in un percorso dell'elenco e manda all'adapter `sessionStart` con `projectId` e `cwd`; un identificativo fuori dall'elenco è `invalidPayload`;
3. l'adapter verifica che `cwd` stia sotto la propria radice osservata e rifiuta altrimenti (`operationRejected`, `invalidPayload`), poi lo dà all'agente come directory di lavoro.

### Identità di progetto

La sessione nata da un avvio porta il `projectId` dell'elenco: è quello che il telefono ha scelto, non dipende dall'agente — la stessa cartella ha lo stesso identificativo con Gemini, con ZCode o con chi verrà — e i grant `project:<id>` coprono allo stesso modo l'avvio e la sessione. L'adapter lo riceve nell'operazione, lo conserva nella sessione e lo riporta nel descrittore e nelle discovery successive.

Le sessioni osservate nel terminale restano con l'identificativo che ciascun adapter ricava dal percorso (`acp.p.…`, `cc.p.…`, `zc.p.…`): è il limite che AD-031 ha registrato. La stessa cartella ha così due identificativi, uno per le sessioni nate da Totum e uno per quelle del terminale, finché l'identità di progetto non diventa di Totum per tutte le sessioni (domanda 1).

## Hub e journal

Tutto accade sul thread dell'hub (AD-029). `Hub::start_session(controller, start)` procede in quest'ordine:

1. controller sconosciuto: `UnknownController`;
2. grant: copertura del progetto, poi l'azione e la classe massima; un rifiuto è `Denied(…)` e diventa la ricevuta `rejected` della tabella;
3. comando già registrato: ricevuta corrente oppure conflitto;
4. progetto nell'elenco, prodotto risolto a un solo adapter `ready` con `startTask` efficace e non sospeso; sono i rifiuti non registrati della tabella e non si journalano;
5. conferma: `confirmationRequired`;
6. scaduto all'arrivo: `expired`, registrato; avvio già in corso: `rateLimited`;
7. `accepted` journalato, poi `sessionStart` all'adapter. L'host attende al più i due secondi di sempre `operationAccepted` o `operationRejected` — `dispatched` oppure `rejected`, journalati — e **non attende l'esito**.

Il risultato arriva come un messaggio qualunque dell'adapter, letto da `pump` (`AdapterEvent::SessionStartResult`): un agente lento non ferma mai il thread dell'hub.

- **Provenienza.** Prima di applicare un `sessionStartResult` l'hub verifica che l'operazione sia in corso su quell'adapter e che il descrittore nomini il progetto dell'operazione, un runtime di quell'adapter e una sessione che non conosce già. Una violazione sospende le decisioni remote dell'adapter (AD-019) e chiude il comando come `outcomeUnknown` con `noAcknowledgement`. Un risultato per un'operazione che non è in corso fa perdere l'adapter, come un evento per una sessione non collegata.
- **Catalogo.** Il descrittore si applica come una discovery ristretta a quella sola sessione: un nuovo `RegistryEvent::SessionDeclared` crea la sessione — e con lei progetto e runtime, se mancano — senza toccare le altre. Se una discovery l'ha già dichiarata (l'adapter manda un `discoveryHint` appena la sessione esiste), non cambia nulla e non si scrive, come per una discovery identica. Subito dopo l'hub collega la sessione (`attach`).
- **Comando.** Un nuovo `CommandEvent::StartResolved { commandId, sessionId, outcome }` porta `dispatched` a `succeeded`, `failed` o `outcomeUnknown` e conserva l'identificatore Totum della sessione, che ricevuta e consultazione riportano. I due eventi, del catalogo e del comando, vanno in un solo `append`: o entrambi o nessuno.
- **Pubblicazione.** La sessione nuova produce un `sessionUpdate` a revisione 0, con destinazione la sessione e il suo progetto, visibile a chi ha `hub` o `project:<id>`; da lì in avanti vive come ogni altra. Le ricevute, come oggi, non entrano nello stream.
- **Perdita e riavvio.** Un adapter che si perde con un avvio `dispatched` chiude subito quel comando come `outcomeUnknown` con `connectionLost`; l'hub tiene in memoria gli avvii in corso per adapter. All'avvio valgono le regole di D8 P4: `accepted` diventa `cancelled`, `dispatched` diventa `outcomeUnknown`. Una sessione nata e non più ridichiarata non si inventa.
- **Replay.** `SCHEMA_VERSION` invariato in entrambi i domini, come per `AdapterLost`: un journal con i nuovi eventi non si rilegge con un daemon precedente e non esiste downgrade.
- **Log (D16).** `session.started` (info), `session.start_failed` e `session.start_uncertain` (warn), con controller, adapter, progetto e sessione: mai il percorso né il prompt.
- **Conversazione.** L'endpoint locale e il canale TLS accettano `startSession` e `listProjects` soltanto a stream aperto, con le regole di M3; una ricevuta di rifiuto dell'autorizzazione non chiude la connessione.

## Adapter

### Adapter di riferimento

Una modalità nuova, `start`: l'hello e il runtime dichiarano `startTask` e la discovery è quella di `normal`. Il comportamento dipende dal progetto dell'operazione. `proj.alpha` riesce: accetta, poi conclude `started` con una sessione nuova in `working`, che poco dopo chiede un'approvazione. `proj.refuse` risponde `operationRejected`; `proj.fail` conclude `failed` senza sessione; `proj.stray` conclude `started` nominando un altro progetto; `proj.slow` accetta e non conclude mai. Le altre modalità non cambiano.

### ACP: Gemini CLI e gli altri profili

In questo programma è l'adapter che implementa l'operazione, per `gemini` e per i profili successivi. `session/new` e `session/prompt` non hanno una capability da annunciare: fanno parte del protocollo base, diversamente da `session/load`, `session/resume` e `session/list`.

- **Capacità.** `startTask` entra in `ADAPTER_CAPABILITIES` ed esce da `UNAVAILABLE_CAPABILITIES`. Il runtime la dichiara soltanto con l'agente pronto — `initialize` risposto, figlio vivo, nessuna autenticazione richiesta — altrimenti resta assente e `health.detail` lo dice.
- **Accettazione.** L'adapter risponde entro i due secondi senza creare nulla. Rifiuta con `targetUnavailable` se l'agente non c'è, con `invalidPayload` se `cwd` non sta sotto la radice osservata o il prompt è fuori limite, con `requestExpired` se l'operazione è scaduta.
- **Creazione.** `session/new` con il `cwd` ricevuto e `mcpServers: []`, entro dieci secondi. Una risposta d'errore — per esempio `auth_required` — è `failed` senza sessione, e un agente che chiede l'autenticazione rende il runtime `degraded`. Nessuna risposta, o il figlio perso, è `outcomeUnknown` con `noAcknowledgement` oppure `connectionLost`, sempre senza sessione.
- **Sessione.** La voce nasce già collegata all'agente, in modalità `managed` — una sessione creata per conto di un controller; è il primo uso di quel valore — con il `projectId` dell'operazione al posto di quello ricavato dal percorso, in stato `unknown`. Un `discoveryHint` la rende visibile subito.
- **Primo prompt ed esito.** `session/prompt` con un solo blocco di testo. Una scrittura fallita è `failed`, con la sessione dichiarata in `error`. Poi l'adapter attende al più dieci secondi: il primo `session/update` del turno, o la risposta del prompt, è `started`; un errore JSON-RPC al prompt è `failed`, con la sessione in `error`; nessun segno è `outcomeUnknown` con `runtimeUnobservable`, perché ACP non ha una ricevuta d'accettazione di un prompt, con la sessione dichiarata in `unknown`.
- **Prima dell'`attach`.** L'adapter non invia `sessionEvent` né `requestRaised` per la sessione nuova finché l'hub non l'ha collegata: fino a quel momento ne aggiorna lo stato al proprio interno e tiene in sospeso le richieste dell'agente, senza far correre la scadenza delle decisioni. Dopo l'`attach` la sessione è come le altre: approvazioni, input, `reply` e `stop` valgono senza cambiamenti.
- **Discovery e perdita.** L'adapter dichiara la sessione in ogni discovery successiva, finché vive, anche quando l'agente non annuncia `session/list`, come Gemini CLI oggi. Alla perdita del figlio passa `unknown` e, non più dichiarata, `offline`: dopo un riavvio l'adapter non ne conosce l'identificatore e non la ricarica.

### ZCode

Il crate parla con `app-server` soltanto `session/list`, `session/resume`, `session/subscribe`, `session/send` e `session/stop`: non ha un metodo che crea sessioni, e nessuna prova ne esercita uno. Il bundle installato, verificato il 18 dicembre 2026 sui soli nomi dei metodi, espone nella tabella di `app-server` anche `session/create`, che accetta un `sessionId` proposto dal client. La forma completa dei parametri — cartella, prompt, tipo di sessione, e se `session/list` poi la elenca — non è documentata nel repository. L'incremento si apre dopo una prova dal vivo del proprietario che la fissa; fino ad allora `startTask` resta assente con `notImplemented`.

### Claude Code: fuori perimetro in questo incremento

Non esiste oggi un percorso verificato e sicuro per avviare `claude` per conto di un telefono.

- L'adapter non parla con Claude Code: lo osserva con gli hook. L'unico avvio di un processo è il `--resume` di M6.2, che consegna un prompt a una sessione **già in corso** e vive al più dieci secondi sotto PTY, poi chiude il figlio. Una sessione nuova esigerebbe un PTY di lunga vita tenuto dall'adapter, con l'uscita drenata e scartata.
- In una cartella non ancora fidata Claude Code apre il dialogo di fiducia nel terminale. Andare avanti significherebbe rispondere al posto dell'utente oppure saltare i permessi, e Totum non fa né l'uno né l'altro.
- La vita di quel processo — un figlio orfano alla caduta dell'adapter o del daemon, il segnale alla chiusura del PTY — non è provata, e le parti con PTY esistono soltanto su macOS e Linux.

`startTask` resta assente con `notImplemented`. Un incremento separato, con una verifica dal vivo del proprietario, potrà riproporlo a condizioni esplicite: cartella già fidata dall'utente, nessuna opzione sui permessi, PTY di lunga vita con uscita scartata e figlio arrestato insieme all'adapter.

## Applicazione desktop

Descrizione del comportamento; l'implementazione è N6, attuata il 19 dicembre 2026, e com'è fatta sta in [desktop.md](desktop.md), nella sezione «N6 — Projects».

- **Dove.** Una sezione «Projects» nella finestra delle impostazioni di DA4, raggiungibile anche dalla barra laterale di Connections: «Folders phones can start agents in». L'elenco mostra etichetta e percorso — che sul computer dell'utente si può vedere — con «Add…», che apre il selettore di cartelle del sistema, e «Remove».
- **Come scrive.** Da N7, con il daemon in esecuzione, la pagina usa la superficie A: `addProject` e `removeProject`, serviti dal thread dell'hub, con effetto subito e senza riavvio. Con il daemon fermo vale lo schema di DA4: modifica `projects.json` con le funzioni della libreria usate da `totum projects`, sotto lock, e vale dal prossimo avvio. L'app non riscrive mai il file e non crea la radice di stato; il foglio e la riga dicono che la modifica vale dal prossimo avvio soltanto quando il daemon è fermo.
- **Avvisi.** L'app conosce la radice osservata che ha scritto in `adapters.json` per ciascun agente (DA4b): per una cartella fuori da quella radice avverte che da lì quell'agente non potrà essere avviato. Sulla pagina Agents la riga di un agente il cui runtime dichiara `startTask` può dire «Can start sessions».
- **Mai sul telefono.** Il percorso resta nell'applicazione: al telefono arrivano soltanto identificativo ed etichetta.

## Piano a incrementi

Ogni incremento è una PR che si apre dopo il merge della precedente; N4, N5 e N6 dipendono da N3 ma non l'uno dall'altro. Nessuna dipendenza nuova, `Cargo.lock` invariato, test del perimetro invariato. Le prove di accettazione si scrivono prima dell'implementazione e non si toccano.

| Incremento | Contenuto | Prove |
| --- | --- | --- |
| **N1 — Contratto** | I tipi delle superfici B e C, `sessionId` nella ricevuta, `ControllerAction`, fixture | `crates/totum-contract/tests/n1_acceptance.rs`, `n1_wire.rs` |
| **N2 — Amministrazione** | `projects.json` in `administration`, registro schema 4 con `actions`, `--actions`, `controllerList`, comandi `totum projects` | unitarie in `administration`; `crates/totum-daemon/tests/n2_projects.rs`; `crates/totum-cli/tests/n2_commands.rs` |
| **N3 — Hub e daemon** | `Hub::start_session` e l'elenco dei progetti, `authz`, eventi del journal, risultato asincrono nell'host, endpoint e canale, modalità `start` dell'adapter di riferimento | `crates/totum-reference-adapter/tests/n3_hub.rs`; `src/channel/tests.rs`; `crates/totum-daemon/tests/n3_resident.rs` |
| **N4 — Adapter ACP** | L'operazione in `totum-adapter-acp` e l'ammissione dell'adapter nella tabella chiusa di `adapters.json` (`gemini-cli`/`acp`), che AD-056 lasciava a un passo successivo. Attuato il 19 dicembre 2026 | `crates/totum-adapter-acp/tests/acp_flow.rs`; `tests/live.rs`, ignorata in CI |
| **N5 — Altri adapter** | ZCode dopo la verifica dal vivo; Claude Code soltanto con una decisione separata | prova dal vivo ignorata in CI per ZCode |
| **N6 — App** | La sezione Projects. Attuato il 19 dicembre 2026 | `apps/desktop/src-tauri/tests/projects.rs` e prove del frontend |
| **N7 — A daemon acceso** (domanda 2) | `listLocalProjects`, `addProject`, `removeProject` sulla superficie A, eseguiti dal thread dell'hub come la revoca di D14; `totum projects` e la pagina Projects passano dal daemon. Attuato il 19 dicembre 2026 | `crates/totum-contract/tests/n7_acceptance.rs`; `admin/tests.rs`; `crates/totum-daemon/tests/n7_projects_live.rs`; `crates/totum-cli/tests/n7_commands.rs`; `apps/desktop/src-tauri/tests/projects_live.rs` |

### Le prove di ciascuno

- **N1.** Andata e ritorno dei cinque tipi sulla superficie giusta e tipo sconosciuto sulle altre; `correlationId` obbligatorio in `projectList` e vietato altrove; prompt vuoto, oltre 4096 caratteri o con caratteri di controllo; `cwd` relativo, vuoto, oltre 4096 byte o con NUL; più di 64 progetti o 16 agenti, voci e agenti ripetuti o fuori ordine; `session` obbligatoria con `started`; `sessionId` in una ricevuta di uno stato non finale; `ControllerAction` e il suo nome wire; versione che resta `1.0`; nessun panico su documenti troncati o alterati.
- **N2.** Percorso canonico e identificativo deterministico; la stessa cartella due volte non cambia nulla; un identificativo già presente per un altro percorso è rifiutato; `add` senza `--confirm` esce con 1 senza scrivere e con `--confirm` scrive e pubblica `projectChanged`; `remove`; modifica rifiutata con il lock detenuto; file illeggibile che ferma il residente con codice 1 nominando il file; registro schema 3 letto con `actions` vuoto e riscritto in schema 4; `--actions` che richiede `--confirm`; grant fissi di `local-test` invariati; `welcome` senza `actions` quando è vuoto.
- **N3.** Con l'adapter di riferimento in modalità `start`: da `accepted` a `dispatched` a `succeeded`, ricevuta con `sessionId`, `sessionUpdate` della sessione nuova con il `projectId` dell'operazione e modalità `managed`, sessione nel catalogo; `confirmationRequired` senza conferma e nulla di journalato; azione, progetto e classe non concessi, con la stessa ricevuta per un progetto sconosciuto e per uno non concesso quando il controller non ha `hub`; `invalidPayload`, `targetUnavailable` e `unsupportedCapability` non registrati; `rateLimited` al secondo avvio; idempotenza con lo stesso payload, conflitto con un payload diverso o un altro controller; rifiuto, `failed` e `outcomeUnknown` dell'adapter; descrittore di un altro progetto che sospende l'adapter; adapter perso con l'avvio in corso; riapertura con `accepted` che diventa `cancelled` e `dispatched` che diventa `outcomeUnknown`; replay che ricostruisce le stesse ricevute; `listProjects` filtrato, ordinato e troncato; un `startSession` con un campo `path` sentinella ignorato e il `cwd` inviato uguale a quello dell'elenco; percorso e prompt sentinella assenti dal journal, dai log e dai messaggi dell'hub verso il controller; nel journal resta il solo digest del prompt. Sul canale, con TLS reale e un controller con l'azione: avvio dal percorso del telefono, vista dal vivo, consultazione dopo una riconnessione; un controller senza l'azione riceve `permissionDenied` e un elenco vuoto. Con il binario residente, un avvio dal canale fino alla ricevuta finale.
- **N4.** Con l'agente finto: `startTask` dichiarato con l'agente pronto e assente senza; `session/new` con il `cwd` ricevuto e `mcpServers: []`, poi `session/prompt` con un solo blocco di testo e `started` con il `projectId` dell'operazione; `cwd` fuori dalla radice, agente assente e operazione scaduta rifiutati; `auth_required` che rende il runtime `degraded`; `session/new` senza risposta; scrittura del prompt fallita; nessun segno entro la scadenza; prompt respinto; nessun `sessionEvent` né `requestRaised` prima dell'`attach`; approvazione, input, `reply` e `stop` sulla sessione nuova; sessione presente nelle discovery successive; figlio perso e poi `offline`; prompt e titolo sentinella che non raggiungono mai l'hub. Dal vivo, ignorata: Gemini CLI reale in una radice temporanea, avvio dal canale.
- **N6.** Aggiunta, elenco e rimozione con la libreria vera su una radice temporanea; sequenza ferma → modifica → avvia con un daemon vero; avviso per una cartella fuori dalla radice osservata; elenco, foglio e rimozione nel frontend.
- **N7.** Nomi wire, correlazione, campi sconosciuti e limiti dei sette tipi sulla superficie A, `listProjects` del controller assente da `admin`; le tre richieste senza collegamento ricevono `unavailable`; con il «thread dell'hub» della prova l'elenco si legge, l'aggiunta e la rimozione passano dalle funzioni della libreria, la conferma che manca e la cartella che non c'è non scrivono, e la traccia è `admin.changed` col solo identificativo; con il binario residente la CLI cambia l'elenco a daemon acceso senza riavvio, un telefono già collegato al canale vede la cartella nuova e da lì nasce una sessione, il journal conserva il solo identificativo e da fermo i comandi tornano al file; nell'applicazione le modifiche a daemon acceso non fermano il daemon.

**Accettazione del programma.** `fmt --check`, `clippy` con warning come errori, `test --locked` e `build --locked` verdi e CI verde a ogni incremento; `git diff --check`. Prova a mano del proprietario, alla fine: `totum projects add`, grant con `--actions startSession --confirm`, avvio di una sessione Gemini dal telefono, stato che cambia, un'approvazione decisa dal telefono, e un log senza percorso né prompt.

## Domande aperte

1. **Identità di progetto.** Le sessioni nate da Totum portano l'identificativo dell'elenco, quelle osservate nel terminale quello dell'adapter: due identificativi per la stessa cartella. Si unifica ora, con una funzione unica del contratto che ricavi l'identificativo dal percorso per tutti gli adapter, o dopo? **Raccomandazione: dopo**, in un incremento dedicato: tocca i tre adapter e la regola per cui una sessione non cambia progetto nel catalogo.
2. **Elenco dei progetti a daemon acceso.** Qui vale «ferma, modifica, riavvia», come DA4. Serve anche la gestione dal vivo sulla superficie A, come la revoca di D14? **Raccomandazione: sì, ma come N7, un incremento separato**: il percorso a freddo è più piccolo e coerente con D10, e riavviare il daemon interrompe le sessioni avviate dal telefono. **Decisa dal proprietario: sì, come incremento separato; attuata con N7 il 19 dicembre 2026.**
3. **`local-test` e CLI.** I grant fissi di `local-test` restano senza `startSession`, quindi dalla CLI locale non si avvia nulla. Serve un `totum start`? **Raccomandazione: no** in questo programma: le prove passano dall'hub in libreria e dal canale TLS, e la verifica che conta è quella col telefono.
4. **Il primo prompt nel journal.** Per l'idempotenza va il digest SHA-256, non il testo. Oggi il testo di `reply` sta invece nel journal in chiaro: si uniforma anche `reply`? **Raccomandazione: sì, in un incremento separato**, soltanto in avanti e senza migrazione.
5. **Un solo avvio in corso per controller.** Il secondo, prima che il primo sia concluso, riceve `rateLimited`. Va bene, o si preferisce consentirne diversi? **Raccomandazione: uno**, perché ogni avvio mette al lavoro un agente e il telefono segue una cosa alla volta.
6. **L'elenco dei progetti sul telefono.** Arriva con una richiesta (`listProjects`), non come documento dello stream. **Raccomandazione: la richiesta**, perché un documento stream nuovo raggiungerebbe anche i telefoni con una versione precedente, che lo rifiutano.
7. **`welcome` e il client Flutter.** `grants.actions` entra nel frame `welcome` per i controller che hanno l'azione: l'app privata deve tollerare il campo. **Raccomandazione: verificarlo con l'app prima di N6**; il campo si scrive soltanto quando non è vuoto.
8. **ZCode.** `session/create` esiste nel bundle installato, ma i parametri non sono documentati nel repository. **Raccomandazione: prova dal vivo del proprietario** — creare una sessione in una cartella data con un prompt e ritrovarla in `session/list` — prima di aprire N5.
9. **Claude Code.** Resta fuori perimetro in questo incremento. **Raccomandazione: confermarlo**, e non aprire l'incremento separato finché non esiste un modo di superare il dialogo di fiducia che non risponda al posto dell'utente.

## Esito dell'implementazione

### N1 — 18 dicembre 2026

Il contratto è nel crate `totum-contract`. Le prove sono state scritte prima dell'implementazione: 11 di accettazione in `crates/totum-contract/tests/n1_acceptance.rs`, mai più toccate, e 12 di complemento in `n1_wire.rs`, ritoccate dopo l'implementazione soltanto nella forma — import rimossi, il puntatore del descrittore nel costruttore tipizzato, un deref segnalato da `clippy` — senza cambiare alcuna asserzione; più nove fixture nuove (otto valide in `valid/`, una rifiutata in `invalid/`). Nessuna dipendenza nuova, `Cargo.lock` e test del perimetro invariati; `KNOWN_CAPABILITIES` e le versioni non cambiano. Degli altri crate si adeguano soltanto i cinque letterali di `CommandReceipt` del daemon, che ora hanno il campo `sessionId`, sempre `None` fino a N3.

Scelte che la specifica lasciava aperte, tutte invisibili sul filo:

- **`cwd` «assoluto».** La regola è la stessa su ogni piattaforma e non usa `Path::is_absolute`, che dipende dal sistema ospite: valgono la radice `/` di Unix, un disco di Windows (`C:\` oppure `C:/`) e un percorso UNC; sono rifiutati un percorso senza radice, uno relativo a un disco (`C:relative`) e uno ancorato al disco corrente (`\radice`). È la regola già usata per il percorso del binario nell'avvio automatico di D3 P9, e fa sì che le fixture valgano sui tre sistemi; la verifica che conta resta quella dell'adapter, che `cwd` lo vuole sotto la propria radice osservata.
- **Il descrittore dietro un puntatore.** `session` in `sessionStartResult` è `Option<Box<SessionDescriptor>>`: un messaggio dell'adapter contiene un corpo, e il descrittore è il più grande fra i corpi, quindi senza il puntatore crescerebbero tutti i messaggi dell'adapter. Sul filo non cambia nulla.
- **Il rifiuto nomina il campo.** I limiti e i vincoli di una voce di `projectList` sono riportati su `projects` (ordine, ripetizioni, identificativi), `projects.label` e `projects.agents`, con la convenzione già usata dai record del log di D16; `cwd` e `prompt` sul proprio campo; `sessionId` della ricevuta su `sessionId`.
- **I campi sconosciuti si ignorano.** Come nel resto delle superfici B e C, e come dice la specifica per il `path` di `startSession`: `listProjects` non ha campi, ma un campo sconosciuto non è rifiutato, soltanto ignorato e non riscritto.

Una nota per N3, che il contratto non risolve: un `projectList` con 64 voci può superare da solo il limite di 64 KiB di un messaggio — nel caso peggiore di identificativi di 128 byte, etichette di 256 caratteri e 16 agenti per voce arriva a oltre 200 KiB, e con valori usuali resta di pochi KiB. L'hub che compone l'elenco dovrà accorciarlo finché sta in un messaggio e dichiarare `truncated`, come fa `logRecords` con i record; nessun limite in byte è stato aggiunto al contratto.

Nessun adapter e nessuna parte dell'hub cambiano: un `sessionStart` che oggi raggiungesse un adapter seguirebbe il percorso dei messaggi inattesi dell'hub proprio di ciascuno, ed è la regola di N3 — l'host non lo manda a un adapter che non ha dichiarato `startTask` — a garantire che nessuno lo riceva prima di allora.

### N2 — 18 dicembre 2026

L'amministrazione è nel crate `totum-daemon` — il modulo `administration::projects` e il registro dei controller — con una sola aggiunta al contratto: `actions` in una voce di `controllerList` sulla superficie A. Nessun adapter, nessuna parte dell'hub e nessun tipo della superficie B o C cambiano: concedere l'azione, risolvere un progetto in un percorso e spedire un `sessionStart` restano N3.

Le prove di accettazione sono state scritte prima dell'implementazione e non sono più state toccate nelle asserzioni: 9 in `crates/totum-daemon/tests/n2_projects.rs` e 7 in `crates/totum-cli/tests/n2_commands.rs`. Dopo la prima esecuzione si sono corretti soltanto errori dell'attrezzatura di prova — la pagina massima del journal è di 16 record, un indice sbagliato in un vettore di argomenti, un lock tenuto oltre un ciclo — e un prestito superfluo segnalato da `clippy`. Le prove unitarie, scritte con l'implementazione: 6 in `administration::projects`, 2 in `administration`, 2 nel registro, 1 in `admin::manage`, 1 in `channel::contact` e 1 in `diagnostics::events`; di complemento, 5 in `crates/totum-contract/tests/n2_wire.rs` per il campo della superficie A. Tre prove esistenti sono state adeguate allo schema corrente, com'era già avvenuto per lo schema 3: la prova di libreria del registro che fissava la versione scritta e le due di `d13_registry.rs`; il costruttore di grant di `d10_admin.rs` porta l'insieme delle azioni, vuoto. Nessuna dipendenza nuova, `Cargo.lock` e test del perimetro invariati; dell'applicazione desktop cambiano soltanto due letterali di prova del `ControllerView`, che ora ha il campo `actions`.

Scelte che la specifica lasciava aperte, tutte fuori dal filo o additive:

- **`--actions` sostituisce, come gli altri insiemi.** `totum controllers grants` è da D10 il comando che fissa l'intero insieme dei grant; `--actions <lista>` segue `--destinations` e `--kinds`: ometterlo toglie ogni azione, che è una riduzione e non chiede conferma, indicarlo per un controller che non l'ha è un ampliamento e la chiede. Un'azione sconosciuta è un uso non valido, deciso prima dello stato.
- **La stessa cartella non cambia nulla, anche con un'altra etichetta.** «Aggiungere due volte la stessa cartella non cambia nulla» vale letteralmente: per cambiare l'etichetta si toglie la voce e si riaggiunge. Una seconda aggiunta non fa avanzare la revisione, non pubblica eventi e non chiede conferma.
- **Lettura con rigore.** Oltre ai campi esatti, un documento è rifiutato se un identificativo non è quello del proprio percorso — è il caso dell'identificativo già presente per un altro percorso —, se il percorso non è assoluto e canonico nella forma, se l'etichetta non rispetta la regola del contratto, se la revisione è nulla (un documento esiste soltanto dopo una modifica) o se i progetti sono oltre 64. I dettagli dei rifiuti di lettura nominano l'identificativo, mai il percorso.
- **Canonico significa risolto dal file system.** `resolve_directory` usa `canonicalize`: un collegamento, un `.` o un `..` portano alla stessa cartella e quindi allo stesso identificativo; su Windows la forma verbatim restituita dal sistema (`\\?\`) è riportata a quella normale. La cartella deve esistere ed essere una cartella. Il nome della cartella, quando vale da etichetta, deve potersi mostrare: altrimenti serve `--label`.
- **Limite di lettura di `projects.json`.** I documenti dell'amministrazione si leggono entro 64 KiB, ma un elenco completo — 64 percorsi che nel JSON si allungano e 64 etichette — può superarli: `projects.json` si legge entro 2 MiB, che copre il caso peggiore (sotto 1,7 MiB). Gli altri file restano al limite di D10.
- **`projectChanged` ha la destinazione del progetto.** L'evento porta `project` e `change` come la specifica chiede e viaggia con destinazione `project:<id>`: lo riceve chi ha `hub` oppure `project:<id>`, come ogni evento di progetto (AD-031), non chi non ha nulla a che fare con quel progetto. Nel log, `admin.changed` porta l'identificativo nel campo `project`.
- **Il residente legge `projects.json` all'avvio, prima dell'hub.** È la prova richiesta («ferma il residente con codice 1 nominando il file»): un documento inutilizzabile, di schema futuro o con protezioni errate ferma l'avvio e non viene riparato. In N2 la lettura è soltanto il cancello dell'avvio; l'elenco diventa dell'hub in N3, che ne sarà l'unico proprietario.
- **La migrazione del registro resta quella di AD-042, estesa.** All'avvio sotto lock sono riscritti in schema 4 sia un registro schema 3 sia uno schema 2, che AD-042 già riscriveva: non cambiare quest'ultimo sarebbe stata una regressione silenziosa di una decisione registrata. Un documento schema 2 o 3 che portasse `actions` è un rifiuto, non una migrazione implicita.
- **L'elenco resta nel file anche vuoto.** Togliere l'ultimo progetto lascia `projects.json` con `projects` vuoto e la revisione avanzata, come `agents disable` fa con `adapters.json`; il file assente continua a valere nessun progetto.

L'elenco locale prende i suoi limiti dalle costanti del contratto — 64 progetti come un `projectList`, 4096 byte come la `cwd` di un `sessionStart`, 256 caratteri come le etichette — così ciò che si registra si può sempre mostrare al telefono e spedire all'adapter. Un percorso relativo, una cartella che non c'è o un'etichetta fuori regola escono con 1 come il programma di un adapter, non con 2: sono rifiuti dell'operazione, decisi dall'amministrazione prima di scrivere.

Il 19 dicembre 2026, dalla CI su Windows: le sei prove unitarie di `administration::projects` costruivano i percorsi come testo Unix (`/Users/x/…`) e `Project::new` li rifiutava su Windows, dove `Path` non li riconosce come assoluti. La regola resta quella voluta — la forma canonica è quella del file system su cui `resolve_directory` registra la cartella, e un percorso Unix non è canonico su Windows — e sono cambiate le prove: i percorsi si costruiscono con i separatori della piattaforma corrente, `/` su Unix e `C:\` su Windows, e il documento atteso codifica il percorso con `serde_json`. Nessuna asserzione cambia. Una settima prova, soltanto su Windows, fissa come canoniche le forme che il file system di lì restituisce — `C:\`, un percorso su disco, un percorso UNC — e come non canoniche quelle che solo `Path` considera equivalenti o che non hanno radice.

### N3 — 19 dicembre 2026

L'hub e il daemon sono nel crate `totum-daemon`, con l'adapter di riferimento nel proprio crate. `Hub::start_session` e `Hub::list_projects` seguono l'ordine della sezione «Hub e journal»; `authz` guadagna le azioni nel grant, `authorize_start` e il token `StartAuthorization`; `command_dispatch` riusa identificativi, ricevute, consultazione, idempotenza e riconciliazione con la nuova `StartSubmission` e `CommandEvent::StartResolved`; il catalogo apprende la sessione nata con `RegistryEvent::SessionDeclared`; l'host consegna l'esito asincrono come `AdapterEvent::SessionStartResult` e rifiuta di mandare un `sessionStart` a un adapter che non ha dichiarato `startTask`; l'endpoint locale e il canale TLS accettano `startSession` e `listProjects` a stream aperto; il residente consegna all'hub l'elenco letto all'avvio e scrive nel log `session.started`, `session.start_failed` e `session.start_uncertain`.

Le prove di accettazione sono state scritte prima dell'implementazione: 12 in `crates/totum-reference-adapter/tests/n3_hub.rs`, 3 sul canale in `src/channel/tests.rs` con TLS reale e 1 di processo in `crates/totum-daemon/tests/n3_resident.rs` con il binario residente. Dopo la prima esecuzione si sono corretti soltanto errori dell'attrezzatura di prova — un campo `version` scritto come testo, un'attesa che rimetteva in coda ciò che leggeva e non leggeva più dal socket, helper che scartano le consegne dal vivo mentre attendono una risposta, un secondo avvio lanciato mentre il primo era in corso — e due ipotesi sbagliate della prova, non del codice: l'ordine dell'elenco è per `projectId` e non per nome della cartella, e la vista di una sessione nata va cercata nella *prima* pubblicazione, perché al collegamento la sessione chiede subito un'approvazione e lo stesso giro di lettura può averla già applicata. A una prova è stata aggiunta, dopo un difetto trovato sul percorso reale, l'asserzione che la discovery successiva all'avvio non perde l'adapter e non si journala. Nessuna asserzione è stata rimossa o indebolita. Le prove unitarie, scritte con l'implementazione: 5 in `command_dispatch`, 2 in `authz`, 1 nel `registry`, 1 nell'`hub` — il risultato per una sessione che una discovery ha già dichiarato —, 3 nel servizio dell'endpoint locale e 1 nella traduzione sul filo; due prove esistenti sono state estese — i rifiuti dell'autorizzazione in `controller::wire` e la tabella dei codici in `diagnostics::events`. Dell'applicazione desktop non cambia nulla: la sezione Projects è N6. Nessuna dipendenza nuova, `Cargo.lock` e test del perimetro invariati.

Scelte che la specifica lasciava aperte, tutte invisibili sul filo o additive:

- **`Submission` come enumerazione non etichettata.** Nel journal la parte deduplicabile di un comando è ora o una decisione o un avvio: le due forme si distinguono dai campi obbligati — una decisione porta `sessionId` e `command`, un avvio `productId`, `projectId` e `promptDigest` — e il documento di una decisione resta byte per byte quello di prima, con `SCHEMA_VERSION` a 1: un journal scritto prima si rilegge senza migrazione, e un journal con un avvio non si rilegge con un daemon precedente, come per `AdapterLost`.
- **Un «avvio in corso» è un comando `dispatched`.** È il limite di uno per controller: un comando `accepted` la cui consegna non ha avuto risposta entro i due secondi non è un avvio in corso, perché l'adapter non ha accettato nulla, e un controller non resta bloccato fino al riavvio da un adapter che non risponde; quel comando resta `accepted` e la riapertura lo chiude come `cancelled`, come per le decisioni.
- **I rifiuti non registrati portano un dettaglio redatto.** `invalidPayload` distingue `projectNotListed` da `productAmbiguous`, `targetUnavailable` porta `productUnavailable`, `unsupportedCapability` `startTaskUnavailable` e `rateLimited` `startInProgress`: nomi fissi, senza identificativi, come i dettagli dei rifiuti dell'autorizzazione. I primi due non sono riprovabili, gli altri sì.
- **`listProjects` è già entro un messaggio.** Com'era stato lasciato aperto in N1, l'hub accorcia l'elenco dal fondo finché sta in 64 KiB meno un margine di 1024 byte per l'involucro, e lo dichiara con `truncated`; gli agenti sono al più 16, i primi in ordine. Il progetto è elencato con l'etichetta dell'elenco — quella scelta localmente o il nome della cartella —, perché è ciò che il telefono deve mostrare.
- **Il progetto creato da un avvio nasce senza etichetta nel catalogo.** Il `ProjectRecord` del catalogo non è ciò che il telefono vede, che viene dall'elenco locale; senza etichetta, la discovery con cui l'adapter ridichiara la sessione nata e il suo progetto non cambia nulla e non si journala, come per una discovery identica.
- **«Una sessione che non conosce già» ammette la dichiarazione identica.** Una discovery può dichiarare la sessione nata prima che il risultato arrivi; se i riferimenti sono gli stessi — progetto, runtime ed esecuzione — non cambia nulla e non si scrive, la ricevuta finale nomina comunque quella sessione e la sua vista non si ripubblica, perché la discovery l'ha già pubblicata alla stessa revisione zero. È una violazione soltanto se il catalogo la conosce con altri riferimenti, o se il descrittore nomina un runtime che appartiene a un altro adapter.
- **Le capability dichiarate dalla sessione nata si verificano come quelle di una discovery.** L'host le controlla contro l'handshake prima che la sessione entri nel catalogo: una capability che l'adapter non aveva dichiarato nell'hello perde l'adapter, come una discovery che lo facesse.
- **Il risultato per un'operazione non in corso fa perdere l'adapter** (`HubError::StartNotInProgress`), «come un evento per una sessione non collegata»: l'hub lo verifica, perché solo lui sa quali avvii sono in corso; un risultato che precede l'accettazione rifiuta la consegna come per le operazioni.
- **Gli eventi del log restano in memoria finché il giro non li ritira.** L'hub produce `SessionStarted`, `SessionStartFailed` e `SessionStartUncertain`; il supervisore li ritira con `Hub::take_log_events` a giro concluso e li affida al log fuori da ogni percorso che può bloccare l'hub, con gli altri eventi di D16.
- **L'adapter di riferimento riconosce il progetto dalla cartella.** La specifica nomina `proj.alpha` e gli altri, ma l'identificativo dell'elenco locale è `prj.` più 16 esadecimali e non può essere scelto dalla prova: l'adapter guarda l'ultima cartella di `cwd`, e la prova registra cartelle con quei nomi. Due progetti in più rispetto alla specifica, necessari alle prove «`outcomeUnknown` dell'adapter» e «adapter perso con l'avvio in corso»: `proj.uncertain`, che conclude con esito incerto, e `proj.crash`, che accetta ed esce. La modalità accetta un registro facoltativo, dove l'adapter scrive ogni `sessionStart` ricevuto: è il secondo file che il riferimento tocca, e serve alla prova per confrontare il `cwd` con quello dell'elenco senza che l'hub lo conservi.

Un difetto trovato dalle prove e corretto: la discovery successiva a un avvio ridichiara la sessione nata ma non il suo progetto, e il contratto rifiuta una sessione che nomina un progetto ignoto; l'adapter usciva e il residente lo perdeva alla discovery periodica, mezzo minuto dopo l'avvio. Ora la discovery dichiara anche i progetti delle sessioni nate, e la prova lo fissa sul percorso reale. Un secondo, trovato rileggendo il ramo «dichiarazione identica» e non da una prova: lì la ricevuta finale perdeva il `sessionId` di una sessione che pure l'adapter aveva dichiarato; è corretto e lo fissa la prova unitaria dell'hub.

Limiti dichiarati: la prova del binario residente è Unix, come quelle di D13 P5 — su Windows il canale è coperto dalla compilazione e dalle prove di modulo —; l'hub è l'unico a conoscere i percorsi, ma `sessionStart` li porta in chiaro sui canali di standard input e output dell'adapter, come tutto il resto della superficie C; un adapter che dichiarasse il progetto con un'etichetta diversa da quella dell'elenco produce una discovery che cambia il catalogo, journalata una volta per esecuzione.

### N4 — 19 dicembre 2026

L'operazione è nel crate `totum-adapter-acp`: `sessionStart` crea la sessione con `session/new`, la rende visibile con un `discoveryHint`, le manda il primo prompt con `session/prompt` e conclude con `sessionStartResult`; `startTask` entra nell'hello dell'adapter e — dal N4 — nelle capacità del runtime, che la dichiara soltanto con l'agente pronto; `gemini-cli` con prodotto `gemini-cli` e superficie `acp` è ammesso nella tabella chiusa di `administration::adapters`, quindi `totum agents enable gemini-cli --program … --arg … --confirm` lo scrive in `adapters.json` e l'hub residente lo avvia. Nessun tipo del contratto, nessuna parte dell'hub e nessun file di stato cambiano; dell'applicazione desktop non cambia nulla, perché legge le voci di `adapters.json` per nome.

Le prove di accettazione sono state scritte prima dell'implementazione e non sono più state toccate nelle asserzioni: dieci nuove in `crates/totum-adapter-acp/tests/acp_flow.rs` — `startTask` con l'agente pronto, assente senza e assente con l'autenticazione richiesta; `session/new` col `cwd` ricevuto e `mcpServers: []`, poi `session/prompt` con un solo blocco di testo e `started` col progetto dell'operazione e modalità `managed`; `cwd` fuori dalla radice, agente assente o non pronto, operazione scaduta e prompt fuori limite rifiutati senza creare nulla; `auth_required` che rende il runtime `degraded`; `session/new` senza risposta; scrittura del prompt fallita; nessun segno entro la scadenza; prompt respinto; nessun `sessionEvent` né `requestRaised` prima dell'`attach`, col permesso trattenuto oltre la scadenza delle decisioni; approvazione, input, `reply` e `stop` sulla sessione nuova; sessione presente nelle discovery successive, anche senza `session/list`; figlio perso durante l'avvio e dopo, con la sessione a `unknown` e non più dichiarata; prompt e titolo sentinella che non raggiungono mai l'hub — più la prova dal vivo ignorata `live_acp_session_start`, che avvia una sessione dal canale dell'adapter con `TOTUM_ACP_PROMPT`. Dopo la prima esecuzione si è corretto un errore della prova, non del codice: l'asserzione che il dettaglio del rifiuto di `cwd` non nomini il percorso confrontava il testo con il nome della cartella, che era la parola «outside» del dettaglio fisso; ora confronta il percorso. Tre asserzioni di conteggio delle prove di AD-057 in `gemini_hooks.rs` sono state adeguate alla tabella delle capacità assenti — dodici diventa undici, sette diventa sei — senza cambiare alcuna asserzione sulle capacità dichiarate. Le prove unitarie, scritte con l'implementazione: 7 nell'`adapter` (riconoscimento di un `sessionStart` fuori contratto, `startTask` secondo la prontezza dell'agente, sessione nata `managed` che vive col figlio, richiesta trattenuta senza scadenza, avvio scaduto e risposta tardiva, identificativo rappresentabile, rifiuti prima di creare, perdita dell'agente con avvii in corso) e 1 in `acp` (la risposta di `session/new`), 1 in `administration` e 1 nel `resident` per l'ammissione di `gemini-cli`, 1 nella CLI per `totum agents enable gemini-cli`; due prove unitarie esistenti sono state estese — il rifiuto esplicito di un `sessionStart` fuori contratto nell'`adapter` e i nomi ammessi nel `resident` —. Nessuna dipendenza nuova, `Cargo.lock` e test del perimetro invariati.

Scelte che la specifica lasciava aperte, tutte fuori dal filo o additive:

- **L'ordine dei rifiuti è dalla più economica verifica.** Alla ricezione di un `sessionStart` l'adapter controlla prima la scadenza, poi l'agente pronto, poi `cwd` e il prompt: un'operazione scaduta è rifiutata anche senza agente, e nulla di ciò che richiede l'agente viene fatto prima. Un `sessionStart` che il contratto rifiuta già in decodifica — per esempio col prompt oltre i 4 096 caratteri — riceve un `operationRejected` con `invalidPayload` esplicito, come le operazioni, invece di far cadere il canale: prima di N4 un documento di quel tipo non arrivava mai, perché l'operazione non esisteva. Un secondo `sessionStart` con lo stesso `operationId` mentre il primo è in corso è rifiutato con `invalidPayload`: l'hub non lo manda mai, per l'idempotenza dei comandi.
- **Il primo segno del turno è più largo di un aggiornamento di attività.** La specifica nomina «il primo `session/update` del turno, o la risposta del prompt». L'adapter conclude `started` anche a un aggiornamento che non è attività — l'eco del messaggio dell'utente, un aggiornamento di utilizzo — e a una richiesta di permesso che preceda ogni aggiornamento: in tutti questi casi l'agente ha preso il prompt, e trattenerlo per dieci secondi con un permesso aperto aspetterebbe senza ragione.
- **Il figlio perso durante il primo prompt è incerto, con la sessione.** `session/new` senza risposta o col figlio perso è `outcomeUnknown` senza sessione, come dice la specifica; se il figlio si perde dopo che la sessione è nata e prima di ogni segno, l'esito è `outcomeUnknown` con `connectionLost` e la sessione è dichiarata in `unknown`: l'agente l'aveva creata, e il telefono la vede passare a `offline` alla discovery successiva.
- **Una risposta di `session/new` che non nomina una sessione rappresentabile è un fallimento.** Un identificativo vuoto, oltre i 1024 byte o già noto all'adapter — una seconda volta la stessa sessione, o una che `session/list` già elenca — è `failed` senza sessione, con un difetto di protocollo che degrada il runtime fino alla discovery che lo riporta: due sessioni dell'agente non possono condividere un identificativo di Totum. Una risposta tardiva, dopo la scadenza, non crea nulla.
- **Il testo dell'errore dell'agente non si inoltra.** Il dettaglio di un fallimento è fisso: `auth_required` si distingue da un rifiuto generico, ma il `message` di JSON-RPC — che può contenere un percorso o una riga di comando — resta nell'adapter.
- **Gli avvii in corso si tengono per operazione.** L'hub limita a uno gli avvii di un controller, non quelli dell'adapter: due controller possono avviare insieme due sessioni dello stesso agente, e l'adapter tiene lo stato di ciascuna — fase, scadenza, sessione — in una tabella per `operationId`.
- **Una sessione nata da un avvio non ha etichetta di progetto nella discovery.** È la scelta di N3 per il catalogo: la discovery che ridichiara la sessione e il suo progetto non cambia nulla e non si journala. L'etichetta che il telefono vede viene dall'elenco locale.
- **Il runtime dichiara `startTask` anche con un difetto di protocollo.** Le tre condizioni della specifica — `initialize` risposto, figlio vivo, nessuna autenticazione richiesta — sono le sole che tolgono la capacità; un runtime `degraded` per una riga malformata, che l'agente ha comunque risposto e serve, continua a poter avviare sessioni. Con `initialize` senza risposta la salute porta un motivo nuovo: «the agent has not answered initialize yet: it cannot start sessions until it is ready».
- **L'elenco dei nomi ammessi ha una sorgente sola.** I sei messaggi che nominavano `reference`, `claude-code` e `zcode` — tre dell'amministrazione, uno del residente e due della CLI — ora leggono `administration::admitted_names()`, che scrive «reference, claude-code, zcode e gemini-cli» senza virgolette né apici: i messaggi cambiano nella forma, non nel contenuto, e il prossimo adapter entra in un posto solo.

L'agente finto delle prove è cresciuto senza diventare un prodotto: `session/new` recita la scena dell'ultima cartella del `cwd` — in ogni altra cartella la sessione nasce e da lì è una sessione dell'agente, che `session/list` elenca col suo titolo — e una parola chiave nel testo di un prompt sceglie il turno. La scena della scrittura fallita è deterministica su ogni sistema senza codice `unsafe`: l'agente risponde a `session/new` senza l'a capo finale e termina, così l'adapter legge la riga soltanto alla fine dello stream, a processo già uscito, e la scrittura del prompt trova lo standard input senza lettori.

Limiti dichiarati: le prove dell'adapter parlano la superficie C dal lato dell'hub senza il vero hub, che N3 ha provato con l'adapter di riferimento — il percorso completo, con il residente e Gemini CLI, è la prova a mano del proprietario e la prova dal vivo ignorata; la scena della scrittura fallita conta che un processo chiuda i suoi descrittori insieme, come fanno i tre sistemi. Dopo `auth_required` il runtime non avvia più sessioni finché l'adapter riparte, come già non elencava più: l'adapter non autentica mai l'agente.

### N6 — 19 dicembre 2026

La sezione Projects è nell'applicazione desktop, com'è descritta in [desktop.md](desktop.md), «N6 — Projects»: la pagina con l'elenco — etichetta e percorso —, «Add…» con il selettore di cartelle di sistema e il foglio di conferma, «Remove» con la conferma sulla riga; le modifiche passano dallo schema di DA4 — il daemon fermato, `projects.json` scritto sotto lock dalle funzioni della libreria di `totum projects`, il daemon riavviato — e una cartella fuori dalla radice osservata di un adapter porta l'avviso, nel foglio e nell'elenco. Nella tabella «Phones» di Connections un telefono attivo riceve o perde l'azione `startSession`, con un dialogo che dice cosa cambia e che il daemon riparte: è concessa a daemon fermo con la stessa funzione di `totum controllers grants --actions`. Nessun tipo del contratto, nessuna parte dell'hub e nessun file di stato cambiano; nessuna dipendenza nuova, `Cargo.lock` della radice e dell'applicazione e test del perimetro invariati.

Le prove di accettazione sono state scritte prima dell'implementazione: 1 d'integrazione in `apps/desktop/src-tauri/tests/projects.rs`, con il vero `totum-daemon` su una `HOME` temporanea — aggiunta, elenco e rimozione con la libreria vera; ferma → modifica → avvia, a daemon acceso e fermo; l'avviso per una cartella fuori dalla radice osservata — e nel frontend `Projects.test.tsx`, `PhoneStart.test.tsx` e `projects/format.test.ts`, per l'elenco, il foglio e la rimozione. Eseguite per la prima volta con questo incremento, hanno mostrato un difetto del codice, corretto, ed errori dell'attrezzatura di prova, corretti senza indebolire alcuna asserzione.

- **Il difetto.** Una cartella già in elenco, scelta di nuovo col selettore, portava come etichetta il nome della cartella invece di quella dell'elenco, che è ciò che il telefono vede e ciò che la pagina nomina per dire che c'è già.
- **L'arresto ordinato e il lock.** L'arresto chiude il canale amministrativo per primo e rilascia il lock per ultimo; `daemon::stop` torna appena l'endpoint smette di rispondere, e un avvio subito dopo — senza una modifica in mezzo, che prende il lock e lo aspetta — può trovare il lock ancora preso e uscire con 1. La prova, che semina il registro fra un arresto e un avvio, ora prende il lock prima di riavviare. È lo stesso limite del «Restart daemon» di DA2, fuori da questo incremento e registrato in [desktop.md](desktop.md).
- **Il resto dell'attrezzatura.** Il conteggio dei riavvii della prova contava anche l'arresto esplicito che precede la semina del registro: ora è relativo a quello che lo precede. L'elenco è in ordine di identificativo, che dipende dai percorsi e cambia a ogni esecuzione: le righe si cercano per etichetta e il trascritto le stampa in quell'ordine. Il trascritto scriveva i nomi nel formato di `Debug` — `StartSession`, `["startSession"]` — dove la prova padre attende i nomi del filo. A daemon fermo le azioni si leggono dal registro su disco, non dal daemon che non c'è. E la riga finale rilegge la vista, che l'osservatore aggiorna da sé entro un giro.

Le prove unitarie, scritte con l'implementazione: 4 in `projects` — l'avviso per agente e radice, con più adapter e senza `--observe-root`; il confronto per componenti; la cartella scelta, risolta dalla libreria; le viste in camelCase — più una, sola di Unix, per una radice scritta attraverso un collegamento, e 1 in `daemon::error`. Alla prima esecuzione due attese erano sbagliate, non il codice: il dettaglio di un rifiuto è il testo della libreria per intero («progetti non validi: …») e una cartella che non c'è è un errore del file system della libreria, non una voce non valida. Una prova di `daemon::view` è stata estesa ad `actions`, due di `connections` e quattro di `i18n` alla pagina nuova; nel frontend le prove esistenti contano sei pagine della barra laterale e passano le proprietà nuove. I percorsi delle prove sono della piattaforma corrente, come quelle di N2 su Windows: il prefisso verbatim che laggiù `canonicalize` restituisce è tolto come fa la libreria, e i programmi degli adapter di prova sono assoluti su ogni sistema.

Scelte che la specifica lasciava aperte, tutte nell'applicazione o additive:

- **«Can start sessions» sulla pagina Agents non c'è.** `statusReport` porta di un adapter nome, stato, generazione e fallimenti, non le capacità del suo runtime, e dirlo esigerebbe un tipo nuovo della superficie A: fuori da questo incremento. La pagina Projects dice l'inverso — da quali cartelle un agente non può partire — senza toccare il contratto.
- **La cartella si risolve prima della conferma.** Il selettore restituisce un percorso e il processo lo risolve subito con la libreria: il foglio mostra il percorso canonico esatto, l'etichetta e gli avvisi, e soltanto «Add» scrive — e ferma il daemon. Una cartella che la libreria rifiuta — relativa, che non c'è, un file — è rifiutata prima di fermare chiunque; una già in elenco non apre il foglio.
- **Gli avvisi nascono dagli argomenti delle voci di `adapters.json`.** L'applicazione conosce la radice osservata di un adapter soltanto da ciò che ha scritto in DA4b, `--observe-root`: la regola vale per ogni voce che lo porta, compreso l'adapter ACP. Il confronto è per componenti e, quando non basta, sulle forme canoniche, perché la radice può essere scritta attraverso un collegamento. Un documento che non si legge toglie gli avvisi, non l'elenco.
- **L'azione si concede dalla tabella dei telefoni**, con un dialogo per la concessione e uno per la revoca: la prima è un ampliamento e chiede la conferma esplicita, la seconda è una riduzione e chiede soltanto di sapere che il daemon riparte. Il comando rifiuta `local-test`, un telefono revocato e uno sconosciuto prima di fermare chiunque, e una richiesta che nulla cambia non tocca il daemon.
- **Anche togliere una cartella dice che il daemon riparte.** La conferma è sulla riga, come la revoca di un telefono, e nomina il riavvio come il foglio dell'aggiunta: la specifica lo chiede per la conferma della modifica, e togliere riavvia il daemon come aggiungere.

Limiti dichiarati: il selettore di cartelle non ha una prova — apre una finestra di sistema — e la prova a mano del proprietario lo copre; la gestione dell'elenco a daemon acceso è N7, sotto; «Restart daemon» può perdere la corsa col lock di un daemon che si sta ancora fermando, come sopra.

### N7 — 19 dicembre 2026

L'elenco dei progetti consentiti si legge e si cambia con il daemon acceso, sul canale amministrativo, come l'amministrazione dei controller di D14. Il contratto è nel crate `totum-contract` — sezione «Superficie A: l'elenco locale» —; nel crate `totum-daemon` il modulo `admin::projects` serve `listLocalProjects` dal thread della connessione e affida `addProject` e `removeProject` al thread dell'hub, lo stesso `ManageWorker` e lo stesso `Job` della revoca; lì `Administration::add_project` e `remove_project` — le funzioni di N2, con `with_log` per il log del processo e `ProjectApplied::projects` che restituisce l'elenco com'è rimasto scritto — scrivono `projects.json`, pubblicano `projectChanged` e lasciano `admin.changed`, sotto `administration::exclusive`; poi `Hub::replace_projects` consegna l'elenco all'hub, che lo risolve da lì per `listProjects` e `startSession` senza riavvio. La CLI `totum projects [list|add|remove]` passa dal daemon quando risponde e dal file quando è fermo; l'applicazione desktop legge e cambia l'elenco allo stesso modo e lo schema di DA4 resta al daemon fermo. Nessuna dipendenza nuova, `Cargo.lock` della radice e dell'applicazione e test del perimetro invariati.

Le prove: 10 di accettazione del contratto in `crates/totum-contract/tests/n7_acceptance.rs`, con sette fixture nuove; 3 nel modulo `admin` (`admin/tests.rs`) e 2 in `admin::projects`; 1 nell'`hub`; 2 di processo in `crates/totum-daemon/tests/n7_projects_live.rs` e 2 nella CLI in `crates/totum-cli/tests/n7_commands.rs`; nell'applicazione 1 d'integrazione in `apps/desktop/src-tauri/tests/projects_live.rs`, 1 in `daemon::view` e 1 in `daemon::error`. Una prova esistente è stata adeguata al nuovo comportamento, com'era avvenuto per lo schema del registro: la prova di N6 dell'applicazione contava un riavvio del daemon per l'aggiunta e per la rimozione a daemon acceso, e ora pretende che non ce ne sia nessuno; le sue asserzioni sul percorso a daemon fermo — la sequenza ferma → modifica → avvia della concessione dell'azione — restano com'erano.

Scelte che la specifica lasciava aperte:

- **La richiesta di elenco si chiama `listLocalProjects`**, non `listProjects` come diceva la riga del piano: è un altro documento rispetto al `projectList` del controller, perché porta i percorsi, e la prova di accettazione di N1 — che non si tocca — fissa che `listProjects` non esiste sulla superficie `admin`. `localProjectList`, `projectAdded` e `projectRemoved` seguono la nomina di D14 (`controllerList`, `controllerRevoked`).
- **Il percorso rifiutato arriva nel dettaglio, se è quello del client.** Un'aggiunta risolve la cartella con la libreria prima di aprire l'amministrazione: un percorso o un'etichetta rifiutati sono `invalidPayload` col testo della libreria, che può nominare il percorso così com'è stato indicato — è del client, non della radice — e sta in una riga di al più 300 caratteri. Gli altri rifiuti sono categorie, come `controllerError`. La CLI risolve la cartella con la stessa libreria prima di chiedere al daemon, così il rifiuto ha lo stesso testo di `totum projects add` a daemon fermo; il daemon controlla di nuovo.
- **Il log lo scrive l'amministrazione, non il thread.** A daemon fermo `commit_projects` apre e chiude il log della radice sotto lo stesso lock; nel residente quello non si può — l'oggetto del log è del suo thread —, e `Administration::with_log` affida la traccia a quel thread. È lo stesso record `admin.changed` col solo identificativo; la revoca di D14, diversamente, lo scrive il `ManageWorker` con `controller.revoked`.
- **L'elenco torna dall'amministrazione, non si rilegge.** `ProjectApplied` porta l'elenco com'è rimasto scritto, così l'hub lo prende in carico senza una seconda lettura del file; una pubblicazione dell'evento fallita dopo il commit rilegge l'elenco e, se la modifica vi risulta, è l'esito applicato — la regola della revoca.
- **L'attesa del thread dell'hub è di 4 secondi**, entro lo scambio di 5: la modifica scrive due file — l'elenco e il journal — e il thread può essere occupato da un adapter; la revoca conserva i suoi 3.
- **Nell'applicazione il foglio e la riga non parlano del riavvio quando il daemon è acceso**: la modifica ha effetto subito, e «It applies the next time the daemon starts.» resta al daemon fermo.

Limiti dichiarati: la prova di processo è Unix, come quelle di N3 — su Windows il canale è coperto dalla compilazione e dalle prove di modulo —; un telefono già collegato vede la modifica alla richiesta successiva di `listProjects`, non con un evento dello stream, perché `projectChanged` è pubblicato nel journal come gli eventi dell'amministrazione e non passa dal flusso vivo; il selettore di cartelle resta senza prova.
