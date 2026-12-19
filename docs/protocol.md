# Contratti di lavoro delle superfici A, B e C

**Ambito: incremento D2, 26 novembre 2026; superficie B come documento di lavoro dal 2 dicembre 2026 (D8 P1); uso locale della superficie A dal 28 novembre 2026 (D5.1); stato `unknown` e capability assenti con motivo dal 4 dicembre 2026 (M1, AD-027); richieste del runtime sulla superficie C dal 4 dicembre 2026 (M2.1, AD-028); vista della sessione sulla superficie B dal 4 dicembre 2026 (M2.2, AD-029), con la revisione corrente della richiesta in `requestUpdate` dalla stessa data; riepilogo dell'hub residente in `statusReport` dal 4 dicembre 2026 (M2.3, AD-030); messaggi dello stream sulla superficie B dal 4 dicembre 2026 (M3.1, AD-031); avviso di discovery sulla superficie C dal 6 dicembre 2026 (M5.1, AD-034).** Questa è una specifica di lavoro per il crate `totum-contract`, non un protocollo stabile. Descrive solo ciò che il crate codifica, decodifica e valida oggi. Dal 28 novembre 2026 la superficie A è usata dal canale amministrativo locale su socket Unix descritto in [admin.md](admin.md); non esistono ancora pairing, crittografia o adapter di prodotto. La superficie B è tipi del crate secondo AD-019: dal M2.2 l'hub in libreria pubblica `sessionUpdate` e `requestUpdate` come contenuto degli eventi del flusso, dal M3.1 il contratto ha i sei messaggi che controllano lo stream e dal M3.2 il daemon residente li serve a nome del controller di prova `local-test` sull'endpoint locale — `controller.sock` su macOS e Linux, la named pipe `\\.\pipe\totum-controller-<SID>` su Windows dal M3.3 ([m3-controller.md](m3-controller.md)) —, con la CLI come primo client. Non esiste un trasporto di rete, un controller remoto o un'app. La codifica scelta qui non fissa quella del futuro protocollo mobile o del relay.

## Ambito

- **Superficie A — amministrazione locale.** Solo richiesta e risposta di stato e identità dell'hub. Il canale locale serve soltanto `getStatus`; `getHubIdentity` resta definito nel crate ma non è servito.
- **Superficie B — controllo operativo da controller associati.** Tipi di lavoro per richieste da approvare o rispondere, invio, ricevuta e consultazione di comandi, e per controllare lo stream di un controller (M3.1). Dal M3.2 il daemon residente la serve sull'endpoint locale del controller — `controller.sock` su macOS e Linux, named pipe su Windows dal M3.3 —, per il solo controller di prova `local-test`: la conversazione è descritta più sotto; nessun trasporto di rete.
- **Superficie C — comunicazione adapter–hub.** Handshake, capability dichiarate, discovery, collegamento alla sessione, eventi, richieste del runtime e loro chiusura, l'avviso con cui l'adapter chiede una discovery presto (M5.1), operazioni e loro esiti, liveness.
- **Fuori ambito.** Trasporti remoti, hub operativo, registry, journal, autorizzazione operativa, pairing, crittografia, identità dei controller, persistenza e qualunque implementazione dell'app mobile o del relay. Il framing locale (prefisso di lunghezza e credenziali del peer) non fa parte del documento e non aggiunge campi all'envelope.

## Envelope

Ogni messaggio è un singolo oggetto JSON con i campi dell'envelope e i campi del payload allo stesso livello.

| Campo | Tipo | Presenza |
| --- | --- | --- |
| `surface` | `"admin"`, `"controller"` oppure `"adapter"` | sempre |
| `version` | `{ "major": n, "minor": n }` | sempre |
| `id` | identificatore del messaggio | sempre |
| `type` | nome del tipo sulla superficie | sempre |
| `correlationId` | identificatore del messaggio a cui si risponde | nelle risposte: obbligatorio nella superficie A e in `streamSnapshot` e `streamResumed`, facoltativo in `resyncRequired` (M3.1) |

Regole verificate dalla decodifica:

- i campi sconosciuti sono ignorati, così un'aggiunta minore non interrompe un lettore precedente;
- una superficie o un tipo di messaggio sconosciuti sono rifiutati: un tipo noto soltanto su un'altra superficie è sconosciuto;
- un campo obbligatorio mancante o con tipo errato è rifiutato;
- la versione dell'envelope deve appartenere alla maggiore supportata dalla superficie;
- il tipo dichiarato nell'envelope deve coincidere con quello del corpo: la codifica rifiuta un messaggio incoerente invece di produrre un documento che la decodifica interpreterebbe come un altro tipo;
- un messaggio più grande del limite di lavoro di 64 KiB è rifiutato prima del parsing.

Esempio di richiesta di stato ([fixture](../crates/totum-contract/tests/fixtures/valid/admin-get-status.json)):

```json
{
  "surface": "admin",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-admin-request",
  "type": "getStatus"
}
```

### Correlazione

- `statusReport` e `hubIdentityReport` richiedono `correlationId` uguale all'`id` della richiesta.
- Le richieste della superficie A non devono portare `correlationId`.
- Sulla superficie C la risposta si correla con `discoveryId` o `operationId` nel payload; l'envelope non viene usato per la correlazione.
- Sulla superficie B (M3.1) `streamSnapshot` e `streamResumed` rispondono a uno `streamOpen` e richiedono `correlationId`; `resyncRequired` lo porta quando risponde a uno `streamOpen` e non lo porta quando arriva senza richiesta a uno stream aperto, perché i grant sono cambiati; `streamOpen`, `streamDelivery` e `heartbeat` non sono risposte e non lo portano.
- `commandReceipt` e `commandLookupResult` (M3.2) non portano `correlationId`: il client riconosce la risposta dal `commandId` che ha scelto.

La decodifica controlla la presenza e l'assenza di `correlationId`; l'uguaglianza con la richiesta è verificata da chi gestisce la conversazione e dai test sulle fixture.

## Versioni e negoziazione

- Una versione è `{ major, minor }` con componenti da 1 a 999. La compatibilità richiede la **stessa maggiore**: una maggiore sconosciuta non è mai compatibile.
- Un intervallo `supportedProtocol` / `hubSupported` copre una sola maggiore, con minimo non superiore al massimo.
- La negoziazione sceglie la **versione più alta in comune** fra i due intervalli. Se non esiste, o se le maggiori differiscono, il risultato è l'errore applicativo `protocolIncompatible`.
- Questa revisione supporta `1.0` per le superfici A e B, che condividono la stessa versione, e `1.0` per la superficie C, con intervallo `1.0..=1.0`. Una differenza minore è additiva soltanto entro la stessa maggiore; un lettore precedente ignora i campi nuovi ma rifiuta i tipi di messaggio nuovi.
- Lo stato `unknown` e il campo `unavailableCapabilities` (M1) sono entrati nel contratto di lavoro della superficie C senza una versione minore, secondo AD-027: il contratto non è ancora stabile e nessun adapter o hub è distribuito fuori da questo repository. Per le revisioni successive alla prima distribuzione vale invece la regola di AD-027: un valore nuovo di un insieme chiuso richiede una versione minore e non viene inviato a un interlocutore che ha negoziato la precedente, perché un lettore precedente lo rifiuterebbe invece di ignorarlo.
- I tipi `requestRaised` e `requestResolved` (M2.1) sono entrati allo stesso modo e per le stesse ragioni (AD-028), e come loro il tipo `sessionUpdate` della superficie B (M2.2, AD-029) e il campo facoltativo `hub` dello `statusReport` (M2.3, AD-030), che un lettore precedente ignora. Dopo la prima distribuzione varrà anche per loro la regola di AD-027, visto che un lettore precedente rifiuta un tipo di messaggio nuovo invece di ignorarlo.
- I sei tipi che controllano lo stream (M3.1, AD-031) sono entrati nella `1.0` della superficie B per le stesse ragioni: `streamOpen`, `streamSnapshot`, `streamResumed`, `resyncRequired`, `streamDelivery` e `heartbeat` non sono distribuiti; dal M3.2 li produce l'endpoint locale del controller (AD-032). Anche i due codici `confirmationRequired` e `permissionDenied` entrano nella `1.0` senza una versione minore.
- Il tipo `discoveryHint` (M5.1, AD-034) entra allo stesso modo nella `1.0` della superficie C: un hub precedente lo tratta come un messaggio inatteso, quindi un adapter non lo invia prima di aver ricevuto l'`hubHello` di un hub che lo conosce. Non si introduce una capability per negoziarlo, come per `requestRaised` e `requestResolved`.
- La negoziazione non finge compatibilità: una versione sconosciuta produce un rifiuto, non una selezione arbitraria.

