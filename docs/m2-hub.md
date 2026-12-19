# M2 — Hub residente: adapter, richieste, comandi e stream nel daemon

**Specifica del 4 dicembre 2026.** Decisioni in [AD-028](decisions.md#ad-028--richieste-del-runtime-sulla-superficie-c-m21) e [AD-029](decisions.md#ad-029--hub-residente-a-proprietario-unico-m2). M2 collega nel processo `totum-daemon` i moduli che oggi esistono solo come librerie provate: host degli adapter, ciclo di vita, catalogo, journal, richieste, autorizzazione, comandi e stream.

## Perché tre fasi

Il piano chiedeva un solo incremento. Studiando il codice sono emersi tre lavori distinti, che conviene integrare uno alla volta, ciascuno con prove proprie e CI verde:

| Fase | Contenuto | Prove |
| --- | --- | --- |
| **M2.1** | Contratto: la superficie C non ha alcun messaggio con cui l'adapter segnali una richiesta di approvazione o di input. Si aggiungono `requestRaised` e `requestResolved`; l'adapter di riferimento li emette in due modalità nuove | `m2_1_acceptance.rs` (16), `m2_1_requests.rs` (6) — **verdi**, più 16 prove di `m2_1_wire.rs` aggiunte dall'implementatore |
| **M2.2** | Nucleo dell'hub in libreria: un solo proprietario di catalogo, journal, richieste, autorizzazione, comandi e stream; replay all'avvio; eventi degli stream pubblicati come messaggi della superficie B | `m2_2_acceptance.rs` (12), `m2_2_hub.rs` (14), più 12 prove di `m2_2_hub_rules.rs` aggiunte dall'implementatore |
| **M2.3** | Daemon residente: adapter letti da `adapters.json`, thread dell'hub, supervisione con riavvio, riepilogo in `totum status`; prove di processo sul binario | `m2_3_acceptance.rs` (8), `m2_3_hub.rs` (9), `m2_3_resident.rs` (7), più 4 prove di `m2_3_supervisor.rs` e 3 di `m2_3_hub_rules.rs` aggiunte dall'implementatore |

Ogni fase si apre dopo il merge della precedente. Le prove delle fasi successive si scrivono quando la fase inizia, perché dipendono dalle API che la fase precedente fissa.

## M2.1 — Richieste del runtime sulla superficie C

**Implementata il 4 dicembre 2026** sul ramo `fabio/m2-1-request-messages`.

### `requestRaised` (adapter → hub)

L'adapter segnala che il runtime chiede una decisione o un input. I campi corrispondono esattamente a `authz::RequestDraft`:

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

| Campo | Regola |
| --- | --- |
| `sessionId`, `requestId` | obbligatori, stesse regole degli identificatori esistenti |
| `sessionRevision` | obbligatorio, maggiore di zero; errore di validazione sul campo `sessionRevision` |
| `kind` | obbligatorio: `approval` oppure `input` (lo stesso `RequestKind` della superficie B) |
| `action` | obbligatorio: lo stesso `StructuredAction` della superficie B. Un digest non valido è un errore sul campo `action`; una descrizione oltre 256 caratteri è un errore sul campo `action.description` |
| `explanation` | facoltativo, testo breve (256); errore sul campo `explanation` |
| `expiresAtUnixMs` | facoltativo, maggiore di zero |
| `reportedRisk` | facoltativo: `low`, `medium`, `high`. `null` equivale ad assente, come per ogni campo facoltativo del contratto. **Una stringa diversa si decodifica come assente**, non come errore: un adapter più recente può riportare una classe sconosciuta, e l'hub la tratta come assente, cioè `high` con conferma (AD-019). Un valore che non è una stringa resta un errore sul campo `reportedRisk` |

I campi facoltativi assenti non si scrivono.

### `requestResolved` (adapter → hub)

Il runtime ha chiuso la richiesta da solo, per esempio perché l'utente ha deciso nel terminale:

```json
{ "type": "requestResolved", "sessionId": "session-1", "requestId": "request-1", "resolution": "applied" }
```

`resolution` è `applied` oppure `outcomeUnknown`, con lo stesso significato di `requests::RuntimeResolution`. Un altro valore è un errore sul campo `resolution`. Tutti e tre i campi sono obbligatori.

### Regole comuni

- I due tipi esistono **solo sulla superficie `adapter`**. Lo stesso documento con `"surface": "controller"` è `UnknownMessageType`.
- Nessuno dei due porta `correlationId`, come `sessionEvent`.
- La versione resta 1.0, per la stessa ragione di AD-027.
- In M2.1 l'hub **non usa ancora** questi messaggi: li riceverà l'host in M2.2. Se oggi l'host riceve uno di questi messaggi, il comportamento esistente per un messaggio inatteso non cambia.

### Adapter di riferimento: modalità `requests` e `local-decision`

La modalità `normal` **non cambia**: nessuna richiesta e nessuna capability nuova. Lo verifica la prova `m2_1_r01`.

In `requests`:

- `adapterHello` dichiara anche `receiveInput`, oltre alle capability attuali;
- la discovery è la stessa di `normal`; `sess.two` dichiara anche `receiveInput`;
- all'`attach` di `sess.one` l'adapter invia **prima** un `sessionEvent` `updated` con stato `approval` e revisione 1, **poi** un `requestRaised`:
  - `requestId` `req.approval.one`, `kind` `approval`, `sessionRevision` 1;
  - `reportedRisk` `low`;
  - descrizione non vuota e digest di 64 caratteri esadecimali, sempre lo stesso;
- all'`attach` di `sess.two`: `sessionEvent` con stato `input` e revisione 1, poi `requestRaised` con `requestId` `req.input.two`, `kind` `input`, `sessionRevision` 1;
- all'`attach` di `sess.three`: soltanto il `sessionEvent` della modalità `normal`;
- le operazioni si gestiscono come in `normal`: `approve` riceve `operationAccepted` e poi `operationResult` `succeeded`.

`local-decision` è identica a `requests`, ma subito dopo il `requestRaised` di `sess.one` l'adapter invia `requestResolved` con `resolution` `applied`. Simula la decisione presa nel terminale prima di quella remota.

Le modalità sono parametri di prova dell'adapter sintetico, come quelle di D6. Il daemon le passerà soltanto nelle prove di M2.2, tramite `HostConfig::arguments`.

### File che M2.1 tocca

`crates/totum-contract/src/` (envelope, message, surface_c, eventuali re-export), `crates/totum-reference-adapter/src/main.rs`, `docs/protocol.md` (tabella dei messaggi C, nuova sezione «Richieste del runtime», elenco delle fixture), questo file (riga «Eseguito»).

## M2.2 — Nucleo dell'hub

**Implementata il 4 dicembre 2026** sul ramo `fabio/m2-2-hub-core`.

**Specifica del 4 dicembre 2026**, sul ramo `fabio/m2-2-hub-core`. Prove: `crates/totum-contract/tests/m2_2_acceptance.rs` (12) e `crates/totum-reference-adapter/tests/m2_2_hub.rs` (14).

M2.2 è una libreria: nessun thread, nessun canale, nessuna modifica a `main.rs` del daemon o alla superficie A. Il processo residente arriva in M2.3.

### `sessionUpdate` (superficie B, hub → controller)

La vista della sessione per il controller. Esiste **solo sulla superficie `controller`**; con `"surface": "adapter"` è `UnknownMessageType`.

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
    "conversation": { "conversationId": "conv.shared" },
    "execution": { "executionId": "4242:1796398588002" },
    "capabilities": ["readStatus", "receiveApproval", "decideApproval"],
    "unavailableCapabilities": [{ "capability": "reply", "reason": "notImplemented" }]
  }
}
```

| Campo di `session` | Regola |
| --- | --- |
| `sessionId` | obbligatorio: l'identificatore **Totum** della sessione (`totum.session.N`), mai quello del runtime |
| `productId`, `projectId` | obbligatori; servono al controller per l'identità dell'agente e per il raggruppamento |
| `revision` | obbligatorio, intero non negativo: la revisione Totum del catalogo. `0` è lo stato che la discovery ha appena creato, prima di ogni evento della sessione: una sessione scoperta e ferma deve comunque essere visibile al controller |
| `mode`, `state` | obbligatori, gli stessi `SessionMode` e `SessionState` della superficie C, compreso `unknown` |
| `conversation`, `execution` | facoltativi (C3, AD-038): i riferimenti opachi del runtime, `{ "conversationId": … }` e `{ "executionId": … }`, con i tipi della discovery. L'hub li scrive in ogni vista nuova leggendoli dal catalogo; mancano soltanto nei documenti journalati prima di C3, che restano validi |
| `capabilities` | obbligatorio, anche vuoto: le capability **effettive** del catalogo |
| `unavailableCapabilities` | facoltativo, con le stesse regole di AD-027: nessun duplicato, nessuna voce anche in `capabilities` (errore sul campo `unavailableCapabilities`), motivi chiusi. La lista vuota non si scrive |
| `ended` | facoltativo: il `CompletionReason` di una sessione conclusa |

### `requestUpdate` porta la revisione della richiesta

`requestUpdate` riceve il campo obbligatorio `revision`, accanto a `state`: la revisione corrente del record in `Requests`, maggiore di zero (errore sul campo `revision`). È il valore che il controller rimanda in `requestRevision`: senza, dopo una consegna fallita che porta la richiesta a una revisione nuova, il controller non saprebbe con quale revisione ritentare. Il messaggio non è ancora stato distribuito, quindi si corregge sulla 1.0 come in AD-027; la fixture `valid/request-update.json` è aggiornata.

Un campo sconosciuto di `state`, `mode` o del motivo è un errore di decodifica (sul campo `session` o sul campo interno). Nessun campo del runtime entra nel messaggio tranne i due riferimenti opachi `conversation` ed `execution` (C3, AD-038); l'identificativo del provider come tale, il transcript e il prompt restano fuori. La versione resta 1.0, per la stessa ragione di AD-027.

### Modulo `hub`

`totum_daemon::hub` possiede in modo esclusivo `Journal`, `Registry`, `Requests`, `Authorizer`, `Commands`, `HubStream`, la tabella dei controller e un `AdapterLifecycle` (o l'host equivalente) per ogni adapter configurato. Nessun lock, nessun `Rc<RefCell>` condiviso: chi possiede `Hub` lo usa in modo esclusivo (AD-029).

API pubblica minima, che le prove usano:

```rust
pub struct HubAdapter { pub name: String, pub host: HostConfig }

#[derive(Default)]
pub struct HubOptions { pub policy: Policy } // default: Policy::conservative()

impl Hub {
    pub fn open(journal: Journal, adapters: Vec<HubAdapter>, options: HubOptions) -> Result<Hub, HubError>;
    pub fn start_adapter(&mut self, name: &str) -> Result<usize, HubError>; // sessioni collegate
    pub fn pump(&mut self, budget: Duration) -> Result<usize, HubError>;  // messaggi applicati
    pub fn close(self) -> Result<Journal, HubError>;

    pub fn adapter_state(&self, name: &str) -> Option<HostState>;
    pub fn suspension(&self, adapter_instance_id: &str) -> Option<Suspension>;
    pub fn sessions(&self) -> impl Iterator<Item = &SessionRecord>;
    pub fn session_for_provider(&self, adapter_instance_id: &str, provider_session_id: &str) -> Option<&SessionRecord>;
    pub fn request(&self, session: &SessionId, request: &RequestId) -> Option<&RequestRecord>;
    pub fn requests(&self) -> impl Iterator<Item = (&RequestKey, &RequestRecord)>;
    pub fn lookup(&self, command: &CommandId) -> CommandLookupResult;

    pub fn register_controller(&mut self, id: &str, grants: ControllerGrants) -> Result<(), HubError>;
    pub fn snapshot(&mut self, controller: &str) -> Result<Snapshot, HubError>;
    pub fn resume(&mut self, controller: &str, cursor: &Cursor) -> Result<Resume, HubError>;
    pub fn poll(&mut self, stream: StreamId, limit: usize) -> Result<Poll, HubError>;
    pub fn submit(&mut self, controller: &str, command: CommandSubmit) -> Result<CommandReceipt, HubError>;
}
```

`HubError` ha almeno le varianti `UnknownAdapter`, `UnknownController`, `DuplicateController` e `Denied(AuthzError)`, più quelle che incapsulano gli errori dei moduli sottostanti. Gli altri nomi interni sono liberi.

### Apertura e chiusura

- `open` esegue il replay dei domini del catalogo, `requests`, `commands`, poi `Commands::reconcile` e journala gli eventi della riconciliazione. **Non avvia adapter e non pubblica eventi negli stream**: lo snapshot dopo la riapertura contiene esattamente gli eventi di prima.
- Gli adapter configurati partono in `Stopped`. `start_adapter` avvia il processo, completa l'handshake, esegue una discovery e collega (`attach`) tutte le sessioni non concluse dell'adapter; restituisce quante ne ha collegate. Un nome non configurato è `UnknownAdapter`.
- `close` ferma gli adapter e restituisce il `Journal`, così che lo si possa riaprire nello stesso processo.
- I cursori vivono solo nell'istanza che li ha emessi: dopo `open` un cursore precedente riceve `ResyncRequired { InvalidCursor }` (AD-020, AD-029).

### Host: consegna delle richieste del runtime

L'host consegna, nell'ordine di arrivo e senza perderli, `sessionEvent`, `requestRaised` e `requestResolved`, anche quando arrivano mentre l'host attende la risposta a un'operazione. Il comportamento di `AdapterHost::next_event` e delle prove D6 esistenti non cambia; il modo (un metodo nuovo, un tipo `AdapterEvent`) è libero.

### Pump

`pump(budget)` legge i messaggi disponibili da tutti gli adapter in esecuzione finché non ce ne sono più o finché il budget non è esaurito, e per ciascuno:

- **`sessionEvent`**: lo applica al catalogo come oggi (un duplicato non produce nulla); se il catalogo cambia, journala l'evento e pubblica un `sessionUpdate`;
- **`requestRaised`**: verifica la provenienza. È verificata soltanto se:
  - la sessione del runtime esiste nel catalogo **per lo stesso adapter**;
  - la sessione è collegata;
  - la capability `receiveApproval` (per `approval`) o `receiveInput` (per `input`) è fra le capability effettive della sessione.

  Altrimenti `Authorizer::admit` riceve `Provenance::Unverified` e l'adapter viene sospeso (AD-019): la richiesta non si apre, non si journala e non si pubblica, e l'adapter **non** viene fermato. La chiave della sospensione è l'`adapterInstanceId`.

  Con provenienza verificata, la richiesta si apre in `Requests` con l'**id Totum** della sessione, si journala e si pubblica. Una richiesta con chiave già nota non si riapre: se è ancora decidibile e l'hub non ne ha l'ammissione in memoria (caso della riapertura), viene ammessa di nuovo, senza eventi nuovi nel journal; altrimenti si ignora;
- **`requestResolved`**: con le stesse verifiche di provenienza, chiude la richiesta con `resolve_by_runtime`, journala e pubblica;
- **`discoveryHint`** (M5.1, AD-034): segna l'adapter come «da riscoprire» e basta — non modifica il catalogo, non si journala, non si pubblica e non cambia la sospensione — e `pump` non rifà la discovery da sé, così la sua durata resta limitata dal budget; chi possiede l'hub legge gli adapter segnati e decide quando rifarla. Nel daemon residente il supervisore la rifà entro un secondo dall'arrivo, al più una volta al secondo per adapter, al più una per giro fra tutti gli adapter e, dopo una discovery lunga, a distanza di dieci volte la sua durata: [m5-1-discovery-hint.md](m5-1-discovery-hint.md);
- scaduti i messaggi, chiama `Requests::expire` con l'ora corrente e journala e pubblica le scadenze.

`requests::RuntimeResolution` del daemon viene sostituito dal tipo del contratto `RequestResolution`, con gli stessi valori wire e quindi senza cambiare il journal (rilievo della revisione di M2.1).

### Stream

Ogni transizione del catalogo o di una richiesta pubblica **un** evento con `streaming::publish`:

- `payload`: il documento JSON completo di un messaggio della superficie B, `sessionUpdate` oppure `requestUpdate`, che `totum_contract::decode` accetta;
- `destination`: `Destination::Session` con l'id Totum;
- `event_id`: unico per transizione e stabile (per esempio derivato da sessione, richiesta, stato e revisione); l'id del documento B coincide con l'`event_id`.

Nel `sessionUpdate` compaiono i due riferimenti opachi alla conversazione e all'esecuzione del runtime (C3, AD-038); l'id del provider come tale, il transcript e il prompt restano fuori. `start_adapter` pubblica un `sessionUpdate` per ogni sessione che la discovery crea o modifica, **anche a revisione 0**; un evento successivo pubblica la vista nuova.

### Controller e decisioni

`register_controller` registra il controller con un `ControllerGrants` e ne ricava sia i grant degli stream (le destinazioni) sia il `Grant` di autorizzazione (sessioni delle destinazioni, tipi, classe massima). `submit` procede in quest'ordine:

1. controller sconosciuto: `UnknownController`;
2. **il grant si verifica prima di ogni altra informazione sulla richiesta o sul comando**: una sessione fuori dal grant è `Denied(SessionNotGranted)`, anche se la richiesta non esiste;
3. comando già registrato con lo stesso id: la sua ricevuta, senza una seconda consegna (idempotenza di D8);
4. richiesta assente, oppure presente senza ammissione in memoria (dopo una riapertura, finché l'adapter non la conferma): ricevuta `rejected` con `targetUnavailable`, `retryable: true`. Non si journala nulla;
5. richiesta non più decidibile (applicata, scaduta, risolta dal runtime): ricevuta `rejected` con `alreadyResolved` (oppure `requestExpired` se scaduta), `retryable: false`. Non si journala nulla;
6. revisione o digest diversi da quelli della richiesta: ricevuta `rejected` con `staleRevision`;
7. `Authorizer::authorize`: un rifiuto è `Denied(…)` (classe sopra il grant, conferma mancante, adapter sospeso). Niente si journala;
8. decisione: `Requests::decide`, journal, pubblicazione dello stato `decided`; poi la consegna come `command_dispatch::dispatch`, ma verso l'**id del runtime** della sessione (per esempio una variante che riceve la sessione del runtime come parametro; `dispatch` resta e le prove D8 non cambiano);
9. esito: `succeeded` porta la richiesta in `applied`; `rejected` o `failed` in `deliveryFailed`; un esito incerto in `outcomeUnknown`. Ogni transizione si journala e si pubblica.

Una decisione arrivata dopo la decisione locale del runtime riceve quindi `alreadyResolved` e non raggiunge mai l'adapter.

### Adapter di riferimento: modalità `stray-request`

Identica a `requests`, ma all'`attach` di `sess.one`, dopo il `sessionEvent`, invia un `requestRaised` per la sessione `sess.ghost`, che non esiste nella discovery, invece di `req.approval.one`. Serve alla prova della provenienza violata. Le altre modalità non cambiano, salvo le due dichiarazioni della discovery aggiunte alle modalità con richieste e annotate nell'«Esito dell'implementazione» più sotto.

### Prove

| Prova | Che cosa fissa |
| --- | --- |
| `m2_2_c01`–`c09` | formato wire di `sessionUpdate`, superficie, validazione, revisione 0 ammessa |
| `m2_2_c10`–`c12` | `revision` obbligatoria e positiva in `requestUpdate` |
| `m2_2_h01` | collegamento delle sessioni e `sessionUpdate` con gli id Totum, senza l'id provider della sessione |
| `m2_2_h02` | richiesta ammessa con la classificazione dell'hub (`high` per la policy prudente) |
| `m2_2_h03` | decisione confermata consegnata, `pending → decided → applied`, idempotenza |
| `m2_2_h04` | `high` senza conferma negata, richiesta ancora decidibile, nessun comando registrato |
| `m2_2_h05` | risposta a una richiesta di input |
| `m2_2_h06` | il grant limita sia la visibilità sia le decisioni |
| `m2_2_h07` | la decisione locale vince: `alreadyResolved`, nessuna consegna |
| `m2_2_h08` | provenienza violata: sospensione, adapter ancora pronto, decisioni negate |
| `m2_2_h09` | ripresa dal cursore nello stesso processo |
| `m2_2_h10` | riapertura: catalogo, richieste e comandi identici, cursore non valido, nessun evento nuovo |
| `m2_2_h11` | dopo la riapertura la richiesta aspetta la conferma dell'adapter, poi è decidibile |
| `m2_2_h12` | adapter e controller sconosciuti, controller duplicato, nessuna visibilità senza grant |
| `m2_2_h13` | l'host attende per intero un timeout più lungo della fetta di lettura |
| `m2_2_h14` | un grant non può nominare una sessione che il catalogo non ha |

### File che M2.2 tocca

`crates/totum-contract/src/` (`surface_b`, `message`, `envelope` e re-export per `sessionUpdate`), `crates/totum-daemon/src/` (nuovo `hub.rs`, `lib.rs`, `adapter_host.rs`, `lifecycle.rs`, `requests.rs`, `command_dispatch.rs`), `crates/totum-reference-adapter/src/main.rs` (modalità `stray-request`), `docs/protocol.md` (`sessionUpdate`, nuova modalità), questo file (riga «Implementata»).

### Revisione della prima tornata (4 dicembre 2026)

Tre rilievi dell'implementatore erano difetti della specifica o delle prove, corretti prima della seconda tornata:

- le prove dell'hub creano ora la radice di stato in una sottocartella che la piattaforma crea con i permessi che esige, indipendentemente dall'umask;
- `sessionUpdate` ammette la revisione 0 e `start_adapter` pubblica anche le sessioni a revisione 0: non si aspetta il primo evento;
- `requestUpdate` porta la revisione corrente della richiesta e le prove la usano nei comandi, invece di un `1` fisso.

Le due dichiarazioni aggiunte alla discovery delle modalità con richieste sono accettate.

### Revisione della seconda tornata (4 dicembre 2026)

Revisione indipendente del diff di libreria, verificata dal revisore. Da correggere nella terza tornata:

- **Alta — attesa dell'host.** `next_adapter_event`, e con esso `next_event`, propagava il timeout della singola fetta di lettura (50 ms): un'attesa di 5 secondi finiva dopo 50 ms con un `Timeout` che riportava 5 secondi. È una regressione di D6, non coperta dalle prove perché l'adapter di riferimento risponde subito. Nuova prova `m2_2_h13`.
- **Media — idempotenza fra controller.** Un comando registrato appartiene al controller che l'ha inviato: lo stesso `commandId` da un altro controller non restituisce mai la ricevuta altrui, ma un conflitto. Il controller entra nella `Submission` journalata come campo facoltativo, così i journal esistenti si rileggono. `Hub::lookup` resta senza controller in M2.2; l'endpoint B di M3 la restringerà al chiamante.
- **Media — grant su sessioni future.** `register_controller` rifiuta con `UnknownDestination` una destinazione `session` che il catalogo non ha: gli id Totum sono sequenziali e un grant su un id futuro coprirebbe una sessione mai vista. Nuova prova `m2_2_h14`.
- **Bassa.** `requestResolved` verifica la capability di ricezione del tipo della richiesta che chiude, non una qualunque; `register_controller` rifiuta le mutazioni dopo `Faulted`; gli errori di identificatore in `publish` passano per lo stesso blocco degli altri errori di pubblicazione; il ramo non verificato di `requestRaised` non costruisce chiavi con l'id del runtime.
- **Documentato, non cambiato.** Un comando scaduto all'arrivo si registra `expired` solo dopo i controlli e l'autorizzazione, come in D8: un comando non autorizzato non lascia record.

### Esito dell'implementazione (4 dicembre 2026)

Prima tornata: le 21 prove di accettazione di allora passano, insieme alle prove esistenti di D6–D10 e M2.1. Seconda tornata: le 24 prove di accettazione passano con l'umask predefinito, insieme alle prove esistenti di D6–D10 e M2.1. Dieci prove supplementari in `crates/totum-reference-adapter/tests/m2_2_hub_rules.rs` coprono l'ordine di consegna dell'host, il sondaggio a attesa zero, i rifiuti di `submit` che precedono ogni consegna, il comando scaduto all'arrivo, la lettura dello stream dopo lo snapshot, la vista di una sessione scoperta e mai cambiata e la revisione nuova che `requestUpdate` porta dopo una consegna fallita; le ultime due usano le modalità di prova `no-attach-event` e `failed-delivery` dell'adapter di riferimento. Scelte e scostamenti rispetto al testo sopra, che resta la specifica:

- **Le dodici prove dell'hub dipendevano dall'umask (superato).** Nella prima tornata `Scratch::new` creava la radice con `std::fs::create_dir`, che con l'umask 022 produce la modalità 0755, e `platform::prepare_root` rifiuta una radice preesistente che non sia 0700 (`WrongMode`): con l'umask 022 le prove fallivano prima di raggiungere l'hub. Risolto nelle prove: la radice di stato è la sottocartella `state`, che la piattaforma crea con i permessi che esige, come fanno `lifecycle.rs` e `dispatch.rs`, e le dodici prove passano con l'umask predefinito.
- **Due dichiarazioni della discovery nelle modalità con richieste.** Con la discovery di M2.1 le prove dalla `h03` alla `h06` e dalla `h08` alla `h11` non possono passare: le capability effettive sono l'intersezione dei tre livelli (D7) e `rt.beta` non dichiara `receiveInput`, quindi la richiesta di input di `sess.two` non aveva provenienza verificata e l'hub sospendeva l'adapter; inoltre l'host D6 consegna un'operazione `approve` soltanto a una sessione che dichiara `decideApproval`, che a `sess.one` mancava. Nelle modalità `requests`, `local-decision` e `stray-request` la discovery dichiara ora `receiveInput` su `rt.beta` e `decideApproval` su `sess.one`. La modalità `normal` non cambia e la prova D8 della capability mancante continua a valere.
- **Sessione a revisione zero (superato).** Nella prima tornata il contratto esigeva `revision` maggiore di zero e l'hub pubblicava la vista di una sessione soltanto quando la sua revisione era positiva: una sessione appena scoperta, a revisione zero finché non riceve un evento, restava invisibile fino alla sua prima transizione. Ora il contratto ammette la revisione zero e `start_adapter` pubblica la vista di ogni sessione che la discovery o il collegamento hanno creato o modificato, anche a revisione zero; un evento successivo pubblica la vista nuova. Una prova supplementare avvia l'adapter in `no-attach-event`, dove nessun collegamento produce eventi, e legge le tre viste a revisione zero.
- **Revisione della richiesta.** `requestUpdate.revision` è la revisione corrente del record in `Requests`: parte dalla `sessionRevision` della richiesta e cresce di uno a ogni consegna fallita. Una prova supplementare avvia l'adapter in `failed-delivery`, dove il runtime rifiuta la prima decisione di ogni sessione, e percorre `deliveryFailed` con revisione 2, il rifiuto `staleRevision` della revisione vecchia e il nuovo tentativo con quella pubblicata.
- **Barriera di `start_adapter`.** Dopo i collegamenti l'host invia un ping e attende il pong: un adapter che risponde in ordine ha già scritto ciò che i collegamenti hanno prodotto. L'hub applica quei messaggi prima di pubblicare le viste, senza un'attesa fissa.
- **Identificatori degli eventi.** `totum.event.<n>`, con `n` che riparte oltre l'ultima sequenza del journal all'apertura: ogni evento pubblicato occupa almeno un record, quindi un identificatore non si ripete fra una vita dell'hub e la seguente. L'identificatore del documento B coincide con quello dell'evento.
- **Riammissione dopo la riapertura.** Una richiesta ripresentata dall'adapter dopo la riapertura non passa più da `admit`: `Authorizer::readmit` ricostituisce l'ammissione dalla descrizione journalata. La classificazione resta quella che il controller ha visto e la stessa richiesta non conta due volte nella finestra delle discrepanze di classe. `requestResolved` con provenienza non verificata sospende l'adapter con `Authorizer::suspend_for_provenance`, perché non ha una richiesta da passare ad `admit`.
- **Rifiuti prima della consegna.** Le ricevute dei punti 4, 5 e 6 di `submit` non sono registrate. `stop` riceve `unsupportedCapability`; una decisione di tipo diverso da quello della richiesta riceve `invalidPayload`; una sessione senza la capability effettiva per ricevere la decisione riceve `unsupportedCapability`, così la richiesta non resta decisa senza possibile consegna; una richiesta la cui scadenza è passata ma che il giro di `pump` non ha ancora chiuso riceve `requestExpired`. Un comando già scaduto all'arrivo viene registrato `expired` come in D8, senza toccare la richiesta.
- **Hub bloccato.** Se il journal rifiuta una scrittura o una vista non si codifica, lo stato in memoria può essere già avanti rispetto al journal: l'hub risponde con `HubError::Faulted` a ogni mutazione successiva, finché non viene riaperto. Un errore dell'host non lo blocca.
- **File toccati oltre l'elenco.** `authz.rs` (`allows_session`, `readmit`, `suspend_for_provenance`), `registry.rs` (`session_by_id`), `surface_c.rs` (le due validazioni di AD-027 diventano `pub(crate)` per essere riusate senza copie) e le fixture elencate in `fixtures.rs`.
- **Resta aperto per M2.3.** Un adapter che riparte ripresenta revisioni di sessione che il catalogo può giudicare regressive; una richiesta rimasta `decided`, per un errore dell'host o per un arresto fra la decisione e la registrazione del comando, non viene riaperta: la riconciliazione chiude soltanto i comandi; la sospensione di un adapter non è journalata e si perde alla riapertura.

Terza tornata: le 26 prove di accettazione passano con l'umask predefinito, insieme alle prove esistenti di D6–D10 e M2.1; `m2_2_hub_rules.rs` passa da 10 a 12 prove, più quattro prove unitarie dell'host, due del dispatch e due dell'hub. Correzioni della revisione della seconda tornata:

- **Attesa dell'host.** `next_adapter_event` attende fino alla scadenza richiesta: una fetta di lettura che scade senza messaggi non interrompe l'attesa e `Timeout`, con il limite richiesto, arriva solo alla scadenza complessiva. Con attesa zero resta un sondaggio: legge soltanto ciò che è già in coda, senza bloccare, e consegna al massimo un evento. Handshake, discovery, operazione, esito e ping passano già dall'unico ciclo `receive`, che attende fino alla scadenza: ora una prova unitaria lo fissa.
- **Idempotenza fra controller.** `Submission` porta il campo facoltativo `controllerId`, letto da `Authorization::controller_id()`: lo stesso `commandId` da un altro controller è `IdempotencyConflict`, mai la ricevuta altrui. I documenti scritti senza il campo si rileggono; un comando riletto senza proprietario non restituisce la ricevuta a nessuno. `lookup` resta senza chiamante.
- **Grant su sessioni future.** `register_controller` rifiuta con `UnknownDestination` una destinazione di sessione che il catalogo non ha, verificando ogni destinazione prima di qualunque mutazione. Le destinazioni `hub` e di progetto non vengono verificate, perché l'hub non pubblica verso di esse.
- **Bassa.** `requestResolved` richiede la capability di ricezione del tipo della richiesta che chiude, con l'helper `receive_capability` condiviso con `requestRaised`; per una richiesta ignota o già chiusa resta una capability di ricezione qualunque. `register_controller` è rifiutata dopo `Faulted`. Gli errori di identificatore in `publish` bloccano l'hub come gli altri errori di pubblicazione e, per la stessa ragione, anche quelli di `publish_session_view`. Il ramo non verificato di `requestRaised` sospende l'adapter senza costruire chiavi con l'id del runtime.

## M2.3 — Daemon residente

**Implementata il 4 dicembre 2026** sul ramo `fabio/m2-3-resident-hub`, in attesa della revisione della PR e della CI.

**Specifica del 4 dicembre 2026.** M2.3 collega l'hub di M2.2 al binario `totum-daemon`. Restano fuori: endpoint della superficie B, controller, CLI `watch`/`decide`/`reply` (M3), rete, avvio automatico, adapter di prodotto. Decisioni nuove in AD-030 (da registrare con l'implementazione): revisione Totum distinta dalla revisione dell'adapter; supervisione senza quarantena; riepilogo pubblicato dal thread dell'hub.

### Revisione Totum e revisione dell'adapter (AD-030)

**Problema.** Oggi `SessionRecord.revision` è la revisione che l'adapter scrive nei suoi eventi, ma l'hub la fa avanzare anche da sé: la discovery porta a `offline` con `revision += 1`. Un adapter che riparte ricomincia dalle sue revisioni (l'adapter di riferimento riparte da 1) e il catalogo le rifiuta come regressive: è il punto lasciato aperto in M2.2. Lo stato `unknown` dopo la perdita dell'adapter aggiunge un terzo scrittore.

**Decisione.** Due contatori distinti, come nei sistemi in cui il server assegna la versione e il client ne porta una propria solo per l'ordine:

- `SessionRecord.revision` diventa la **revisione Totum**: avanza di uno a ogni cambio applicato alla sessione, qualunque ne sia l'origine (evento dell'adapter, discovery, perdita dell'adapter). È quella che `sessionUpdate.revision` pubblica e che il controller vede crescere sempre, anche fra generazioni.
- `SessionRecord.source_revision` (campo nuovo, `u64`) è la **revisione dell'adapter nella generazione corrente**: serve soltanto a scartare i duplicati e rifiutare le regressioni. Un evento con revisione uguale a `source_revision` è un duplicato; minore è `RegressiveRevision` come oggi; maggiore è applicato: `source_revision` prende la revisione dell'evento e `revision` avanza di uno.
- Una sessione nuova nasce con `revision` e `source_revision` a zero, come oggi.
- La discovery applica lo stato dichiarato a una sessione nota soltanto se `source_revision` è zero, cioè se la generazione corrente non ha ancora prodotto eventi per lei. È la regola di oggi (`record.revision == 0`) riferita al contatore giusto. Se la vista della sessione cambia (stato, modo, capability efficaci o assenti), `revision` avanza di uno, una volta sola per discovery. Il passaggio a `offline` resta com'è: `revision` avanza, `source_revision` non cambia.
- `RegistryEvent::Session.revision` resta la revisione dell'adapter: il journal non cambia forma per gli eventi esistenti e il replay ricalcola entrambi i contatori.
- Nessuna migrazione e nessun cambio di `SCHEMA_VERSION`: un journal scritto prima di M2.3 si rilegge; le revisioni Totum ricalcolate possono differire da quelle pubblicate allora, ma nessun journal è stato distribuito e i cursori non sopravvivono alla riapertura (AD-020).
- `sessionRevision` delle richieste (M2.1) resta la revisione dell'adapter e non viene confrontata con la revisione Totum.

### Perdita dell'adapter e stato `unknown`

- Nuovo evento del catalogo `RegistryEvent::AdapterLost { adapter_instance_id }`. Applicato, ogni sessione non conclusa di quell'istanza che non sia già `unknown` con `source_revision` zero passa a `unknown`: `revision` avanza di uno e `source_revision` torna a zero. Se nessuna sessione cambia, il registry non produce l'evento e nulla si journala. Il replay lo riapplica allo stesso modo.
- **Perdita durante la lettura.** Se la lettura di un adapter in `pump` o in `start_adapter` fallisce con un errore dell'host (processo terminato, canale chiuso, frame ostile, messaggio inatteso), o se un suo messaggio è rifiutato dal catalogo con un errore contestuale (`UnknownSession`, `AmbiguousSession`, `RegressiveRevision`), l'hub **perde** quell'adapter: termina il processo, journala `AdapterLost` per la sua istanza e pubblica la vista di ogni sessione cambiata. `pump` prosegue con gli altri adapter e restituisce `Ok`. Gli errori di journal e di codifica restano `Faulted` come in M2.2.
- Le richieste aperte di un adapter perso non cambiano in M2.3: la loro scadenza le chiude come oggi. Una richiesta ripresentata dalla generazione nuova passa da `readmit` come dopo la riapertura.
- **Sessioni scollegate all'avvio.** `Hub::mark_detached_unknown(&mut self) -> Result<usize, HubError>` journala `AdapterLost` per ogni istanza che ha sessioni non concluse e nessun adapter `Ready` con quell'identità in questo hub, pubblica le viste e restituisce quante sessioni sono cambiate. Il daemon la chiama una volta dopo `Hub::open`: lo stato journalato di una vita precedente non è attuale finché l'adapter non lo ridichiara. `Hub::open` non la chiama da sé: la riapertura di M2.2 continua a non pubblicare nulla.
- Dopo una perdita `adapter_state(name)` restituisce `Some(HostState::Stopped)`: la supervisione legge da lì che l'adapter va riavviato, senza un'API dedicata.

### Riavvio e nuova discovery nell'hub

- `start_adapter` su un adapter `Stopped` dopo una perdita avvia una generazione nuova (l'host incrementa `generation`), rifà discovery e collegamenti e pubblica le viste come in M2.2. Le sessioni tornano con gli stessi identificativi Totum perché l'adapter di riferimento conserva `adapter_instance_id`.
- `Hub::rediscover(&mut self, name: &str) -> Result<usize, HubError>`: discovery di un adapter `Ready`, collegamento delle sessioni non concluse non ancora collegate, barriera con ping e pubblicazione delle viste cambiate, come la seconda metà di `start_adapter`, che la riusa. Restituisce quante sessioni ha collegato.
- `Hub::adapter_generation(&self, name: &str) -> Option<u64>`: la generazione dell'host.
- **Niente quarantena nel daemon.** `HostConfig` riceve il campo pubblico `quarantine: bool`, vero con `HostConfig::new` come oggi. Con `false` l'host non entra mai in `Quarantined`: un avvio fallito lo lascia `Stopped`. `restart` e le costanti di prova dell'host restano per le prove di D6. La politica di riavvio del daemon è nel modulo nuovo, non nell'host.

### Modulo `resident` e thread dell'hub

Modulo nuovo `totum_daemon::resident`, in libreria:

- `pub fn backoff_delay(consecutive_failures: u32) -> Duration`: zero con zero fallimenti; poi 1, 2, 4, 8, 16, 32 secondi e 60 secondi da sette fallimenti in poi, senza overflow.
- `Supervisor`, che possiede `Hub` e per ogni adapter configurato tiene fallimenti consecutivi, istante del prossimo tentativo e istante dell'ultima volta in cui è diventato `Ready`. `Supervisor::tick(&mut self, now: Instant)` fa un giro:
  1. `pump` con budget `PUMP_BUDGET` (100 ms);
  2. per ogni adapter non `Ready` il cui tentativo è dovuto: `start_adapter`. Un successo azzera il prossimo tentativo; un fallimento, o una perdita osservata dal giro, incrementa i fallimenti consecutivi e fissa il tentativo dopo `backoff_delay`. Il primo avvio di ogni adapter è dovuto subito;
  3. i fallimenti consecutivi tornano a zero quando l'adapter resta `Ready` per `STABLE_AFTER` (60 secondi);
  4. `rediscover` per ogni adapter `Ready` ogni `DISCOVERY_INTERVAL` (30 secondi);
  5. pubblicazione del riepilogo.
  Se `pump` o un'altra chiamata restituisce `Faulted` o un errore di journal, il supervisore pubblica il riepilogo con stato `faulted`, ferma gli adapter e il thread termina; il daemon resta in esecuzione e continua a rispondere a `getStatus`.
- Se un giro non applica messaggi e non avvia nulla, il thread attende al più `IDLE_WAIT` (50 ms) prima del giro seguente: niente attesa attiva.
- Le costanti sono pubbliche nel modulo e non sono configurabili in M2.3.

### Avvio del daemon

L'ordine di `run_daemon` diventa:

1. `start()` come oggi: identità, configurazione, journal, endpoint amministrativo;
2. lettura di `adapters.json` dalla radice di stato con il lettore di D10. File assente: nessun adapter. File malformato o con un adapter non ammesso: avvio non riuscito con codice 1, messaggio che nomina `adapters.json`, nessuna prontezza. Non viene riletto;
3. per l'adapter `reference`: `HostConfig` con il programma della voce, nessun argomento, prodotto `reference`, superficie `synthetic`, `quarantine: false`;
4. `Hub::open` con il journal di `Startup`, poi `mark_detached_unknown`, poi primo riepilogo pubblicato (adapter in `starting`, generazione zero);
5. thread dell'hub con il `Supervisor`;
6. riga di prontezza ` pronto:` come oggi, senza attendere gli adapter; poi il canale amministrativo sul thread principale.

`Startup` cede il journal all'hub (per esempio con un metodo che lo consuma restituendo journal e listener). Un adapter che non parte, o un programma assente, non impedisce la prontezza.

### Riepilogo nella superficie A

`statusReport` riceve il campo facoltativo `hub`. Un rapporto senza il campo resta valido. Il daemon di M2.3 lo scrive sempre.

```json
"hub": {
  "state": "running",
  "adapters": [
    { "name": "reference", "state": "ready", "generation": 2, "consecutiveFailures": 1 }
  ],
  "sessions": {
    "total": 3,
    "ended": 0,
    "byState": [ { "state": "input", "count": 3 } ]
  }
}
```

- `state`: `running` oppure `faulted`.
- `adapters`: in ordine di nome, nomi distinti; al più 16 voci. `state` è `starting` (nessun tentativo ancora concluso), `ready` (host `Ready`) o `backoff` (in attesa del prossimo tentativo). `generation` è la generazione dell'host, zero prima del primo avvio. `consecutiveFailures` sono i fallimenti consecutivi del supervisore.
- `sessions.total`: sessioni nel catalogo; `ended`: quante sono concluse. `byState` conta le sessioni non concluse per stato: voci in ordine di nome dello stato, stati distinti, `count` maggiore di zero, al più una voce per stato. La somma dei `count` più `ended` è `total`; altrimenti il messaggio è rifiutato su `hub`.
- La decodifica rifiuta su `hub` un valore sconosciuto di un insieme chiuso, un campo obbligatorio assente e ogni vincolo violato; i campi sconosciuti si ignorano come nel resto del contratto.

Il thread dell'hub pubblica il riepilogo in una cella condivisa con `Status` (un `Arc<Mutex<…>>` tenuto soltanto per copiare o sostituire il valore, mai durante un'operazione di I/O). `getStatus` legge la cella e non attende mai il thread dell'hub. È l'unica memoria condivisa fra i due thread e non contiene stato di dominio: lo scrittore resta uno solo (AD-029).

### `totum status`

Dopo le righe di oggi, se il rapporto porta `hub`:

```text
Hub: attivo
Adapter reference: pronto, generazione 2, fallimenti consecutivi 1
Sessioni: 3, concluse 0
Sessioni input: 3
```

`Hub: bloccato` per `faulted`; stato dell'adapter `in avvio`, `pronto` o `in attesa di riavvio`; una riga `Sessioni <stato>: <n>` per voce di `byState`, nell'ordine del rapporto. Senza `hub` non stampa nulla di nuovo.

### Adapter di riferimento: modalità `exit-once`

`exit-once <marcatore>`: se il file marcatore non esiste lo crea, si comporta come `normal` e termina con codice zero 300 ms dopo aver risposto al primo ping. Se il marcatore esiste si comporta come `normal`. Serve a provare la perdita e il riavvio con lo stesso programma. Nessun'altra modalità cambia.

### Prove

| Prova | File | Cosa fissa |
| --- | --- | --- |
| c01–c08 | `crates/totum-contract/tests/m2_3_acceptance.rs` | `statusReport` con `hub` (round-trip, vuoto, senza `hub`), rifiuti su `hub`: somma discordante, `count` zero, stato ripetuto, adapter ripetuto, stato dell'adapter o dell'hub sconosciuto |
| r01–r09 | `crates/totum-reference-adapter/tests/m2_3_hub.rs` | `backoff_delay`; perdita in `pump` con `unknown` e revisione nuova, `pump` che resta `Ok`; vista `unknown` nello stream; riavvio con stessi id, revisione che cresce e nessuna regressione; `mark_detached_unknown` dopo la riapertura, idempotente; avvio dopo la riapertura; `AdapterLost` riletto dal replay; host senza quarantena; discovery identica che non scrive nel journal |
| p01–p07 | `crates/totum-daemon/tests/m2_3_resident.rs` (Unix) | Binario reale: sessioni dell'adapter abilitato nel riepilogo; daemon senza adapter; riavvio del daemon con catalogo ricostruito e sessioni `unknown`; adapter che muore, `unknown` e poi riavvio con generazione 2; programma assente che non blocca la prontezza e riprova; `adapters.json` malformato che fa fallire l'avvio; righe di `totum status` |

Le prove di processo usano script `/bin/sh` scritti dalla prova come programma dell'adapter, perché `adapters.json` non porta argomenti e l'host avvia l'adapter con l'ambiente vuoto: lo script contiene percorsi assoluti e usa soltanto comandi interni della shell e `exec`.

Nella stessa modifica delle prove, `crates/totum-cli/tests/status.rs` e `status_windows.rs` attendono dopo le righe di oggi anche `Hub: attivo` e `Sessioni: 0, concluse 0`, perché il daemon reale senza adapter scrive ora il riepilogo.

Le prove esistenti che confrontano `SessionRecord.revision` con una revisione dell'adapter non consecutiva si adattano confrontando `source_revision`: è l'unico adattamento ammesso oltre a quelli meccanici, e l'elenco delle prove toccate va nel rapporto.

### File che M2.3 tocca

`registry.rs`, `event_normalizer.rs` (se serve al replay di `AdapterLost`), `hub.rs`, `adapter_host.rs` (`quarantine`), `resident.rs` nuovo, `lib.rs`, `main.rs`, `startup.rs`, `admin/status.rs` e i server che lo clonano, `administration/adapters.rs` (solo lettura dall'avvio, se serve), `totum-contract` (`surface_a.rs` e validazione), `totum-cli/src/main.rs`, l'adapter di riferimento, `docs/admin.md`, `docs/registry.md`, `docs/decisions.md` (AD-030) e questa sezione con l'esito.

### Esito dell'implementazione (4 dicembre 2026)

Le 23 prove di accettazione di M2.3 passano senza modifiche su macOS — 8 del contratto, 8 dell'hub in libreria e 7 sul binario reale — insieme alle prove esistenti di D6–D10, M1, M2.1 e M2.2. Linux e Windows non sono eseguiti in locale: il workspace, prove comprese, è compilato per `x86_64-pc-windows-gnu` e `x86_64-unknown-linux-musl`. Tre prove supplementari in `crates/totum-reference-adapter/tests/m2_3_supervisor.rs` coprono il supervisore con un istante iniettato, così le attese si provano senza attendere davvero: il primo tentativo è dovuto subito e ogni fallimento raddoppia l'attesa fino al minuto; un adapter perso in `exit-once` viene riavviato dopo un secondo con gli stessi identificativi e la revisione Totum crescente, la discovery si ripete ogni trenta secondi e i fallimenti si azzerano dopo la stabilità; una scrittura rifiutata dal journal — un budget che non permette al file di crescere, dopo che lo spazio libero è stato riempito — blocca il supervisore, che pubblica `faulted`, ferma l'adapter e non gira più. Cinque prove unitarie in `resident.rs` coprono l'attesa crescente, la cella del riepilogo, un supervisore senza adapter, i conteggi del catalogo con le sessioni scollegate e il ciclo protetto dal panico; quattro nel `registry.rs` la perdita limitata alle sessioni non concluse dell'istanza, il suo replay, lo stato dichiarato che si applica solo prima del primo evento della generazione e la sessione conclusa; una in `event_normalizer.rs` la perdita nello stesso documento del dominio `registry`; una nel contratto verifica che i nomi wire degli stati coincidano con quelli serializzati.

Scelte e scostamenti rispetto al testo sopra, che resta la specifica:

- **Un avvio fallito non è un errore dell'hub.** `start_adapter` restituisce `Ok(0)` quando il programma non parte, l'handshake o la discovery falliscono o l'adapter si perde durante la prima lettura: l'hub lo ha già perso e la supervisione legge lo stato dell'host, come dice la specifica, per sapere che il tentativo è fallito. Restano errori le precondizioni del chiamante — adapter sconosciuto, già in esecuzione o non avviato, come esigono le prove di M2.2 — e le scritture fallite, che bloccano l'hub e ne fermano l'adapter.
- **Anche la discovery periodica può perdere l'adapter.** La specifica definisce la perdita per la lettura in `pump` e in `start_adapter`. `rediscover` riusa la stessa seconda metà di `start_adapter` e segue la stessa regola: un adapter che non serve la discovery viene perso e il supervisore conta un fallimento del giro, senza aspettare il giro seguente.
- **La perdita arresta l'adapter con la grazia di D6.** «Termina il processo» si attua con l'arresto cooperativo dell'host — `shutdown`, poi la terminazione entro due secondi — lo stesso di `close`. Un processo già terminato non costa alcuna attesa; il riferimento esce appena riceve `shutdown`.
- **Il riepilogo si pubblica soltanto quando qualcosa cambia.** La specifica elenca la pubblicazione come quinto passo di ogni giro. Il riepilogo non può cambiare senza un giro che applica messaggi, avvia o perde un adapter, rifà una discovery o azzera i fallimenti dopo la stabilità: il thread pubblica alla fine dei soli giri che fanno qualcosa, e il primo riepilogo è pubblicato prima che il thread parta. Venti copie al secondo su una cella che non cambia sarebbero state soltanto lavoro.
- **Nell'hub bloccato gli adapter già avviati restano `backoff`.** L'insieme chiuso non ha uno stato per «fermo e senza prossimo tentativo»: un adapter con un tentativo concluso resta `in attesa di riavvio` e lo stato `faulted` dell'hub dice che non ripartirà finché il daemon non riparte. `starting` resta riservato a nessun tentativo concluso.
- **La decodifica del riepilogo rifiuta sul campo `hub` o su un sottocampo.** Un valore sconosciuto di un insieme chiuso, un campo obbligatorio assente o un tipo errato sono rifiutati su `hub`; i vincoli — nomi distinti e in ordine, al più 16 voci, conteggio positivo, somma che dà il totale — su `hub.adapters`, `hub.sessions` o `hub.sessions.byState`.
- **Il nome dell'adapter nel riepilogo segue la regola degli identificatori.** La specifica non lo dice: si è applicata la regola di lavoro del contratto (non vuoto, al massimo 128 byte, caratteri `[A-Za-z0-9._:-]`), perché il nome è un identificatore e il limite di 16 voci da solo lascerebbe passare un nome di qualunque lunghezza. `limits.rs` riceve il limite delle 16 voci e questa regola.
- **Il nome wire degli stati vive nel contratto.** Ordinare `byState` per nome senza serializzare richiede di conoscere il nome di ogni stato: `SessionState::wire_name` è in `surface_c.rs`, con la prova che coincide con i nomi serializzati, così i nomi restano scritti in un solo posto.
- **L'hub usa la policy prudente e non legge `policy.json`.** La specifica fissa l'ordine di avvio e non comprende la policy locale di D10; in M2.3 nessun controller può decidere e la classificazione resta quella prudente di AD-019.
- **Il ciclo del thread è protetto dal panico.** La specifica non lo prevede. Se il thread dell'hub andasse in panico, morirebbe da solo lasciando gli adapter in esecuzione senza nessuno che li supervisioni e un riepilogo fermo a `running`: il ciclo è eseguito dentro `catch_unwind` e, dopo un panico, il supervisore riceve lo stesso esito di una scrittura fallita — riepilogo `faulted`, adapter fermati, nessun altro giro. Il panico resta segnalato dal sistema sul canale di errore. La regola «nessun panico nel codice di libreria su input esterni» non cambia: è una rete di sicurezza, non una licenza.
- **`Supervisor::hub` e `Hub::adapter_names`.** Il supervisore espone l'hub in sola lettura, perché una prova possa verificare che l'adapter è stato fermato; l'hub elenca i nomi configurati, perché il supervisore costruisca la propria supervisione senza duplicare l'elenco.
- **Prova esistente toccata.** `crates/totum-daemon/src/admin/windows/tests.rs` costruisce uno `statusReport` con un letterale: riceve il campo `hub: None`. È l'unico adattamento meccanico; nessuna prova esistente confrontava `SessionRecord.revision` con una revisione dell'adapter non consecutiva, quindi nessuna è passata a `source_revision`.
- **File toccati oltre l'elenco.** `surface_c.rs` (`wire_name`), `limits.rs`, `lifecycle.rs` (`generation` e il terzo evento nel conteggio della discovery), `admin/mod.rs` (la cella e i tipi del riepilogo riesportati alla CLI, che non dipende dal contratto), `admin/windows/server.rs` e `admin/server.rs` (`summary`), `admin/windows/tests.rs`. `administration/adapters.rs` non è cambiato: il lettore di D10 bastava.
- **Documentazione oltre l'elenco.** `README.md`, `docs/cli.md`, `docs/adapter-host.md` e `docs/administration.md` dichiaravano che il daemon non avvia adapter: sono stati aggiornati.
- **Crescita del journal (rilievo sulla specifica, superato nella seconda tornata).** Ogni discovery si journala per intero, com'è regola di D7, e la discovery periodica è ogni 30 secondi: con il riferimento ogni giro scrive un record di circa 1,5 KiB, misurati, cioè circa 4 MiB al giorno per adapter. Il budget del journal è ancora la soglia provvisoria di 8 MiB di AD-025 e nessuna retention è pianificata né esposta da un comando: un daemon con un adapter abilitato raggiunge la capacità in circa due giorni, l'hub passa a `faulted` e l'avvio successivo fallisce nello scollegamento delle sessioni finché il journal non recupera spazio. Un valore di prodotto per Q23 e una pianificazione della retention, oppure una discovery journalata soltanto quando cambia il catalogo — che richiede di cambiare la regola di D7 e la prova di D7 che la fissa — vanno decisi prima di qualunque distribuzione. La seconda tornata ha adottato la discovery journalata soltanto quando cambia il catalogo; Q23 e la retention restano aperti.
- **Resta aperto per M3.** Le richieste aperte di un adapter perso restano pendenti fino alla scadenza. La supervisione non scrive record diagnostici di D10: perdita e riavvio si osservano soltanto con `totum status`. Una prova con due adapter non è possibile con il riferimento, che dichiara un'istanza fissa, quindi la prosecuzione di `pump` con gli altri adapter dopo una perdita è provata dal codice e da un solo adapter. Il thread dell'hub fa un sondaggio ogni 50 ms: nessuna attesa attiva, ma nemmeno una notifica dall'host quando arriva un messaggio.

**Seconda tornata (4 dicembre 2026).** Le 24 prove di accettazione di M2.3 passano senza modifiche — 8 del contratto, 9 dell'hub in libreria e 7 sul binario reale — insieme alle prove esistenti di D6–D10, M1, M2.1 e M2.2. Scelte fatte per i punti della «Revisione della prima tornata»:

- **Discovery nel journal soltanto se cambia il catalogo.** `Registry::apply_discovery` restituisce `Option<RegistryEvent>`: ogni scrittura dello snapshot è preceduta dal confronto con ciò che il catalogo già ha, e l'evento esiste soltanto se qualcosa è cambiato — runtime, progetti, sessioni nuove, stato, modo, capability efficaci, capability assenti, `offline` e identità dichiarata dell'adapter. I conteggi dell'esito non vengono più dall'evento journalato ma dallo snapshot dell'adapter. `AdapterLifecycle::discover` scrive soltanto in quel caso e `DiscoveryOutcome` lo dichiara: `journal_sequence` è `Option<u64>`, `None` quando nulla è stato scritto, e `is_journaled()` lo riassume. L'hub non pubblica viste per una discovery identica: il confronto fra il catalogo di prima e quello di dopo, che già decide le viste, resta vuoto. Prove: `m2_3_r09`; due unitarie in `registry.rs` (ogni aspetto che cambia produce un evento e la ripetizione no, con il replay degli eventi prodotti che ricostruisce il catalogo; uno snapshot superato da un evento della generazione non è un cambio); una sul ciclo di vita con il riferimento in `m2_3_hub_rules.rs` (la discovery identica non si journala, dopo una perdita sì); una sul supervisore in `m2_3_supervisor.rs` (la discovery periodica identica non fa crescere il journal). **Prova esistente toccata:** `crates/totum-reference-adapter/tests/lifecycle.rs`, la prova di D7 che attendeva il journal di una discovery identica: dopo il riavvio attende ora `journal_sequence` `None` e `is_journaled()` falso, e per la prima attende `Some(1)`; il replay e il catalogo finale sono confrontati come prima. Le altre prove esistenti sono state adattate meccanicamente al tipo di ritorno con un `.expect` sulla prima discovery, che crea il catalogo: `registry.rs` (due), `event_normalizer.rs` (due), `tests/m1_registry.rs` (due), `tests/registry_journal.rs` (una) e l'attrezzatura di `resident.rs` (una); in `replay_rebuilds_the_same_catalog_and_keeps_ended_sessions` la discovery vuota che segue la fine della sessione non produce più evento — la prova lo afferma — e il replay riceve i due eventi journalati.
- **Ogni perdita arriva al catalogo.** L'hub applica la perdita nel punto in cui vede l'host cambiare stato: anche la consegna di una decisione che fallisce lasciando l'host non più pronto perde l'adapter nello stesso punto, senza aspettare la lettura successiva, e l'errore della consegna resta al chiamante. `Hub::mark_lost(name)` è l'operazione idempotente che applica la perdita a un adapter configurato non più pronto e restituisce quante sessioni sono cambiate: un adapter pronto o senza istanza dichiarata non cambia nulla, un nome non configurato è `UnknownAdapter`. Il supervisore la chiama in ogni ramo che conclude un fallimento — tentativo fallito, discovery che ha perso l'adapter, perdita osservata dal giro — attraverso un unico punto, così `consecutiveFailures` cresce soltanto dopo che la perdita è nel catalogo; dove l'hub l'aveva già applicata, la chiamata non scrive nulla. `Supervisor::close` restituisce il journal come `Hub::close`, perché una prova possa leggerlo. Prove in `m2_3_hub_rules.rs` e `m2_3_supervisor.rs`: una consegna che ferma l'adapter lascia le sessioni `unknown`, pubblica le viste e journala un solo `adapterLost`; `mark_lost` ripetuto non scrive; un adapter mai avviato o pronto non cambia nulla; la perdita osservata dal supervisore arriva al catalogo una sola volta. La modalità di prova `stray-event-on-operation` dell'adapter di riferimento, identica a `requests` ma con un evento per una sessione non collegata prima di rispondere a un'operazione, serve alla prima.
- **I punti bassi.** `drain` conta `applied` soltanto dopo che il messaggio è stato applicato: un messaggio rifiutato dal catalogo che fa perdere l'adapter non conta più (nessuna prova diretta: il percorso esige un rifiuto del catalogo su un evento che l'host ha accettato, e il riferimento non lo produce). `configured_adapters` rifiuta con `ResidentError::UnsupportedAdapter`, prima di leggere il programma, una voce diversa da `reference`, con un messaggio che nomina `adapters.json`, l'adapter e l'unico ammesso: due prove unitarie in `resident.rs`, una sulla voce e una sul file. La cella del riepilogo conserva `Option<Arc<HubSummary>>`: `publish` crea l'`Arc`, la lettura copia soltanto l'`Arc` sotto il lock e clona il valore fuori dal lock, così l'API della cella non cambia e `admin/status.rs` non è toccato; la prova unitaria verifica che due letture condividono lo stesso riepilogo e che una pubblicazione ne crea uno nuovo. `Supervision` conserva l'istante dell'ultimo fallimento e `attempt_due` confronta la durata satura trascorsa con `backoff_delay`: non c'è più un istante da sommare e quindi nessun trabocco; una prova unitaria verifica, fino a `u32::MAX` fallimenti consecutivi, che il tentativo non è mai dovuto nello stesso istante e lo è dopo l'attesa. Otto prove unitarie in `resident.rs` coprono l'attesa crescente, la cella del riepilogo, un supervisore senza adapter, i conteggi del catalogo con le sessioni scollegate, il ciclo protetto dal panico, l'attesa senza trabocco e i due rifiuti di un adapter non ammesso. Linux e Windows non sono eseguiti in locale: in questa tornata il workspace, prove comprese, passa `cargo check --all-targets` per `x86_64-pc-windows-gnu` e `x86_64-unknown-linux-musl`, senza collegamento né esecuzione.

### Revisione della prima tornata (4 dicembre 2026)

Le 23 prove passano. GLM nel rapporto e DeepSeek nella revisione indipendente hanno trovato un difetto di questa specifica e alcuni punti del codice; Claude ha corretto la prova `p06`, che scriveva `adapters.json` a 0644 e quindi provava il rifiuto per i permessi invece del contenuto malformato. La seconda tornata corregge:

- **Alta — la discovery periodica riempie il journal (difetto della specifica).** D7 journala ogni discovery: con una discovery ogni 30 secondi sono circa 1,5 KiB a giro, 4 MiB al giorno per adapter, e con il budget provvisorio di 8 MiB (AD-025) l'hub va in `faulted` in circa due giorni. Nuova regola: **una discovery si journala soltanto se cambia il catalogo** (runtime, progetti, sessioni nuove, stato, modo, capability efficaci, capability assenti, `offline`). Una discovery identica non produce `RegistryEvent::Discovery`, non scrive nulla e non pubblica viste; il replay resta identico perché applicarla non cambierebbe nulla. `DiscoveryOutcome` dice se l'evento è stato journalato. Prova nuova `m2_3_r09`: tre `rediscover` identiche non fanno crescere il journal. Una prova esistente di D7 che attende il journal di una discovery identica si adatta a questa regola ed entra nell'elenco del rapporto; `docs/registry.md` cambia la frase «La discovery viene journalata sempre».
- **Media — perdita osservata soltanto dal supervisore.** Il ramo di `settle` che vede un adapter non più `Ready` registra il fallimento ma non journala `AdapterLost`. Ogni passaggio da `Ready` a non `Ready` deve produrre la perdita nel catalogo: o l'hub la applica sempre nel punto in cui l'host cambia stato, o il supervisore chiama un'operazione idempotente dell'hub che la applica (nessuna scrittura se nulla cambia). Prova supplementare dell'implementatore.
- **Bassa.** `drain` conta `applied` soltanto per i messaggi applicati, non per quelli che hanno causato la perdita. `configured_adapters` rifiuta esplicitamente con `ResidentError` una voce diversa da `reference`, senza dipendere soltanto dal lettore di D10. La cella del riepilogo conserva `Arc<HubSummary>`: sotto il lock si copia solo l'`Arc`. In `Supervision::failed` un trabocco dell'istante non rende il tentativo immediato.
- **Resta per M3.** L'hub usa la policy prudente di AD-019 e non legge `policy.json`: va collegato quando un controller può decidere.

- **Revisione di Claude dopo la seconda tornata.** Una discovery che cambiava modo o capability di una sessione nota la journalava senza far avanzare la revisione Totum: il controller avrebbe ricevuto due viste diverse con la stessa revisione. Ora ogni cambio della vista fa avanzare la revisione una volta per discovery; prova unitaria `a_discovery_that_changes_the_view_advances_the_totum_revision_once` in `registry.rs`.

## Avvio di una sessione dal controller (N3, AD-059)

Dal 19 dicembre 2026 l'hub ha `Hub::start_session`, `Hub::list_projects` e `Hub::take_log_events`, specificati in [new-session.md](new-session.md), di cui ripetiamo le regole che toccano il nucleo:

- l'elenco dei progetti arriva con `HubOptions::projects` ed è dell'hub: è l'unico a risolvere un `projectId` in un `cwd`, che va soltanto all'adapter; dal N7 (AD-059) `Hub::replace_projects` gli consegna l'elenco com'è rimasto scritto dopo una modifica fatta con il daemon acceso — `addProject` o `removeProject` sul canale amministrativo, serviti sul thread dell'hub stesso —, così `listProjects` e `startSession` la vedono senza riavvio: nulla si journala in quel passo, perché l'evento `projectChanged` l'ha pubblicato la modifica;
- un avvio segue l'ordine fissato: grant, comando già registrato, progetto e prodotto, conferma, scadenza e limite di uno in corso, e soltanto alla fine `accepted` e il `sessionStart`; l'esito non si attende;
- gli avvii in corso vivono in memoria per adapter e per operazione: una perdita li chiude come `outcomeUnknown` con `connectionLost` prima di toccare il catalogo, anche se nessuna sessione cambia;
- `AdapterEvent::SessionStartResult` si applica dopo la verifica di provenienza: catalogo e comando si chiudono in un solo `append`, la sessione nuova è collegata e pubblicata a revisione zero; una violazione sospende l'adapter, un risultato per un'operazione non in corso lo perde.

## Regole per l'implementatore (tutte le fasi)

1. Non modificare le prove di accettazione della fase né le loro fixture. Se una prova sembra sbagliata, scriverlo nel rapporto.
2. Le prove esistenti si toccano soltanto per adattarle meccanicamente. Nessuna asserzione si rimuove o si indebolisce.
3. Nessuna dipendenza nuova; nessuna modifica a `Cargo.lock`, `rust-toolchain.toml`, `.github/`, `AGENTS.md` o al perimetro delle dipendenze.
4. Nessun `unwrap`/`expect`/`panic!` nel codice di libreria su input esterni. La decodifica resta senza panici.
5. Commenti e documenti in italiano, identificatori in inglese.
6. Comandi con CPU bassa: `nice -n 19 env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo …`, uno alla volta.
7. Un solo commit con i file aggiunti per nome, senza push.

Verifica finale, nell'ordine:

```bash
git diff --check
nice -n 19 cargo fmt --check
nice -n 19 env CARGO_BUILD_JOBS=2 cargo clippy --locked --workspace --all-targets -- -D warnings
nice -n 19 env CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo test --locked --workspace
```

## Checklist della revisione (M2.3)

- Le 24 prove di accettazione di M2.3 passano senza modifiche, insieme a tutte le prove esistenti; `status.rs` e `status_windows.rs` cambiano soltanto per le due righe dell'hub.
- `revision` avanza di uno per ogni cambio applicato, qualunque sia l'origine; `source_revision` decide duplicati e regressioni e torna a zero soltanto con `AdapterLost`. Nessun altro punto del codice confronta la revisione Totum con quella dell'adapter.
- `AdapterLost` non si journala quando non cambia nulla e il replay lo riapplica in modo identico.
- Una discovery identica alla precedente non produce `RegistryEvent::Discovery`, non scrive nel journal e non pubblica viste; una che cambia il catalogo sì, e il replay degli eventi journalati ricostruisce il catalogo live.
- Ogni passaggio di un host da `Ready` a uno stato diverso produce la perdita nel catalogo, una volta sola: l'hub la applica dove vede lo stato cambiare, anche in una consegna, e `mark_lost` ripetuto dal supervisore non scrive nulla.
- Un errore dell'host o un errore contestuale del catalogo di un adapter non esce da `pump` né da `start_adapter` come errore dell'hub; journal e codifica restano `Faulted`.
- Il thread dell'hub non attende mai in modo attivo: con nulla da fare dorme al più `IDLE_WAIT`. `getStatus` non attende mai il thread dell'hub e il lock della cella non è tenuto durante l'I/O.
- La prontezza non attende alcun adapter; `adapters.json` malformato ferma l'avvio con codice 1 prima della prontezza.
- Nessuna quarantena nel daemon; le prove di D6 sulla quarantena restano verdi con `HostConfig::new`.
- Nessuna dipendenza nuova, nessun `unwrap`/`expect`/`panic!` su input esterni nel codice di libreria, commenti in italiano.

## Checklist della revisione (M2.2)

- [ ] Le 26 prove M2.2 passano; nessuna prova esistente è indebolita.
- [ ] `git diff <base> -- .github Cargo.lock rust-toolchain.toml AGENTS.md crates/totum-daemon/tests/dependency_perimeter.rs` è vuoto.
- [ ] Nessun lock, `Mutex`, `Rc<RefCell>` o thread nel modulo `hub`.
- [ ] Il grant si verifica prima di rivelare lo stato di una richiesta.
- [ ] Nessun id del runtime nei payload degli stream (nel M2.2; dal C3 valgono i due riferimenti opachi di AD-038).
- [ ] Una richiesta senza provenienza verificata non si apre, non si journala, non si pubblica.
- [ ] `RuntimeResolution` sostituito dal tipo del contratto senza cambiare il journal.
- [ ] Le prove D6–D9 esistenti passano invariate.
- [ ] CI verde sui 14 job.

## Checklist della revisione (M2.1)

- [ ] Le 22 prove M2.1 passano; nessuna prova esistente è indebolita.
- [ ] `git diff <base> -- .github Cargo.lock rust-toolchain.toml AGENTS.md crates/totum-daemon/tests/dependency_perimeter.rs` è vuoto.
- [ ] `RequestKind`, `StructuredAction` e `ActionDigest` sono riusati dalla superficie B, non duplicati.
- [ ] Una classe di rischio sconosciuta diventa assente, mai una classe inventata.
- [ ] La modalità `normal` dell'adapter è identica a prima.
- [ ] `protocol.md` documenta i due messaggi e le due modalità di prova.
- [ ] CI verde sui 14 job.