## Superficie A: amministrazione locale

| Tipo | Direzione | Payload |
| --- | --- | --- |
| `getStatus` | richiesta | nessun campo |
| `statusReport` | risposta | `hubVersion`, `identity`, `hub?` |
| `getHubIdentity` | richiesta | nessun campo |
| `hubIdentityReport` | risposta | `identity` |

`identity` è `{ "state": "notInitialized" }` oppure `{ "state": "present", "fingerprint": "..." }`. Per la prima esecuzione non esiste un valore finto: l'assenza di identità è uno stato esplicito. Dal D11 il daemon residente crea l'archivio delle chiavi alla prima esecuzione e riporta quindi `present` con l'impronta `SHA-256(k)[..8]`, che identifica la chiave locale ma non è un segreto né una prova di possesso; `notInitialized` resta per un'identità assente o schema 1 senza archivio. L'impronta è una stringa esadecimale di lunghezza pari, fra 16 e 128 caratteri: è un formato di lavoro, non una decisione sul futuro schema di identità o sulla crittografia.

Esempio di risposta ([fixture](../crates/totum-contract/tests/fixtures/valid/admin-status-report.json)):

```json
{
  "surface": "admin",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-admin-report",
  "correlationId": "fixture-admin-request",
  "type": "statusReport",
  "hubVersion": "0.1.0",
  "identity": {
    "state": "present",
    "fingerprint": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  }
}
```

### Riepilogo dell'hub

`hub` (M2.3, AD-030) è facoltativo: un rapporto senza il campo resta valido e non lo scrive — è quello di un daemon precedente o di un server che non ospita l'hub — mentre il daemon che ospita l'hub residente lo porta sempre. Contiene soltanto nomi, stati e conteggi: nessun identificativo di sessione, del runtime o del fornitore, e nessun contenuto.

```json
"hub": {
  "state": "running",
  "adapters": [
    { "name": "reference", "state": "ready", "generation": 2, "consecutiveFailures": 1 }
  ],
  "sessions": {
    "total": 4,
    "ended": 1,
    "byState": [ { "state": "input", "count": 2 }, { "state": "unknown", "count": 1 } ]
  }
}
```

([fixture](../crates/totum-contract/tests/fixtures/valid/admin-status-report-hub.json); il riepilogo vuoto è in `admin-status-report-hub-empty.json`, con `adapters` e `byState` scritti come liste vuote.)

| Campo di `hub` | Regola |
| --- | --- |
| `state` | obbligatorio, `running` oppure `faulted`: nel secondo caso una scrittura sul journal è fallita e l'hub si è fermato |
| `adapters` | obbligatorio, anche vuoto: al più 16 voci, in ordine di nome e con nomi distinti |
| `adapters[].name` | obbligatorio, con la regola degli identificatori: non vuoto, al massimo 128 byte, caratteri `[A-Za-z0-9._:-]` |
| `adapters[].state` | obbligatorio, uno chiuso fra `starting` (nessun tentativo ancora concluso), `ready` e `backoff` (in attesa del prossimo tentativo) |
| `adapters[].generation` | obbligatoria, intero senza segno: la generazione dell'host, zero prima del primo avvio |
| `adapters[].consecutiveFailures` | obbligatorio, intero senza segno: i fallimenti consecutivi della supervisione |
| `sessions.total` | obbligatorio: le sessioni del catalogo |
| `sessions.ended` | obbligatorio: quante sono concluse |
| `sessions.byState` | obbligatorio, anche vuoto: le sessioni non concluse per stato, in ordine di nome dello stato, con stati distinti e `count` maggiore di zero; `state` è uno degli otto stati di sessione |

`ended` e i `count` sono interi senza segno. La somma dei `count` più `ended` deve dare `total`: un rapporto ricevuto che non torna è rifiutato. La decodifica rifiuta sul campo `hub` — o su un suo sottocampo — un valore sconosciuto di un insieme chiuso, un campo obbligatorio assente e ogni vincolo violato; i campi sconosciuti si ignorano come nel resto del contratto. Il significato degli stati è in [admin.md](admin.md) e [registry.md](registry.md). Il campo entra nella `1.0` senza una versione minore, per la stessa ragione di AD-027.

## Superficie B: controllo operativo

**Stato: canale locale di prova (M3.2).** La superficie B condivide `protocolVersion` con la superficie A. I tipi seguenti esistono nel crate per rendere verificabile il modello di AD-019; nessun processo li serve al di fuori di questo repository. Dal M2.2 l'hub pubblica `sessionUpdate` e `requestUpdate` come contenuto degli eventi del flusso di un controller ([m2-hub.md](m2-hub.md)); il trasporto non aggiunge un secondo formato. Dal M3.1 la superficie ha anche i sei messaggi che controllano lo stream; dal M3.2 l'endpoint locale del controller, su macOS e Linux, li produce e li consuma per il controller di prova `local-test`, e la CLI è il primo client; dal M3.3 lo stesso avviene sulla named pipe di Windows.

| Tipo | Direzione | Payload |
| --- | --- | --- |
| `sessionUpdate` | hub → controller | `session` |
| `requestUpdate` | hub → controller | `request`, `state`, `revision` |
| `commandSubmit` | controller → hub | `commandId`, `sessionId`, `expiresAtUnixMs?`, `command` |
| `commandReceipt` | hub → controller | `commandId`, `state`, `outcome?`, `error?` |
| `commandLookup` | controller → hub | `commandId` |
| `commandLookupResult` | hub → controller | `commandId`, `result` |
| `streamOpen` | controller → hub | `cursor?` |
| `streamSnapshot` | hub → controller | `events`, `final`, `cursor` |
| `streamResumed` | hub → controller | `cursor`, `upToDate` |
| `resyncRequired` | hub → controller | `reason` |
| `streamDelivery` | hub → controller | `seq`, `cursor`, `message` |
| `heartbeat` | hub → controller | `cursor?`, `upToDate` |

### Richieste e classe di rischio

`request` porta `requestId`, `sessionId`, `sessionRevision` positiva, `kind` (`approval` o `input`), `action` con `description` e `digest`, `explanation` facoltativa, `expiresAtUnixMs` facoltativo e la classificazione. Lo stato della richiesta è `pending`, `decided`, `applied`, `deliveryFailed`, `outcomeUnknown` o `expired`.

Accanto a `state`, `revision` è obbligatoria e positiva (mancante o zero, errore sul campo `revision`): è la revisione corrente della richiesta nel ciclo di vita dell'hub, quella che il controller rimanda in `requestRevision`. Parte dalla revisione della sessione che ha prodotto la richiesta e cresce di uno quando una consegna fallisce; senza, dopo una consegna fallita il controller non saprebbe con quale revisione ritentare. Il campo entra nella `1.0` senza una versione minore, perché il messaggio non è ancora distribuito (come AD-027).

La classe effettiva è `risk` (`low`, `medium`, `high`) e `riskBasis` dichiara la provenienza: `reported`, `policy` o `absent`. La validazione del crate applica AD-019:

- con base `absent` non c'è `reportedRisk` e la classe deve essere `high`;
- con base `reported` `reportedRisk` è obbligatoria e coincide con `risk`;
- con base `policy` `reportedRisk` è obbligatoria e `risk` deve essere strettamente maggiore, così una policy può alzare il rischio ma l'hub non può presentarlo come dichiarato dal runtime.

Una classe assente o sconosciuta vale quindi sempre `high`, con conferma esplicita del controller; `low` e `medium` non richiedono conferma. L'evento senza provenienza verificata non apre una richiesta decidibile: è una regola dell'hub di D8, non un campo del documento.

### Comandi e ricevute

`command` è un'azione strutturata, mai un comando shell: `approve` e `reject` portano `requestId`, `requestRevision` e `actionDigest`; `approve` porta anche `confirmed`; `reject` ammette un `reason` breve; `reply` porta `text`; `stop` non ha campi. `requestRevision` è la `revision` dell'ultimo `requestUpdate` ricevuto per quella richiesta. L'impronta collega la decisione a ciò che il controller ha visto: se il contenuto della richiesta cambia, la stessa impostazione non è più valida. Un comando non trasporta classi di rischio, identità, grant o autorizzazioni: la classe effettiva è quella dell'hub.

`commandReceipt` riporta stato `submitted`, `accepted`, `rejected`, `dispatched`, `succeeded`, `failed`, `outcomeUnknown`, `cancelled` o `expired`. `error` compare soltanto con `rejected` o `expired`; `outcome` soltanto con `succeeded`, `failed` o `outcomeUnknown`, e il suo tipo deve coincidere con lo stato: un esito incerto non si presenta come successo né come errore certo. La deduplica `(commandId, digest)` e la consultazione dopo una disconnessione sono comportamenti dell'hub, non campi aggiunti qui.

`commandLookupResult` contiene `found` con la ricevuta oppure `notFound`; il `commandId` della ricevuta deve coincidere con quello della consultazione.

Esempio di aggiornamento ([fixture](../crates/totum-contract/tests/fixtures/valid/request-update.json)):

```json
{
  "surface": "controller",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-request-update",
  "type": "requestUpdate",
  "request": {
    "requestId": "request-1",
    "sessionId": "session-1",
    "sessionRevision": 3,
    "kind": "approval",
    "action": {
      "description": "Run the project test suite",
      "digest": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    },
    "explanation": "The runtime needs permission to execute the test command",
    "expiresAtUnixMs": 1893456000000,
    "risk": "high",
    "riskBasis": "policy",
    "reportedRisk": "medium"
  },
  "state": "pending",
  "revision": 1
}
```

### Vista della sessione

`sessionUpdate` (M2.2) è la vista di una sessione del catalogo destinata al controller. Porta l'identificatore Totum della sessione e, dal C3, i due riferimenti opachi alla conversazione e all'esecuzione del runtime (AD-038): le due esecuzioni di una conversazione condividono `conversationId` e differiscono per `executionId`, che per l'adapter Claude Code porta anche il PID. Il transcript, il prompt e l'identificativo del provider come tale non entrano nel contratto. Ogni transizione del catalogo ne pubblica uno ([m2-hub.md](m2-hub.md)).

Esempio ([fixture](../crates/totum-contract/tests/fixtures/valid/session-update.json)):

```json
{
  "surface": "controller",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-session-update",
  "type": "sessionUpdate",
  "session": {
    "sessionId": "totum.session.1",
    "productId": "reference",
    "projectId": "proj.alpha",
    "revision": 2,
    "mode": "observed",
    "state": "approval",
    "capabilities": ["readStatus", "receiveApproval", "decideApproval"],
    "unavailableCapabilities": [{ "capability": "reply", "reason": "notImplemented" }]
  }
}
```

La fixture è un documento journalato prima di C3 e non porta i due riferimenti; un documento nuovo li porta sempre. Esempio della sola parte che cambia:

```json
"conversation": { "conversationId": "conv.shared" },
"execution": { "executionId": "4242:1796398588002" }
```

| Campo di `session` | Regola |
| --- | --- |
| `sessionId` | obbligatorio: l'identificatore **Totum** della sessione, mai quello del runtime |
| `productId`, `projectId` | obbligatori: servono al controller per l'identità dell'agente e per il raggruppamento |
| `revision` | obbligatoria, intero non negativo: la revisione Totum del catalogo, che avanza di uno a ogni cambio applicato alla sessione, qualunque ne sia l'origine (M2.3, AD-030). `0` è lo stato che la discovery ha appena creato, prima di ogni evento della sessione, così una sessione scoperta e ferma resta visibile al controller; un valore negativo è un errore di decodifica della vista |
| `mode`, `state` | obbligatori, gli stessi valori della sessione dichiarata nella discovery, compreso `unknown` |
| `conversation`, `execution` | facoltativi (C3, AD-038): i riferimenti opachi già obbligatori nella discovery, `{ "conversationId": … }` e `{ "executionId": … }`. L'hub li scrive in ogni vista nuova; mancano soltanto nei documenti journalati prima di C3, che restano validi. Due esecuzioni di una conversazione condividono `conversationId` e differiscono per `executionId`; un identificatore non valido è un errore sul campo `session` |
| `capabilities` | obbligatoria, anche vuota: le capability **effettive** del catalogo |
| `unavailableCapabilities` | facoltativa, con le stesse regole della discovery: nessun duplicato, nessuna voce anche presente in `capabilities` (errore sul campo `unavailableCapabilities`), motivi chiusi; la lista vuota non si scrive |
| `ended` | facoltativo: il motivo di conclusione di una sessione conclusa ([fixture](../crates/totum-contract/tests/fixtures/valid/session-update-ended.json)) |

Un campo sconosciuto di `state`, `mode` o del motivo è un errore di decodifica sul campo `session`. Il tipo esiste **soltanto sulla superficie `controller`**: con `"surface": "adapter"` è un tipo sconosciuto. La versione resta 1.0, per la stessa ragione di AD-027.

### Messaggi dello stream

I sei tipi seguenti (M3.1) sono la forma wire con cui un controller apre, riprende e segue lo stream dei documenti della superficie B. Esistono **soltanto sulla superficie `controller`** e la versione resta 1.0, come per AD-027. Il contratto fissa il formato; la semantica di snapshot, cursori, heartbeat e `resyncRequired` è quella di [d9-cursors.md](d9-cursors.md), e in M3.1 nessun processo li produce: l'endpoint arriva con M3.2. Le risposte portano `correlationId` uguale all'`id` della richiesta; le consegne spontanee non lo portano.

- **`cursor`** è una stringa opaca da 1 a 128 byte ASCII stampabili, senza spazi: il controller la conserva e la restituisce senza interpretarla.
- **`streamOpen`** chiede uno stream: senza `cursor` l'hub risponde con uno snapshot nuovo, con il cursore di uno stream precedente tenta la ripresa.
- **`streamSnapshot`** è una parte di uno snapshot. `events` è un array di documenti B completi, da 0 a 32; `final` è un booleano. Uno snapshot occupa uno o più messaggi con lo stesso `correlationId`: soltanto l'ultimo ha `final` vero e porta il `cursor` della posizione dello snapshot, che nelle altre parti è vietato. Uno snapshot vuoto è una sola parte, finale, senza eventi: è quello di un controller a cui i grant non mostrano nulla.
- **`streamResumed`** dice che il cursore era valido: `upToDate` è vero quando non restano eventi visibili oltre.
- **`resyncRequired`** dice che serve uno snapshot nuovo e non inventa nulla. `reason` è uno chiuso fra `invalidCursor`, `grantsChanged`, `epochChanged` e `retentionExpired`. Il messaggio risponde a uno `streamOpen` con `correlationId`, oppure arriva senza correlazione a uno stream aperto quando i grant del controller cambiano.
- **`streamDelivery`** è una consegna spontanea: `seq` è un intero da 1 in su, il numero d'ordine sulla connessione; `cursor` è quello da conservare; `message` è il documento consegnato.
- **`heartbeat`** ripete l'ultimo cursore consegnato — assente finché la connessione non ha consegnato nulla — e dichiara con `upToDate` se restano eventi visibili oltre. Non emette token nuovi.

Esempio ([fixture](../crates/totum-contract/tests/fixtures/valid/stream-delivery.json)):

```json
{
  "surface": "controller",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-stream-delivery",
  "type": "streamDelivery",
  "seq": 3,
  "cursor": "c1.0123456789abcdef",
  "message": {
    "surface": "controller",
    "version": { "major": 1, "minor": 0 },
    "id": "fixture-session-update",
    "type": "sessionUpdate",
    "session": { "sessionId": "totum.session.1", "productId": "reference", "projectId": "proj.alpha", "revision": 2 }
  }
}
```

**Documenti incorporati.** Un elemento di `events` e il campo `message` sono messaggi completi, con envelope, della superficie `controller` e di tipo `sessionUpdate` oppure `requestUpdate`, e nient'altro: un altro tipo, un'altra superficie — compreso un `sessionUpdate` dichiarato sulla superficie dell'adapter — e un messaggio di stream incorporato in un altro sono rifiutati sul campo che lo contiene, `events` o `message`, e non su un sottocampo. L'envelope incorporato si valida come uno di primo livello, versione compresa: anche dentro, un campo obbligatorio che manca, una correlazione non ammessa o un valore fuori limite sono rifiutati sul campo che contiene il documento. I campi sconosciuti di un documento incorporato si ignorano e non si riscrivono, come nel resto del contratto.

Il lettore controlla il tipo dichiarato di un documento incorporato prima di leggerlo: un messaggio di stream annidato in un altro è rifiutato subito, così la profondità di decodifica non segue l'annidamento dell'input. Un documento che eccede la profondità del lettore JSON è rifiutato come JSON non valido, senza panici.

**Valori sconosciuti.** Un valore sconosciuto di un insieme chiuso o un vincolo violato è rifiutato sul campo: il motivo di `resyncRequired` su `reason`, `seq` zero su `seq`, il cursore assente nell'ultima parte o presente nelle altre su `cursor`.

### Endpoint del controller (M3.2)

Dal 5 dicembre 2026 il daemon residente serve la superficie B sull'endpoint del controller, nell'account, a nome del controller di prova `local-test`: `controller.sock` su macOS e Linux — lo stesso socket di dominio Unix e la stessa cornice del canale amministrativo ([admin.md](admin.md)), con l'UID del peer verificato dalle due parti — e, dal M3.3, la named pipe `\\.\pipe\totum-controller-<SID>` su Windows, con l'autenticazione dei due estremi del canale amministrativo ([windows-pipe.md](windows-pipe.md)). La cornice è la stessa sui tre sistemi: 4 byte big-endian di lunghezza e documento JSON, limite di 64 KiB, e la lettura in due tempi — il primo byte senza scadenza, il frame iniziato entro 5 secondi — perché una connessione di `watch` resta muta per ore. Il canale esiste soltanto se la voce `local-test` è attiva con nome e grant fissi; endpoint, protezioni e comandi sono descritti in [m3-controller.md](m3-controller.md). Qui sta la conversazione, che il contratto non codifica e l'hub fa rispettare e che è identica sui tre sistemi.

1. Il primo messaggio del client deve essere `streamOpen`. Un messaggio diverso, un documento rifiutato dal contratto o un frame incompleto oltre i cinque secondi chiudono la connessione senza risposta.
2. `streamOpen` senza `cursor` riceve lo snapshot a parti, tutte con lo stesso `correlationId`, e il cursore solo nell'ultima. Uno snapshot vuoto è una sola parte finale senza documenti. Gli eventi del flusso che non sono documenti della superficie B — per esempio un `controllerChanged` dell'amministrazione — non si consegnano. Un documento che da solo, con il suo involucro, supererebbe il limite di un messaggio non si consegna: l'hub lo salta invece di chiudere la connessione, lo segnala sul proprio standard error senza contenuto e il cursore avanza oltre; la parte finale è misurata come le altre e all'occorrenza è vuota, con il solo cursore.
3. `streamOpen` con `cursor` riceve `streamResumed` correlato e poi le consegne della ripresa, oppure `resyncRequired` correlato con il motivo della libreria: `invalidCursor` dopo un riavvio, perché i cursori non sopravvivono all'hub. Dopo `resyncRequired` la stessa connessione accetta un altro `streamOpen`; un secondo `streamOpen` mentre uno stream è aperto chiude la connessione.
4. Con lo stream aperto arrivano `streamDelivery` e `heartbeat` senza `correlationId`: `seq` cresce di uno su ogni documento consegnato, `cursor` è quello da conservare. Il battito arriva dopo dieci secondi senza consegne e ripete l'ultimo cursore. Nella ripresa e nelle consegne dal vivo un documento che da solo supererebbe il limite si salta allo stesso modo e non consuma un numero d'ordine.
5. Con lo stream aperto il client può inviare `commandSubmit` e `commandLookup`; l'hub risponde con `commandReceipt` e `commandLookupResult`, riconosciuti dal `commandId`. La consultazione risponde soltanto a chi ha registrato il comando.

Due codici nuovi, `confirmationRequired` e `permissionDenied`, compaiono soltanto nella ricevuta `rejected` con cui l'hub rifiuta una decisione per autorizzazione ([fixture](../crates/totum-contract/tests/fixtures/valid/command-receipt-rejected-permission-denied.json)): il primo è riprovabile e dice che una classe `high` richiede il `confirmed` esplicito, il secondo non lo è e copre sessione o tipo fuori dai grant, classe oltre il massimo, decisioni sospese e provenienza non verificata. Il `detail` è il solo nome della variante del rifiuto — `confirmationRequired`, `sessionNotGranted`, `kindNotGranted`, `classAboveGrant`, `suspended`, `unverifiedProvenance` — e non porta altre informazioni. Un'altra decisione dell'hub sul comando è una ricevuta con i codici di prima; un errore interno chiude la connessione.

## Superficie C: adapter–hub

### Handshake e capability

`adapterHello` dichiara l'istanza dell'adapter, il prodotto, la superficie tecnica servita, la versione dell'adapter, l'intervallo di protocollo e le capability dichiarate. `hubHello` risponde con la versione selezionata, l'intervallo dell'hub e le capability riconosciute per la connessione.

Distinzioni rappresentate:

- **prodotto** (`productId`) e **superficie tecnica** (`technicalSurfaceId`) sono identificatori diversi;
- una **capability dichiarata** dall'adapter non è una capability autorizzata: l'autorizzazione dell'hub non viaggia su questa superficie;
- una capability non riconosciuta resta un dato valido fra quelle dichiarate, ma non può comparire fra quelle riconosciute: la validazione di `hubHello` ammette solo capability note a questa revisione e la verifica dell'handshake richiede inoltre che l'adapter le abbia dichiarate; le capability sono identificatori aperti, così un elenco futuro non interrompe la decodifica;
- il riconoscimento non è un'autorizzazione: una capability riconosciuta dice soltanto che il contratto la comprende, non che l'operazione sia permessa.

Capability riconosciute da questa revisione: `discoverSessions`, `readStatus`, `readTimeline`, `readFiles`, `readDiff`, `receiveApproval`, `decideApproval`, `receiveInput`, `reply`, `startTask`, `pause`, `resume`, `stop`, `retry`. Non esiste una capability `observe`: l'osservazione è già `discoverSessions` + `readStatus`, e due nomi per la stessa cosa sarebbero un'ambiguità permanente (AD-027).

### Discovery e sessioni

| Tipo | Direzione | Payload |
| --- | --- | --- |
| `discover` | hub → adapter | `discoveryId` |
| `discoveryResult` | adapter → hub | `discoveryId`, `runtimes`, `projects`, `sessions` |
| `attach` | hub → adapter | `sessionId` |
| `detach` | hub → adapter | `sessionId` |

Una istanza runtime dichiara `runtimeId`, prodotto, superficie tecnica, versione del runtime, stato (`available`, `degraded`, `unavailable`) e, facoltativamente, `declaredCapabilities` dell'istanza installata. Un adapter che omette il campo dichiara per il runtime le stesse capability dell'adapter; il campo vuoto non viene scritto. Una sessione dichiara:

- `sessionId`, `projectId`, `runtimeId`;
- `mode`: `observed`, `prepared`, `managed`, `ended`;
- `state`: uno degli otto stati visivi `approval`, `error`, `input`, `working`, `completed`, `paused`, `offline`, `unknown`;
- `conversation.conversationId`, la conversazione persistita nel fornitore;
- `execution.executionId`, l'esecuzione viva collegata alla conversazione;
- `declaredCapabilities`, le capability dichiarate per quella sessione;
- `unavailableCapabilities`, facoltativo: le capability che mancano in quella sessione, con il motivo dell'assenza.

Due esecuzioni della stessa conversazione sono due sessioni: conversazione persistita ed esecuzione viva non vengono fuse. I riferimenti a progetto e runtime devono esistere nell'elenco dichiarato; identificatori duplicati o riferimenti sconosciuti sono rifiutati.

#### Stato `unknown`

`unknown` dice che l'adapter non può stabilire in che stato è la sessione — un segnale manca o è incoerente — e che non sceglie uno degli altri stati al posto suo. È ammesso dov'è ammesso uno stato di sessione: in `state` della sessione dichiarata e in `event.state` di un `sessionEvent` di tipo `updated` ([fixture](../crates/totum-contract/tests/fixtures/valid/session-event-unknown.json)).

È distinto da `offline`. `offline` dice che la sessione non è più dichiarata dalla discovery — è la riconciliazione del catalogo, descritta in [registry.md](registry.md) — non che lo stato è ignoto. Un adapter che non sa che cosa sta facendo una sessione dichiara `unknown`; una sessione in stato `unknown` che scompare da una discovery successiva passa a `offline` come qualunque altra.

#### Capability assenti con motivo

Una sessione può spiegare quali capability le mancano e perché, così che l'app possa dirlo invece di nascondere un pulsante senza motivo ([fixture](../crates/totum-contract/tests/fixtures/valid/discovery-result-unknown.json)):

```json
{
  "sessionId": "session-observed",
  "projectId": "project-alpha",
  "runtimeId": "runtime-1",
  "mode": "observed",
  "state": "unknown",
  "conversation": { "conversationId": "conversation-1" },
  "execution": { "executionId": "execution-1" },
  "declaredCapabilities": ["readStatus", "receiveApproval", "decideApproval"],
  "unavailableCapabilities": [
    { "capability": "reply", "reason": "sessionNotPrepared" }
  ]
}
```

`unavailableCapabilities` è una lista di voci `{ "capability": ..., "reason": ... }` con entrambi i campi obbligatori. `capability` è una stringa con le stesse regole di `CapabilityId`; `reason` ha quattro valori e un valore diverso è un errore di decodifica:

| `reason` | Significato |
| --- | --- |
| `sessionNotPrepared` | La sessione non è nata tramite Totum: il runtime non permette questa capability su di essa. Caso tipico: `reply` su una sessione `observed` |
| `runtimeVersionUnsupported` | La versione installata del runtime non offre la funzione |
| `previewNotEnabled` | La funzione esiste in anteprima ma non è attiva o non risponde |
| `notImplemented` | L'adapter non implementa ancora la capability |

Regole:

- assente oppure `[]` significa «nessun motivo dichiarato»; in scrittura una lista vuota non si serializza, come già avviene per `RuntimeInstance.declaredCapabilities`;
- una stessa capability compare al massimo una volta e non può essere insieme in `declaredCapabilities` e in `unavailableCapabilities` della stessa sessione: in entrambi i casi l'errore è `InvalidField` con campo `unavailableCapabilities`;
- al massimo 64 voci, come le capability dichiarate; oltre, è un errore di limite con lo stesso campo;
- una capability non riconosciuta da questa revisione è ammessa: un adapter più recente può spiegare l'assenza di una capability che l'hub non conosce ancora;
- **il motivo non concede nulla.** L'hub non abilita mai una capability perché compare in questa lista, che spiega soltanto l'assenza;
- il campo esiste soltanto per la sessione: non si aggiunge a `RuntimeInstance`, ad `adapterHello` né a `sessionEvent`. Un cambio di disponibilità arriva con la discovery successiva.

### Eventi, operazioni ed esiti

| Tipo | Direzione | Payload |
| --- | --- | --- |
| `sessionEvent` | adapter → hub | `sessionId`, `revision`, `event` |
| `requestRaised` | adapter → hub | `sessionId`, `requestId`, `sessionRevision`, `kind`, `action`, `explanation?`, `expiresAtUnixMs?`, `reportedRisk?` |
| `requestResolved` | adapter → hub | `sessionId`, `requestId`, `resolution` |
| `discoveryHint` | adapter → hub | `sessionIds` |
| `operation` | hub → adapter | `operationId`, `sessionId`, `expiresAtUnixMs?`, `operation` |
| `operationAccepted` | adapter → hub | `operationId` |
| `operationRejected` | adapter → hub | `operationId`, `error` |
| `operationResult` | adapter → hub | `operationId`, `outcome` |
| `health` | bidirezionale | `state`, `detail?` |
| `ping` / `pong` | bidirezionale | `nonce` |
| `shutdown` | bidirezionale | `reason` |
| `error` | bidirezionale | `error` |

`sessionEvent.event` è `{ "kind": "updated", "state": ..., "mode": ... }` oppure `{ "kind": "ended", "completion": ... }`. In `updated` lo `state` accetta anche `unknown`. La `revision` della sessione è distinta dall'identificatore del messaggio.

`operation.operation` è un'azione strutturata, **non un comando shell generico**:

- `approve` / `reject` con `requestId` e `requestRevision`; il rifiuto ammette un `reason` breve;
- `reply` con `requestId` e `text`;
- `stop`.

Il messaggio non trasporta identità, grant o autorizzazioni di un controller.

L'**accettazione** non è l'**esito**: `operationAccepted` dice che l'adapter ha preso in carico l'operazione; `operationResult` riporta ciò che è accaduto. L'esito è:

- `succeeded`, con riassunto facoltativo;
- `failed`, con un errore applicativo certo;
- `outcomeUnknown`, con un motivo (`noAcknowledgement`, `connectionLost`, `runtimeUnobservable`).

`outcomeUnknown` è distinto da un errore: non afferma che l'operazione sia fallita, dichiara che l'adapter non può stabilirne l'esito. Un rifiuto immediato usa `operationRejected` con un errore, prima di raggiungere il runtime.

Esempio di operazione ([fixture](../crates/totum-contract/tests/fixtures/valid/operation-approve.json)):

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-operation",
  "type": "operation",
  "operationId": "operation-1",
  "sessionId": "session-1",
  "expiresAtUnixMs": 1893456000000,
  "operation": {
    "kind": "approve",
    "requestId": "request-1",
    "requestRevision": 2
  }
}
```

Esempio di esito incerto ([fixture](../crates/totum-contract/tests/fixtures/valid/operation-result-outcome-unknown.json)):

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-operation-result-unknown",
  "type": "operationResult",
  "operationId": "operation-3",
  "outcome": { "outcome": "outcomeUnknown", "reason": "noAcknowledgement" }
}
```

### Richieste del runtime

Lo stato `approval` o `input` di un `sessionEvent` dice come appare la sessione, non che cosa chiede il runtime: non porta l'azione né la sua impronta, quindi da solo non lega una decisione all'azione approvata. L'adapter segnala la richiesta con due messaggi dedicati (M2.1, AD-028):

- `requestRaised`: il runtime chiede una decisione (`approval`) oppure un input (`input`);
- `requestResolved`: il runtime ha chiuso la richiesta da solo, per esempio perché l'utente ha deciso nel terminale.

Esempio ([fixture](../crates/totum-contract/tests/fixtures/valid/request-raised.json)):

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-request-raised",
  "type": "requestRaised",
  "sessionId": "session-1",
  "sessionRevision": 2,
  "requestId": "request-1",
  "kind": "approval",
  "action": {
    "description": "Run the project test suite",
    "digest": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
  },
  "explanation": "The runtime needs permission to execute the test command",
  "expiresAtUnixMs": 1893456000000,
  "reportedRisk": "medium"
}
```

`requestRaised` porta i dati con cui l'hub apre la richiesta; `requestUpdate` sulla superficie B li ripresenta al controller con la classificazione decisa dall'hub.

| Campo | Regola |
| --- | --- |
| `sessionId`, `requestId` | obbligatori, con le stesse regole degli identificatori esistenti |
| `sessionRevision` | obbligatoria, maggiore di zero: è la revisione della sessione che ha prodotto la richiesta |
| `kind` | obbligatorio, `approval` oppure `input`: lo stesso tipo della superficie B |
| `action` | obbligatoria, la stessa azione strutturata della superficie B. Un digest non valido è un errore sul campo `action`; una descrizione oltre 256 caratteri è un errore sul campo `action.description` |
| `explanation` | facoltativa, testo breve: non vuoto, al massimo 256 caratteri e senza caratteri di controllo; l'errore è sul campo `explanation` |
| `expiresAtUnixMs` | facoltativo, maggiore di zero |
| `reportedRisk` | facoltativa, `low`, `medium` o `high`: la stessa classe della superficie B |

I campi facoltativi assenti non si scrivono. Regole:

- **Una classe riportata sconosciuta si decodifica come assente**, non come errore e mai come una classe inventata: un adapter più recente può riportare una classe che questa revisione non conosce, e l'hub la tratta come assente, cioè `high` con conferma esplicita (AD-019). Un valore che non è una stringa resta un errore sul campo `reportedRisk`.
- La classe effettiva e la sua base non viaggiano su questa superficie: le decide la policy dell'hub e arrivano al controller con `requestUpdate`.
- `explanation` è un testo breve, più restrittivo del dettaglio che la superficie B accetta per lo stesso campo: tutto ciò che un adapter può inviare può essere ripresentato al controller senza tagli.
- `requestResolved` ha tre campi obbligatori. `resolution` è `applied` oppure `outcomeUnknown`, con lo stesso significato dell'esito di un'operazione: un esito incerto non afferma che la richiesta sia fallita. Un altro valore è un errore sul campo `resolution`. Una richiesta chiusa dal runtime non attende più una decisione remota. Con C2 (AD-036) una richiesta già chiusa con esito incerto passa ad `applied` quando arriva un `requestResolved` con `resolution` `applied`: è l'unica chiusura che si corregge, e un esito incerto non si ribadisce tale.
- I due tipi esistono **soltanto sulla superficie `adapter`**: lo stesso documento con `"surface": "controller"` ha un tipo sconosciuto. Non portano `correlationId`, come `sessionEvent`.
- In questa revisione l'hub li riceve (M2.2): `AdapterHost::next_adapter_event` li consegna nell'ordine di arrivo, anche quando arrivano mentre l'host attende la risposta a una discovery, a un'operazione o a un ping. `AdapterHost::next_event`, che legge soltanto eventi di sessione, continua a trattarli come un messaggio inatteso.

L'adapter di riferimento `totum-reference-adapter` li emette nelle modalità di prova elencate di seguito — quelle che M2.1, M2.2, M2.3 e C2 aggiungono a quelle di guasto di D6, più `hint-on-operation` di M5.1 descritta più sotto — senza cambiare la modalità `normal` (nessuna richiesta, stesse capability dichiarate). Come le altre, sono parametri riservati alle prove e non opzioni del daemon di produzione:

- `requests`: `adapterHello` dichiara anche `receiveInput` e, nella discovery, `sess.two` dichiara `receiveInput`. Da M2.2, perché quella capability sia effettiva e la decisione remota sia consegnabile, la stessa discovery dichiara anche `receiveInput` su `rt.beta` e `decideApproval` su `sess.one`. Al collegamento di `sess.one` l'adapter invia un `sessionEvent` `updated` con stato `approval` e revisione 1, poi un `requestRaised` con `requestId` `req.approval.one`, `kind` `approval`, `sessionRevision` 1 e `reportedRisk` `low`. Al collegamento di `sess.two` invia un `sessionEvent` con stato `input` e revisione 1, poi un `requestRaised` con `requestId` `req.input.two`, `kind` `input` e `sessionRevision` 1, senza classe riportata. `sess.three` emette soltanto l'evento della modalità `normal`; le operazioni si gestiscono come in `normal`. La descrizione dell'azione non è vuota e il digest è sempre lo stesso, di 64 caratteri esadecimali.
- `local-decision`: identica a `requests`, ma subito dopo il `requestRaised` di `sess.one` l'adapter invia `requestResolved` con `resolution` `applied`. Simula la decisione presa nel terminale prima di quella remota.
- `stray-request` (M2.2): identica a `requests`, ma all'`attach` di `sess.one`, dopo il `sessionEvent`, invia un `requestRaised` per la sessione `sess.ghost`, che la discovery non dichiara, con `requestId` `req.approval.ghost`, invece di quello di `req.approval.one`. Serve alla prova della provenienza violata.
- `failed-delivery` (M2.2, prove supplementari dell'hub): identica a `requests`, ma il runtime rifiuta con `operationRejected` ed `adapterFailure` riprovabile la prima decisione consegnata a ogni sessione e applica le successive. Serve alla prova della revisione nuova che `requestUpdate` porta dopo una consegna fallita.
- `stray-event-on-operation` (M2.3, prove supplementari dell'hub): identica a `requests`, ma prima di rispondere a un'operazione invia un `sessionEvent` per `sess.ghost`, che la discovery non dichiara. L'host lo rifiuta come evento per una sessione non collegata e mette fine alla generazione mentre la consegna è in corso: serve alla prova che la perdita arriva al catalogo anche quando è una consegna a lasciare l'adapter non pronto.
- `late-effect` (C2, prove dell'esito osservato): identica a `requests`, ma all'operazione di `approve`, `reject` o `reply` risponde `operationAccepted` e poi `operationResult` con esito `outcomeUnknown` e motivo `runtimeUnobservable`, e subito dopo invia `requestResolved` con `resolution` `applied` per la richiesta dell'operazione; `stop` non ha una richiesta e si comporta come in `requests`. Simula un runtime che accetta la decisione senza lasciar osservare l'effetto entro la risposta e lo mostra soltanto dopo.

Una modalità senza richieste, `no-attach-event`, serve alle stesse prove: al collegamento nessuna sessione produce un evento, così le sessioni restano alla revisione zero della discovery e l'hub pubblica la loro vista a quella revisione.

- `exit-once <marcatore>` (M2.3, prove sulla perdita dell'adapter): se il file marcatore non esiste lo crea, si comporta come `normal` e termina con codice zero 300 ms dopo aver risposto al primo ping; se il marcatore esiste si comporta come `normal`. Con lo stesso programma la prima generazione si perde e la seconda resta in esecuzione. Oltre a quel marcatore il riferimento tocca soltanto il registro facoltativo della modalità `start` (N3).
- `late-prepared` e `late-prepared-silent` (M5.1, prove dell'avviso di discovery): l'handshake dichiara `discoverSessions`, `readStatus`, `receiveApproval` e `decideApproval`, e la discovery dichiara una sola sessione, `sess.late`, non conclusa e in modalità `observed`. Prima del collegamento `receiveApproval` e `decideApproval` non sono fra le sue capability e compaiono in `unavailableCapabilities` con motivo `sessionNotPrepared`; al collegamento l'adapter invia un `sessionEvent` `updated` con stato `approval` e revisione 1, poi — soltanto in `late-prepared` — un `discoveryHint` con `sessionIds` `["sess.late"]`. Ogni discovery successiva al collegamento riporta `sess.late` con stato `approval` e le due capability fra quelle dichiarate, senza voci in `unavailableCapabilities`. Subito dopo il **primo** `discoveryResult` che riporta le due capability l'adapter invia un `requestRaised` — `requestId` `req.late.one`, `kind` `approval`, `sessionRevision` 1, `reportedRisk` `low`, descrizione non vuota e digest di 64 caratteri esadecimali, sempre lo stesso — una sola volta per processo; `approve` su `req.late.one` riceve `operationAccepted` e poi `operationResult` `succeeded`. In `late-prepared-silent` la richiesta si apre soltanto con la discovery periodica.
- `hint-before-pong` e `hint-on-operation` (M5.1, prove supplementari dell'hub e del supervisore): la prima è come `normal`, ma manda tre `discoveryHint` prima di ogni pong e ogni discovery successiva alla prima porta un'etichetta nuova a `proj.one`, così le discovery dell'hub si contano nel journal — un adapter che avvisa senza sosta; la seconda è identica a `requests`, ma prima di rispondere a un'operazione invia un `discoveryHint` con `sessionIds` `["sess.ghost"]`, per una sessione che la discovery non dichiara.

- `start [registro]` (N3, [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller), prove dell'avvio di una sessione): l'hello e i due runtime dichiarano `startTask` — `rt.alpha` anche `receiveInput` e `reply` — e la discovery è quella di `normal`. A un `sessionStart` risponde, entro i due secondi, `operationAccepted` oppure `operationRejected`, e l'esito lo comunica subito dopo con `sessionStartResult`. Il comportamento dipende dall'ultima cartella di `cwd`, perché l'identificativo di progetto dell'elenco locale è `prj.…` e non può essere scelto dalla prova: una cartella chiamata `proj.alpha`, o qualunque altra, riesce — `started` con una sessione nuova `sess.started.<n>` in `working`, in modalità `managed`, sul runtime `rt.alpha` e nel progetto dell'operazione, con `readStatus`, `receiveApproval`, `decideApproval`, `receiveInput`, `reply` e `stop` fra le capability dichiarate e le letture, `pause`, `resume` e `retry` assenti con `notImplemented`; al collegamento la sessione passa in `approval` con un `sessionEvent` alla revisione 1 e chiede `req.started.<n>`, un'approvazione senza classe riportata —; `proj.refuse` risponde `operationRejected` con `invalidPayload`; `proj.fail` conclude `failed` senza sessione; `proj.stray` conclude `started` nominando `proj.other`; `proj.slow` accetta e non conclude mai; `proj.uncertain` conclude `outcomeUnknown` con `runtimeUnobservable`; `proj.crash` accetta ed esce con codice 9. Ogni discovery successiva ridichiara le sessioni nate con i loro progetti, senza etichetta. Con un registro l'adapter vi scrive ogni `sessionStart` ricevuto, un documento per riga: serve alla prova per confrontare il `cwd` con quello dell'elenco, senza che l'hub lo conservi.

Le sei prove di [`m2_1_requests.rs`](../crates/totum-reference-adapter/tests/m2_1_requests.rs) parlano con il processo dell'adapter direttamente, con la cornice della superficie C; le cinque di [`m5_1_requests.rs`](../crates/totum-reference-adapter/tests/m5_1_requests.rs) fanno lo stesso per le modalità di M5.1 e fissano ciò che quelle qui sopra dichiarano.

Dal M3.3 la modalità si può dichiarare anche col nome dell'eseguibile, perché su Windows l'adapter non può essere avvolto in uno script che passi l'argomento e il daemon avvia il programma di `adapters.json` senza argomenti. Senza argomenti, `totum-reference-adapter-<modalità>` — con o senza `.exe` — è la modalità indicata, per ogni modalità già esistente, comprese quelle di guasto; `totum-reference-adapter` senza suffisso resta `normal`; un suffisso sconosciuto esce con codice 2 prima dell'hello, come una modalità sconosciuta passata come argomento. Un argomento esplicito prevale sul nome. `exit-once` letta dal nome non ha il marcatore ed esce con codice 3. È codice dell'adapter sintetico, non del daemon: quattro prove in [`mode_from_name.rs`](../crates/totum-reference-adapter/tests/mode_from_name.rs) e tre unitarie nel binario lo fissano sui tre sistemi.

### Avviso di discovery

Un adapter scopre spesso che una sessione è pronta a ricevere approvazioni **dopo** l'ultima discovery dell'hub: `discoveryHint` (M5.1, AD-034) è il messaggio con cui lo dice, così l'hub non aspetta il giro periodico. L'avviso **non concede nulla**: abbrevia soltanto l'attesa di una discovery che decide da sé il catalogo.

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-discovery-hint",
  "type": "discoveryHint",
  "sessionIds": ["session-1"]
}
```

([fixture](../crates/totum-contract/tests/fixtures/valid/discovery-hint.json))

| Campo | Regola |
| --- | --- |
| `sessionIds` | obbligatorio: gli identificativi **del runtime** delle sessioni cambiate, con le stesse regole di `sessionId`. Almeno uno, al massimo 256, senza ripetizioni. Assente → `MissingField`; vuota, non una lista, con un elemento non valido o ripetuto → `InvalidField`; oltre 256 → `LimitExceeded`. Il rifiuto è sempre sul campo `sessionIds` |

Regole:

- il tipo esiste **soltanto sulla superficie `adapter`**: lo stesso documento con un'altra superficie ha un tipo sconosciuto;
- non porta `correlationId`, come `sessionEvent`: un `correlationId` presente è un errore sul campo `correlationId`;
- `sessionIds` è informativo: l'hub rifà la discovery dell'**intero** adapter e non verifica gli identificativi. Un identificativo che il catalogo non conosce non è una violazione — una sessione nuova è proprio uno dei casi in cui l'adapter manda l'avviso;
- l'avviso non modifica il catalogo, non si journala, non si pubblica e non cambia lo stato di sospensione; la verifica di provenienza di `requestRaised` e `requestResolved` resta quella di M2.2. Una richiesta che arriva prima che la discovery abbia aggiornato il catalogo sospende l'adapter come oggi: sta all'adapter inviarla **dopo** il `discoveryResult` che riporta la capability, perché l'hub applica quel risultato al catalogo prima di leggere i messaggi che lo seguono;
- nell'host (`AdapterHost::next_adapter_event`) l'avviso è consegnato nell'ordine di arrivo e senza perderlo, anche quando arriva mentre l'host attende la risposta a una discovery, a un'operazione o a un ping; `AdapterHost::next_event`, che legge soltanto eventi di sessione, lo tratta come un messaggio inatteso, come `requestRaised`;
- nell'hub in libreria l'avviso si limita a segnare l'adapter (`Hub::is_hinted`) e `Hub::pump` non rifà la discovery da sé. Nel daemon residente il supervisore rifà la discovery di un adapter segnato e pronto nel giro che legge l'avviso o in quello subito dopo, al più **una** discovery dovuta agli avvisi al secondo per adapter — e, dopo una discovery lunga, a distanza di dieci volte la sua durata —, al più una per giro fra tutti gli adapter, fondendo gli avvisi ravvicinati in una sola discovery; la discovery fatta per un avviso vale anche come discovery periodica ([m5-1-discovery-hint.md](m5-1-discovery-hint.md)).

## Errori

Due livelli distinti:

- **`DecodeError`** — errore locale di decodifica: messaggio troppo grande, JSON non valido, envelope non oggetto, campo mancante o invalido, superficie o tipo sconosciuti, limite superato, versione incompatibile. Non è un errore applicativo e non viene inviato come messaggio.
- **`ProtocolError`** — errore applicativo con `code`, `retryable` e `detail` facoltativo (massimo 512 caratteri). Viaggia dentro `operationRejected` o `error`.

Codici applicativi di questa revisione: `protocolIncompatible`, `invalidPayload`, `unsupportedCapability`, `targetUnavailable`, `staleRevision`, `requestExpired`, `alreadyResolved`, `rateLimited`, `adapterFailure`, più `confirmationRequired` e `permissionDenied` dal M3.2 (AD-032), che compaiono soltanto nelle ricevute `rejected` con cui l'hub rifiuta una decisione per autorizzazione. `retryable` dichiara se il mittente ritiene sensato un nuovo tentativo; non è una garanzia. `outcomeUnknown` non è un codice di errore: è un esito dell'operazione.

La decodifica non deve produrre panici: lunghezza, parsing e conversione dei campi sono confinati e un input esterno malformato produce un errore strutturato.

## Limiti di lavoro

Sono parametri di lavoro, non valori misurati del prodotto; potranno cambiare dopo i primi esperimenti.

| Limite | Valore |
| --- | --- |
| Messaggio codificato | 64 KiB |
| Identificatore o capability | 128 byte, caratteri `[A-Za-z0-9._:-]` |
| Etichetta di versione (prodotto, runtime) | 64 byte, caratteri `[A-Za-z0-9.+-_]` |
| Impronta dell'hub | da 16 a 128 caratteri esadecimali, lunghezza pari |
| Impronta di un'azione | da 16 a 128 caratteri esadecimali, lunghezza pari |
| Dettaglio di errore | 512 caratteri |
| Etichetta breve (progetto, riassunto) | 256 caratteri |
| Testo di risposta a una richiesta di input | 4096 caratteri |
| Capability dichiarate per handshake o sessione | 64 |
| Capability assenti per sessione | 64 |
| Istanze runtime in una discovery | 64 |
| Progetti in una discovery | 256 |
| Sessioni in una discovery | 512 |
| Sessioni in un `discoveryHint` (M5.1) | 256 |
| Componente di versione | 999 |
| Adapter nel riepilogo dell'hub | 16 |
| Cursore di uno stream (M3.1) | da 1 a 128 byte, ASCII stampabili senza spazi |
| Documenti in una parte di `streamSnapshot` (M3.1) | 32 |

Gli identificatori sono opachi: il contratto non impone un formato Totum o del fornitore oltre ai caratteri ammessi.

## Fixture e test

Le fixture sono in [`crates/totum-contract/tests/fixtures/`](../crates/totum-contract/tests/fixtures/README.md), con dati interamente sintetici:

- `valid/` — un esempio per ogni messaggio supportato, inclusi i sei della superficie B, più due documenti di M1: `discovery-result-unknown.json`, con una sessione in stato `unknown` e `reply` assente per `sessionNotPrepared`, e `session-event-unknown.json`, con un evento che porta una sessione a `unknown`; più tre di M2.1: `request-raised.json`, con tutti i campi facoltativi, `request-raised-minimal.json`, senza, e `request-resolved.json`; più due di M2.2: `session-update.json`, con le capability assenti, e `session-update-ended.json`, con `ended` e senza l'elenco vuoto; più due di M2.3: `admin-status-report-hub.json`, con il riepilogo dell'hub, e `admin-status-report-hub-empty.json`, senza adapter e senza sessioni; più otto di M3.1: `stream-open.json` e `stream-open-fresh.json`, apertura con e senza cursore, `stream-snapshot.json`, ultima parte di uno snapshot con due documenti incorporati, e `stream-snapshot-part.json`, parte non finale senza cursore, `stream-resumed.json`, `resync-required.json`, `stream-delivery.json` e `heartbeat.json`; più due di M3.2: `command-receipt-rejected-confirmation-required.json` e `command-receipt-rejected-permission-denied.json`, le ricevute `rejected` con cui l'hub rifiuta una decisione per autorizzazione; più una di M5.1: `discovery-hint.json`, l'avviso con cui l'adapter chiede una discovery presto;
- `invalid/` — superficie e tipo sconosciuti, campi mancanti, tipi errati, JSON malformato, carattere di controllo, impronta non valida, correlazione mancante o non ammessa, intervallo invalido, capability duplicata o riconosciuta pur essendo sconosciuta, classificazione di rischio incoerente con la base, ricevuta con stato ed esito incoerenti, consultazione con la ricevuta di un altro comando; di M1, motivo di assenza sconosciuto (`unavailable-unknown-reason.json`), capability dichiarata e assente insieme (`unavailable-also-declared.json`), capability assente due volte (`unavailable-duplicate.json`), sessione senza `conversation` o senza `execution` (`session-missing-conversation.json`, `session-missing-execution.json`); di M2.1, revisione di sessione zero (`request-raised-zero-revision.json`), impronta dell'azione non valida (`request-raised-bad-digest.json`), azione mancante (`request-raised-missing-action.json`) e risoluzione sconosciuta (`request-resolved-unknown-resolution.json`); di M2.2, revisione della vista negativa (`session-update-negative-revision.json`; la revisione zero è lo stato appena scoperto dalla discovery ed è valida), capability insieme efficace e assente (`session-update-also-declared.json`) e prodotto mancante (`session-update-missing-product.json`); di M2.3, conteggi del riepilogo che non tornano (`admin-status-report-hub-count-mismatch.json`), conteggio zero (`admin-status-report-hub-zero-count.json`), stato di sessione ripetuto (`admin-status-report-hub-duplicate-state.json`), adapter ripetuto (`admin-status-report-hub-duplicate-adapter.json`), stato dell'adapter sconosciuto (`admin-status-report-hub-unknown-adapter-state.json`) e stato dell'hub sconosciuto (`admin-status-report-hub-unknown-hub-state.json`);
- `incompatible/` — handshake con maggiore 2.0, rifiutato come incompatibile.

I test verificano i valori decodificati, non soltanto il round-trip del serializzatore; coprono inoltre i limiti, la negoziazione, i rifiuti di codifica e il rifiuto di input malformati senza panico. Le 17 prove di [`m1_acceptance.rs`](../crates/totum-contract/tests/m1_acceptance.rs) fissano il formato wire di M1: lo stato `unknown` distinto da `offline` e i sette stati precedenti invariati, il round-trip delle capability assenti, l'omissione della lista vuota, i quattro motivi, i rifiuti, il limite di 64 voci, la capability sconosciuta ammessa, i riferimenti a conversazione ed esecuzione ancora obbligatori, la versione che resta `1.0` e nessuna capability `observe`. Le 16 prove di [`m2_1_acceptance.rs`](../crates/totum-contract/tests/m2_1_acceptance.rs) fissano il formato wire di M2.1: il round-trip dei due messaggi, l'omissione dei campi facoltativi, i due tipi di richiesta, la classe riportata conosciuta conservata e quella sconosciuta resa assente, il valore non stringa rifiutato, i limiti dei testi, i campi obbligatori, i due tipi assenti sulle altre superfici e la versione che resta `1.0`. Le 16 prove di [`m2_1_wire.rs`](../crates/totum-contract/tests/m2_1_wire.rs) ne sono il complemento: i valori decodificati dei due messaggi, i valori non stringa di `reportedRisk`, il suo `null` esplicito, un nome di classe riconosciuto solo se esatto, il testo di `explanation`, la correlazione rifiutata, l'assenza sulla superficie A, l'omissione in codifica e l'assenza di panici sui documenti troncati o alterati. Le 12 prove di [`m2_2_acceptance.rs`](../crates/totum-contract/tests/m2_2_acceptance.rs) fissano il formato wire di M2.2: il round-trip di `sessionUpdate` sulla superficie del controller, l'omissione dei campi facoltativi, il tipo sconosciuto sulla superficie dell'adapter, la revisione zero ammessa e quella negativa rifiutata, i rifiuti di una capability insieme efficace e assente, del prodotto mancante e di stato o motivo sconosciuti, e la `revision` obbligatoria e positiva di `requestUpdate`. Le 8 prove di [`m2_3_acceptance.rs`](../crates/totum-contract/tests/m2_3_acceptance.rs) fissano il formato wire del riepilogo `hub`: il round-trip del rapporto con il riepilogo, quello del riepilogo vuoto e il rapporto senza `hub`, che resta valido e non scrive il campo; i rifiuti di conteggi che non tornano, del conteggio zero, dello stato o dell'adapter ripetuti o fuori ordine, dei più di 16 adapter e dello stato dell'adapter, dell'hub o della sessione sconosciuto, con il campo obbligatorio assente e i campi sconosciuti ignorati. Le 10 prove di [`m3_1_acceptance.rs`](../crates/totum-contract/tests/m3_1_acceptance.rs) fissano il formato wire di M3.1: il round-trip dei sei messaggi dello stream e la loro assenza sulle altre superfici, il cursore obbligatorio nell'ultima parte dello snapshot e vietato nelle altre, il limite di 32 documenti, i documenti incorporati ammessi e quelli rifiutati sul campo che li contiene, `seq` che parte da uno, i motivi chiusi di `resyncRequired` e il cursore vuoto, troppo lungo o con spazi. Le 13 prove di [`m3_1_wire.rs`](../crates/totum-contract/tests/m3_1_wire.rs) ne sono il complemento: i valori decodificati, la correlazione obbligatoria, facoltativa o vietata per tipo, i tipi errati dei campi, il messaggio di stream annidato rifiutato senza seguirne la profondità, i campi sconosciuti di un documento incorporato e i rifiuti simmetrici in codifica. La prova di [`m3_2_acceptance.rs`](../crates/totum-contract/tests/m3_2_acceptance.rs) fissa i due codici con cui l'hub rifiuta una decisione per autorizzazione, `confirmationRequired` e `permissionDenied`, in una ricevuta `rejected` andata e ritorno, e il rifiuto di un codice sconosciuto. Le 10 prove di [`m5_1_acceptance.rs`](../crates/totum-contract/tests/m5_1_acceptance.rs) fissano il formato wire di M5.1: la fixture come messaggio dell'adapter, il round-trip dell'avviso, `sessionIds` obbligatorio e non vuoto, il limite di 256 sessioni, gli identificativi non validi o ripetuti rifiutati sulla lista, la correlazione rifiutata, il tipo assente sulle altre superfici, i campi sconosciuti ignorati e la versione che resta `1.0`. Le 10 prove di [`m5_1_wire.rs`](../crates/totum-contract/tests/m5_1_wire.rs) ne sono il complemento: i valori decodificati, l'appartenenza del tipo alla sola superficie dell'adapter, `sessionIds` nullo o di un altro tipo, il limite riportato prima del contenuto, l'ordine conservato, i rifiuti simmetrici in codifica e l'assenza di panici sui documenti troncati o alterati. Le fixture e i tipi non sono uno schema stabile e non esiste alcun client Dart o di altre piattaforme in questo repository.

## Non obiettivi

- Nessun trasporto di rete, listener remoto o servizio residente di rete: l'unico trasporto della superficie B è l'endpoint locale di prova del controller, `controller.sock` su macOS e Linux e la named pipe `\\.\pipe\totum-controller-<SID>` su Windows (M3.2, M3.3).
- Nessun controller remoto, nessun pairing e nessuna autorizzazione oltre i grant del controller di prova `local-test`: i tipi B restano un documento di lavoro, serviti in locale per le prove.
- Nessuna implementazione delle superfici mobile o relay e nessuna loro codifica fissata.
- Nessun hub operativo, registry, journal, pairing, crittografia o autorizzazione operativa.
- Nessun adapter reale e nessun comando che simuli funzionalità future.
