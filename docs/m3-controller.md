# M3 — Superficie B locale e CLI di prova

**Specifica del 4 dicembre 2026.** Il proprietario ha autorizzato M3 «come nel piano», da avviare dopo M2.3, e ha deciso grant gerarchici al posto della corrispondenza esatta di D9 ([AD-031](decisions.md#ad-031--grant-gerarchici-m3)). M3 espone la superficie B sullo stesso account: un controller di prova `local-test` e i comandi `totum watch`, `totum decide` e `totum reply`. Non è un collegamento operativo: niente rete, niente pairing, niente chiavi del controller, niente app.

**Criterio di uscita del piano.** Dalla CLI si vedono lo snapshot e lo stream, si decide una richiesta e si invia un comando all'adapter sintetico. Una connessione da un altro account è rifiutata.

## Fasi

| Fase | Contenuto | Prove |
| --- | --- | --- |
| **M3.1** | Grant gerarchici in streams, autorizzazione e hub; sei messaggi nuovi della superficie B per controllare lo stream; controller `local-test` nel registro, abilitato e disabilitato dall'amministrazione locale | `m3_1_acceptance.rs` (10), `m3_1_grants.rs` (7), `m3_1_local_test.rs` (4), più 13 prove di `m3_1_wire.rs` e 4 di `m3_1_local_test_rules.rs` aggiunte dall'implementatore |
| **M3.2** | Endpoint `controller.sock` su macOS e Linux, attivo soltanto con `local-test` abilitato, servito da thread che parlano con il thread dell'hub per canali; `totum watch`, `decide`, `reply`; due codici d'errore nuovi | `m3_2_acceptance.rs` (1), `m3_2_controller.rs` (11), più 39 prove di libreria, 8 di `m3_2_endpoint.rs` e 8 di `m3_2_rules.rs` aggiunte dall'implementatore |
| **M3.3** | Named pipe del controller su Windows, con l'autenticazione dei due estremi di AD-024 e I/O sovrapposto per leggere e scrivere sulla stessa connessione; modalità dell'adapter di riferimento dal nome del file; endpoint del controller in `totum doctor` | `m3_3_windows.rs` (10, solo Windows, eseguite in CI) |

Come per M2, la seconda fase si apre dopo il merge della prima, perché dipende dalle API che la prima fissa.

## M3.1 — Grant gerarchici, messaggi dello stream, `local-test`

### Grant gerarchici (AD-031)

- **Copertura.** Un grant è un insieme di destinazioni: `hub`, `project:<p>`, `session:<s>`. Copre una sessione se contiene `hub`, oppure `project:<p>` con `p` uguale al progetto della sessione, oppure `session:<s>` con `s` uguale alla sessione. La stessa regola vale per la visibilità degli eventi negli stream e per l'autorizzazione delle decisioni.
- **Progetto della sessione.** È il `projectId` che la vista `sessionUpdate` pubblica, cioè l'identificativo del progetto dichiarato dall'adapter. Finché non esistono identificativi Totum per i progetti, un grant di progetto copre ogni sessione la cui vista porta quel `projectId`, anche se viene da adapter diversi. AD-031 registra questo limite.
- **Evento con ambito completo.** `StreamEvent` riceve il campo facoltativo `project: Option<ProjectId>`. Nel journal si chiama `project`, è omesso quando manca e un documento senza il campo si rilegge. L'hub lo valorizza per ogni `sessionUpdate` e `requestUpdate` con il progetto della sessione, così il filtro decide senza consultare il catalogo.
- **Visibilità.** `Grants::allows(&Destination)` diventa `Grants::covers(&StreamEvent) -> bool`:
  - un evento con destinazione `hub` è coperto soltanto da `hub`;
  - un evento con destinazione `project:<p>` è coperto da `hub` o da `project:<p>`;
  - un evento con destinazione `session:<s>` è coperto da `hub`, da `session:<s>` o da `project:<p>` quando l'evento porta `project` uguale a `p`.

  Snapshot, ripresa e `poll` usano tutti `covers`.
- **Eventi senza progetto.** Un evento di sessione scritto prima di M3.1 non ha `project`: lo coprono soltanto `hub` e `session:<s>`. Niente migrazione e nessun `SCHEMA_VERSION` nuovo, perché il decoder accetta entrambe le forme.
- **Autorizzazione.** `authz::Grant` conserva le destinazioni al posto del solo insieme di sessioni. `allows_session(&SessionId)` diventa `covers_session(&SessionId, &ProjectId) -> bool`, con la regola di copertura. In `submit` l'hub legge il progetto della sessione dal catalogo e verifica la copertura come primo controllo dopo il controller, come in M2.2. Una sessione che il catalogo non conosce non è coperta da `project:<p>`, ma resta coperta da `hub`: il punto 4 di `submit` risponde poi `targetUnavailable`, come oggi per una richiesta assente.
- **Registrazione.** `register_controller` resta com'è: una destinazione `session:<s>` sconosciuta al catalogo è `UnknownDestination`; `hub` e `project:<p>` non si verificano. Grant con destinazioni annidate, per esempio `hub` e `session:<s>`, sono ammessi: la copertura non ne conta i duplicati e lo stesso evento si consegna una volta.
- **Cursori e revisione dei grant** restano come in D9 e AD-020.

### Messaggi della superficie B per lo stream

Sei tipi nuovi, soltanto sulla superficie `controller`, versione invariata 1.0 come per AD-027. Le risposte portano nell'envelope `correlationId`, uguale all'`id` della richiesta; le consegne spontanee non lo portano.

| Tipo | Direzione | Campi |
| --- | --- | --- |
| `streamOpen` | client → hub | `cursor` facoltativo |
| `streamSnapshot` | hub → client | `events`, `final`, `cursor` |
| `streamResumed` | hub → client | `cursor`, `upToDate` |
| `resyncRequired` | hub → client | `reason` |
| `streamDelivery` | hub → client | `seq`, `cursor`, `message` |
| `heartbeat` | hub → client | `cursor` facoltativo, `upToDate` |

- **`cursor`:** stringa opaca da 1 a 128 byte ASCII stampabili, senza spazi.
- **`streamSnapshot`:**
  - `events` è un array di documenti B completi, da 0 a `MAX_SNAPSHOT_EVENTS` (32);
  - `final` è un booleano;
  - `cursor` è obbligatorio quando `final` è vero e vietato quando è falso.

  Uno snapshot occupa uno o più messaggi con lo stesso `correlationId`; soltanto l'ultimo ha `final: true` e il cursore. Ogni messaggio resta entro `MAX_MESSAGE_BYTES`.
- **`resyncRequired.reason`:** uno di `invalidCursor`, `grantsChanged`, `epochChanged`, `retentionExpired`. Risponde a `streamOpen` con `correlationId`, oppure arriva senza correlazione quando i grant cambiano a stream aperto.
- **`streamDelivery`:** `seq` è un intero da 1 in su; `message` è un documento B completo.
- **Documenti incorporati.** Un elemento di `events` o il campo `message` è un messaggio completo, con envelope, della superficie `controller` e di tipo `sessionUpdate` o `requestUpdate`. Qualunque altro tipo o superficie, compreso un messaggio di stream incorporato, è rifiutato sul campo che lo contiene (`events` o `message`). L'envelope incorporato si valida come uno di primo livello, versione compresa.
- **Valori sconosciuti.** Un valore sconosciuto di un insieme chiuso o un vincolo violato è rifiutato sul campo. I campi sconosciuti si ignorano, come nel resto del contratto.

Il contratto fissa soltanto il formato. In M3.1 nessuno produce questi messaggi: l'endpoint e la traduzione da `Snapshot`, `Poll` e `Heartbeat` arrivano in M3.2.

### Controller `local-test`

- **Identità.** Id riservato `local-test` nel registro `controllers.json`, con nome `Prova locale` e grant fissi: `maxClass` `high`, tipi `approval` e `input`, destinazione `hub`. In M3.2 la connessione dallo stesso account verificato parla come `local-test` se la voce è attiva.
- **Comandi.** `totum controllers local-test enable [--confirm]` e `totum controllers local-test disable`, con la regola di D10: daemon fermo e stato inizializzato. Abilitare è un ampliamento e richiede `--confirm`; senza, l'uscita è 1 con «conferma esplicita richiesta» e nulla cambia. Disabilitare non richiede conferma.
- **Abilitazione.** Se la voce non esiste viene creata attiva a revisione 1. Se esiste revocata torna attiva e la sua revisione avanza. Se è già attiva non cambia nulla e l'uscita è 0 con «nessuna modifica». La revisione dei grant del registro avanza a ogni cambio.
- **Disabilitazione.** Revoca la voce come `controllers revoke`. Se la voce è assente o già revocata non cambia nulla.
- **Ritorno da revocato ad attivo.** È consentito **soltanto** per `local-test`, perché la sua identità è l'account stesso e non esiste una chiave da revocare. Per ogni altro controller la revoca resta definitiva.
- **Eventi.** Ogni cambio pubblica `controllerChanged` nel journal: con il tipo nuovo `enabled` per l'abilitazione e con `revoked` per la disabilitazione.
- **Grant fissi.** `controllers grants local-test …` e `controllers rename local-test …` sono rifiutati con uscita 1 e un messaggio che dice che i grant di `local-test` sono fissi. `controllers revoke local-test` equivale a `disable`.
- **Uso.** Il testo d'uso della CLI elenca le due voci nuove.

### Prove

| Prova | File | Cosa fissa |
| --- | --- | --- |
| c01–c10 | `crates/totum-contract/tests/m3_1_acceptance.rs` | Round-trip dei sei messaggi; tipi soltanto sulla superficie `controller`; snapshot finale con cursore e parziale senza; limite di 32 eventi; documento incorporato di tipo o superficie errati, o con un messaggio di stream; `seq` zero; motivo sconosciuto; cursore vuoto, troppo lungo o con spazi |
| g01–g07 | `crates/totum-reference-adapter/tests/m3_1_grants.rs` | Grant `hub` registrato prima delle sessioni che le vede tutte; grant di progetto che vede soltanto quel progetto; grant di sessione invariato; decisione con grant `hub`; decisione fuori dal progetto rifiutata con `SessionNotGranted` prima di ogni altra informazione; consegna dal vivo con `poll`; replay dopo la riapertura con il progetto journalato |
| l01–l04 | `crates/totum-cli/tests/m3_1_local_test.rs` | Abilitazione con e senza conferma, idempotenza; disabilitazione e riabilitazione con revisione nuova; grant e nome fissi; rifiuto a daemon in esecuzione |

### File che M3.1 tocca

`streaming.rs`, `authz.rs`, `hub.rs`, `controller_registry.rs`, `administration/`, `totum-contract` (`surface_b.rs`, `message.rs`, `limits.rs` e validazione), `totum-cli/src/main.rs`, `docs/protocol.md`, `docs/d9-cursors.md`, `docs/authz.md`, `docs/administration.md`, `docs/cli.md`, `docs/decisions.md` (AD-031, già scritta: se ne aggiorna soltanto lo stato) e questa sezione con l'esito.

### Esito dell'implementazione (4 dicembre 2026)

Implementata il 4 dicembre 2026 sul ramo `fabio/m3-local-controller`. Nessuna dipendenza nuova, nessuna versione di protocollo cambiata e nessun `SCHEMA_VERSION` incrementato; `Cargo.lock`, `rust-toolchain.toml`, `.github/`, `AGENTS.md` e `dependency_perimeter.rs` sono invariati.

**Prove di accettazione.** I tre file non sono stati modificati. Passano le 10 prove di `m3_1_acceptance.rs` e le 7 di `m3_1_grants.rs`, insieme alle prove esistenti di D6–D10, M1, M2.1, M2.2 e M2.3. Di `m3_1_local_test.rs` passano `l03` e `l04`; **`l01` ed `l02` non passano per un difetto del loro helper**, non dell'implementazione: `journal_events` legge il journal con `read_after(0, 64)`, ma il journal ammette pagine da 1 a 16 record (`MAX_PAGE` in `journal.rs`; l'helper gemello di `d10_commands.rs` usa 16), quindi la lettura risponde `InvalidPage` in `controller_changes`, prima di asserire qualsiasi cosa sull'implementazione. Con una copia temporanea della prova in cui il solo `64` diventa `16` le quattro prove passano; la copia è stata rimossa. Come chiede il regolamento la prova non è stata toccata: la correzione è quel solo numero, e spetta a chi custodisce le prove. Claude ha poi corretto l'helper (commit `c439dd2`), che ora scorre il journal a pagine da 16: le quattro prove passano.

**Prove aggiunte.** Tredici in `crates/totum-contract/tests/m3_1_wire.rs`: i valori decodificati e l'appartenenza alla sola superficie del controller, la correlazione obbligatoria, facoltativa o vietata per tipo, i tipi errati dei campi, il messaggio di stream annidato rifiutato senza seguirne la profondità e il documento oltre la profondità del lettore JSON rifiutato senza panico, un documento incorporato validato come uno di primo livello, i campi sconosciuti di un documento incorporato, i rifiuti simmetrici in codifica e l'assenza di panici sui byte troncati o alterati. Una in `fixtures.rs` sui valori decodificati delle otto fixture, che entrano anche in `VALID_FIXTURES`. Otto unitarie in `streaming.rs` sulla copertura e sul progetto nell'evento, due in `authz.rs` sulla copertura dei grant e sull'autorizzazione, due in `controller_registry.rs` su `local-test`. Quattro in `crates/totum-cli/tests/m3_1_local_test_rules.rs`: gli usi errati che escono con 2 prima di toccare lo stato, la revoca di una voce assente, i grant fissi rifiutati prima della conferma e il conteggio degli eventi di abilitazione, disabilitazione e riabilitazione, letto con il limite di pagina del journal.

Scelte fatte e scostamenti dal testo sopra, che resta la specifica:

- **La correlazione ha tre stati.** L'envelope ammetteva `correlationId` obbligatorio o vietato. `resyncRequired` lo porta quando risponde a uno `streamOpen` e non lo porta quando arriva a stream aperto: `MessageType::correlation` restituisce `Required`, `Optional` o `Forbidden`. `streamSnapshot` e `streamResumed` lo richiedono; `streamOpen`, `streamDelivery` e `heartbeat` lo rifiutano. `requires_correlation` resta ed è vero soltanto per `Required`.
- **`final` è una parola riservata di Rust.** Il campo si chiama `is_final` e sulla rete si chiama `final`.
- **Il documento consegnato sta dietro un puntatore.** `StreamDelivery.message` è `Box<Message>`: un messaggio contiene un corpo, che può essere una consegna, e senza il puntatore il tipo sarebbe ricorsivo di dimensione infinita. `events` è un `Vec<Message>`.
- **Il tipo incorporato si controlla prima di leggerlo.** Il decoder guarda il `type` dichiarato e rifiuta subito ciò che non è `sessionUpdate` o `requestUpdate`, poi decodifica il documento con lo stesso percorso di un messaggio di primo livello. Così un messaggio di stream annidato in un altro non viene letto a sua volta e la profondità di decodifica non segue l'annidamento dell'input; i due tipi ammessi non incorporano nulla.
- **Codifica e documento incorporato hanno la stessa forma.** `Message::to_object` costruisce l'oggetto unico con envelope e payload allo stesso livello: `encode` lo scrive e `Serialize for Message` lo usa dentro `events` e `message`.
- **`covers_session` riceve `Option<&ProjectId>`.** La specifica scrive `&ProjectId`, ma dispone anche che una sessione che il catalogo non conosce non è coperta da `project:<p>` e resta coperta da `hub`: serve il caso senza progetto.
- **Il progetto viaggia con l'ammissione.** `authorize` verificava l'appartenenza esatta della sessione; con la gerarchia gli serve il progetto, che l'adapter non riporta. L'hub lo legge dal catalogo all'apertura e lo mette nel `RequestDraft`; l'ammissione lo conserva e `readmit` lo riceve. Il descrittore sulla rete non cambia. Una sessione non cambia mai progetto nel catalogo, quindi il progetto dell'ammissione e quello letto in `submit` coincidono.
- **`subscribe` e `check_read` coprono per destinazione.** Ricevono una destinazione, non un evento: `hub` copre tutto e ogni altra destinazione copre soltanto se stessa. La specifica non li nomina; una sessione di un progetto concesso resta fuori perché non c'è un progetto da confrontare.
- **La pubblicazione legge il progetto dal catalogo.** `Hub::session_project` lo restituisce per la vista e per lo stato della richiesta; una richiesta la cui sessione il catalogo non ha si pubblica senza progetto, coperta soltanto da `hub` e dalla sua sessione. Un identificatore che il contratto rifiuta blocca l'hub come ogni altro errore di pubblicazione.
- **`register_controller` non cambia**, ma il grant di autorizzazione ora riceve tutte le destinazioni, non soltanto le sessioni.
- **Il rifiuto dei grant fissi sta nel registro.** `controller_registry::check_fixed` e `RegistryError::FixedGrants` valgono per `rename` e `set_grants`; l'amministrazione ripete il controllo prima di quello della conferma, così `grants local-test` risponde «fissi» anche a un ampliamento senza `--confirm`. Il messaggio nomina `local-test` e i due comandi.
- **`revoke local-test` inoltra a `disable`.** Il registro offre `enable_local_test` e `disable_local_test`; `Administration::revoke` riconosce la voce riservata, così una voce assente non è un errore e l'uscita è 0 con «nessuna modifica».
- **La riabilitazione ripristina nome e grant fissi.** Una voce `local-test` attiva con grant diversi — si ottiene soltanto scrivendo nel file a mano — resta com'è, come dice la specifica; il registro non la rifiunge in lettura. M3.2, che parlerà come `local-test` se la voce è attiva, dovrà decidere se fidarsi del file o dei grant fissi.
- **Le opzioni di `local-test` sono decise prima dello stato.** `controllers local-test` senza azione, un'azione ignota, `enable` con opzioni diverse da `--confirm` ed `extra`, e `disable --confirm` escono con 2 e con l'uso, senza toccare la radice.
- **Nessuna prova esistente asseriva l'assenza di implicazioni gerarchiche**, quindi nessuna è cambiata per AD-031: le prove D9 confrontano progetti distinti o sessioni distinte, dove la gerarchia non cambia nulla.
- **Prove esistenti toccate, solo in modo meccanico.** Un campo nuovo in un letterale: `project: None` in `RequestDraft` in `authz.rs` (una), `tests/d8_contracts.rs` (una), `command_dispatch.rs` (una) e `crates/totum-reference-adapter/tests/dispatch.rs` (due); `project: None` in `StreamEvent` in `tests/d9_streams.rs` (due). In `authz.rs`: `a_grant_states_whether_it_covers_a_session` passa da `allows_session` a `covers_session` con il progetto assente e `readmitting_a_persisted_request_keeps_its_class_and_counts_no_discrepancy` passa a `readmit` il progetto dell'ammissione. In `fixtures.rs` le otto fixture dello stream entrano in `VALID_FIXTURES`, che passa da 28 a 36.
- **File toccati oltre l'elenco.** Nel contratto `envelope.rs` (i sei tipi, la correlazione, `is_stream_document`), `wire.rs` (`decode_value`, i documenti incorporati, `encode`), `lib.rs` (ri-esportazioni) e la pagina README delle fixture; nel daemon `lib.rs` (documentazione) e `command_dispatch.rs` (il letterale della prova); `README.md` (indice dei documenti, voce M3.1 e riga di `totum controllers`).

**Limiti.** Le prove sono eseguite su macOS; Linux e Windows non sono eseguiti in locale: il workspace, prove comprese, passa `cargo check --all-targets` per `x86_64-pc-windows-gnu` e `x86_64-unknown-linux-musl`, senza collegamento né esecuzione. Il progetto è ancora quello dichiarato dall'adapter. I sei messaggi dello stream non hanno ancora un produttore: la traduzione da `Snapshot`, `Poll` e `Heartbeat` arriva con M3.2.

### Revisione (5 dicembre 2026)

Revisione indipendente di DeepSeek, revisione automatica di sicurezza e revisione di Claude. Nessun difetto di gravità alta.

- **Corretto: errore di catalogo prima del diniego** (sicurezza, media). In `submit` un progetto di catalogo non convertibile rispondeva con un errore diverso da `SessionNotGranted` prima della verifica dei grant, e un controller senza copertura poteva distinguere i due casi. Ora il progetto non convertibile vale come assente (`68e9e5e`).
- **Registrato: grant salvati che si allargano** (sicurezza, media). Un registro salvato prima di M3.1 con grant `hub` o di progetto passa dalla corrispondenza esatta alla copertura gerarchica, anche nell'autorizzazione. È accettato senza migrazione perché il daemon non è mai stato distribuito; AD-031 lo dichiara e fissa la regola per i cambi dopo il primo rilascio.
- **Rinviato a M3.2: sottoscrizioni per sessione** (DeepSeek, media). `subscribe` e `check_read` non applicano il ramo di progetto, quindi un controller con `project:<p>` non può sottoscrivere `session:<s>` di quel progetto. In M3.1 non hanno un chiamante remoto; M3.2 fissa la regola sotto.
- **Non confermati** (DeepSeek, basse). Il decoder applica già `Message::validate` dopo `from_payload`, quindi `seq` zero e la regola del cursore dello snapshot sono rifiutati in decodifica (prove `c03` e `c07`). `ControllerGrants::with_destinations` imposta esplicitamente `approval` e `input`.

## M3.2 — Endpoint del controller e CLI (macOS e Linux)

**Specifica del 5 dicembre 2026**, scritta dopo il merge di M3.1 (`34789a3`). Decisione in [AD-032](decisions.md#ad-032--endpoint-locale-del-controller-m32). M3.2 vale per macOS e Linux; la named pipe di Windows è **M3.3**, come già avvenuto per il canale amministrativo (D5.1, poi D5.2 e D5.3). Su Windows i tre comandi escono con 3 e con la diagnosi «non ancora disponibile su Windows».

### Endpoint

- **Esiste soltanto se `local-test` è attivo all'avvio.** Il daemon legge `controllers.json` una volta, prima della prontezza. Se la voce `local-test` è `active` e ha esattamente i grant fissi, registra il controller nell'hub e crea `controller.sock` nella radice di stato. Altrimenti non crea l'endpoint e non registra nulla: nessuna superficie in ascolto senza un controller abilitato. Le modifiche al registro sono già rifiutate a daemon in esecuzione (M3.1, `l04`), quindi il registro letto all'avvio resta valido per tutta la vita del processo.
- **Grant alterati.** Una voce `local-test` attiva con grant o nome diversi da quelli fissi, che si ottiene soltanto scrivendo il file a mano, conta come non abilitata: niente endpoint, e il daemon scrive su stderr una riga che contiene `local-test` e `grant diversi da quelli fissi`. `totum controllers` aggiunge alla riga della voce il suffisso ` (grant diversi da quelli fissi: riabilita con --confirm)`. `totum controllers local-test enable --confirm` su una voce attiva ma alterata ripristina nome e grant fissi con una revisione nuova e un evento `enabled`; su una voce attiva e integra resta «nessuna modifica».
- **Stesse protezioni del canale amministrativo.** Socket di dominio Unix nella radice 0700, evidenza persistita `controller.sock.evidence` con lo stesso formato e la stessa regola di rimozione dei residui sotto il lock (AD-015, AD-023), verifica dell'UID del peer da entrambe le parti, stessa cornice e stesso limite di 64 KiB. Le primitive dell'endpoint amministrativo si generalizzano sul nome del file; non si duplica il codice.
- **Connessioni.** Al più `MAX_CONTROLLER_CONNECTIONS` = 4 contemporanee. Oltre il limite la connessione è chiusa subito senza risposta. Ogni connessione ha due thread: uno legge i frame del client, l'altro scrive i messaggi dell'hub. Un frame iniziato deve completarsi entro 5 secondi (`EXCHANGE_TIMEOUT`); l'attesa del primo byte di un frame non ha scadenza, perché una connessione di `watch` resta muta per ore.

### Thread dell'hub (AD-029)

- I thread delle connessioni non toccano l'hub. Inviano le richieste al thread dell'hub su un canale e ricevono risposte e consegne su un canale per connessione, limitato a `OUTBOUND_CAPACITY` = 256 messaggi.
- Il giro del supervisore attende le richieste con `recv_timeout(IDLE_WAIT)` al posto di `thread::sleep`, così una richiesta non aspetta la fine dell'attesa. Ogni giro serve al più 64 richieste, poi per ogni stream aperto chiama `poll` con limite 32 e accoda le consegne.
- **Consumatore lento.** Se il canale in uscita di una connessione è pieno, l'hub chiude lo stream (`disconnect`) e la connessione: il client riprende con il cursore. Non si accoda senza limite e non si blocca il thread dell'hub.
- **Battito.** Uno stream senza consegne da `HEARTBEAT_INTERVAL` = 10 secondi riceve un `heartbeat`.
- Una connessione che si chiude, da una parte o dall'altra, chiama `disconnect` sul suo stream.
- Un hub bloccato (`faulted`) chiude tutte le connessioni; l'endpoint resta, ma ogni nuova connessione è chiusa dopo la lettura del primo messaggio.

### Conversazione

1. Il primo messaggio del client deve essere `streamOpen`; qualunque altro messaggio, o un documento che il contratto rifiuta, chiude la connessione senza risposta.
2. `streamOpen` senza cursore: l'hub risponde con uno snapshot a parti, tutte correlate allo `streamOpen`. Ogni parte porta al più 32 documenti e resta sotto `MAX_MESSAGE_BYTES` una volta codificata; l'ultima ha `final` vero e il cursore. Uno snapshot vuoto è una sola parte finale senza documenti.
3. `streamOpen` con cursore: `streamResumed` correlato, poi una `streamDelivery` per ogni consegna della ripresa; oppure `resyncRequired` correlato con il motivo della libreria. Dopo `resyncRequired` il client può inviare un altro `streamOpen` sulla stessa connessione.
4. Dopo l'apertura arrivano `streamDelivery` e `heartbeat` senza correlazione. `seq` è il numero d'ordine della consegna sullo stream, il cursore quello della consegna, il messaggio il documento del journal decodificato.
5. Dopo l'apertura il client può inviare `commandSubmit` e `commandLookup`. L'hub risponde con `commandReceipt` e `commandLookupResult`, che portano il `commandId`. Un secondo `streamOpen` mentre uno stream è aperto chiude la connessione.
6. **Rifiuti dell'autorizzazione sulla rete.** `HubError::Denied` diventa una ricevuta `rejected` con due codici nuovi del contratto: `confirmationRequired` (riprovabile) per `ConfirmationRequired`, `permissionDenied` (non riprovabile) per ogni altro rifiuto dell'autorizzazione. Il dettaglio è il nome della variante (`sessionNotGranted`, `kindNotGranted`, `classAboveGrant`, `suspended`, `unverifiedProvenance`) e non porta altro. Ogni altro errore dell'hub su un comando chiude la connessione. I due codici si aggiungono a `ErrorCode` senza cambiare la versione del contratto (regola di AD-027: il contratto non è mai stato distribuito).

### CLI

Il client vive nella libreria del daemon (modulo `controller`, parte client) e la CLI lo usa: la CLI non acquisisce `serde_json` e il perimetro delle dipendenze non cambia. Il client trova l'endpoint come `status_endpoint`, in sola lettura: radice assente o endpoint assente sono uscita 3.

- `totum watch [--json] [--once]`
  - Testo: dopo lo snapshot una riga per sessione, `sessione <sessionId> <state> <productId> <projectId> rev=<revision>`, e una per richiesta in stato `pending`, `richiesta <sessionId> <requestId> <kind> <risk> pending rev=<revision> <descrizione>`, con i valori della rete; poi `Snapshot: <n> sessioni, <m> richieste aperte`. Lo snapshot si proietta prima di stampare, così ogni sessione e richiesta compare una volta, con l'ultima revisione. Dal vivo ogni consegna stampa la riga della sessione o della richiesta che porta, in qualunque stato.
  - `--json`: ogni messaggio ricevuto dall'hub, codificato con `totum_contract::encode`, uno per riga e senza altro testo su stdout.
  - `--once`: esce con 0 dopo lo snapshot finale.
  - Senza `--once` resta in ascolto. Se la connessione cade, o se per 30 secondi non arriva nulla (tre battiti mancati), si riconnette con l'ultimo cursore ogni secondo per al più 30 secondi, poi esce con 3. Dopo `resyncRequired` apre uno snapshot nuovo; in testo stampa prima `Risincronizzazione: <motivo>`.
- `totum decide <sessione> <richiesta> approve|reject [--reason <testo>] [--confirm]` e `totum reply <sessione> <richiesta> <testo> [--confirm]`
  1. Aprono uno snapshot e cercano l'ultimo `requestUpdate` della coppia. Assente: uscita 1 con `richiesta sconosciuta`. Stato diverso da `pending`: uscita 1 con `non è più decidibile`. Tipo diverso da quello del comando (`approval` per `decide`, `input` per `reply`): uscita 1 con `tipo di richiesta`.
  2. Classe `high` senza `--confirm`: uscita 1 con `conferma esplicita richiesta`, senza inviare nulla.
  3. Inviano `commandSubmit` con revisione e impronta dello snapshot, `confirmed` uguale a `--confirm` e un `commandId` nuovo nella forma `cmd-<unix_ms>-<pid>-<n>`.
  4. Attendono la `commandReceipt` con quel `commandId`, ignorando consegne e battiti. Se lo stato non è finale (`succeeded`, `failed`, `rejected`, `expired`, `outcomeUnknown`), interrogano con `commandLookup` ogni 200 ms per al più 10 secondi.
  5. Stampano `Comando <commandId>: <stato>`, più ` (<codice>)` se c'è un errore. Escono con 0 per `succeeded`; con 1 per `rejected`, `failed` ed `expired`; con 4 per `outcomeUnknown` e per un esito che non arriva entro i 10 secondi.
- **Codici di uscita**: 0 riuscito; 1 rifiutato, fallito o negato; 2 uso errato, deciso prima di toccare lo stato o la rete; 3 daemon non raggiungibile, endpoint assente o `local-test` non abilitato; 4 esito sconosciuto.
- Senza endpoint la diagnosi su stderr nomina `local-test` e i due comandi che servono: `totum controllers local-test enable --confirm` e il riavvio del daemon.

### Prove

| Prove | File | Contenuto |
| --- | --- | --- |
| e01 | `crates/totum-contract/tests/m3_2_acceptance.rs` | `permissionDenied` e `confirmationRequired` in una ricevuta `rejected`, andata e ritorno; un codice sconosciuto resta rifiutato |
| w01–w11 | `crates/totum-daemon/tests/m3_2_controller.rs` (solo Unix) | Daemon reale, `totum` reale e adapter di riferimento in modalità `requests`: endpoint assente senza `local-test` e con grant alterati; snapshot JSON e testo; `decide` senza conferma; `decide` e `reply` applicati; errori della CLI prima della rete; consegna dal vivo e battito; risincronizzazione dopo il riavvio; limite di connessioni e primo messaggio errato; riparazione dei grant alterati |

Le prove di processo usano una HOME temporanea sotto `/tmp`, come quelle di M2.3. Il rifiuto di un peer di un altro account si prova soltanto con l'attrezzatura effimera di TB-08 in CI, mai su una macchina di sviluppo: l'implementatore aggiunge il controller endpoint all'harness esistente se l'harness lo consente senza ampliare i privilegi, altrimenti lo segnala nell'esito.

### File che M3.2 tocca

Contratto: `error.rs` (due codici), fixture e README delle fixture. Daemon: un modulo `controller` (endpoint, server, client), `admin/endpoint.rs` generalizzato sul nome, `resident.rs` (canali e giro), `startup.rs` e `main.rs` (lettura del registro, endpoint, prontezza), `controller_registry.rs` (integrità della voce `local-test`), `administration` (riparazione con `enable`). CLI: `main.rs`. Documenti: `protocol.md`, `cli.md`, `administration.md`, `decisions.md`, questo file, `README.md`.

### Limiti dichiarati

Un solo controller (`local-test`) e nessuna identità del controller oltre l'account: ogni processo dello stesso account che apre il socket parla come `local-test`, come per il canale amministrativo. È accettabile soltanto perché `local-test` si abilita a mano con conferma e il socket non esce dalla macchina; l'identità del controller remoto arriva con pairing e chiavi (fuori perimetro). La policy resta quella prudente di AD-019: ogni richiesta è `high` e chiede `--confirm`.

### Esito dell'implementazione (5 dicembre 2026)

Implementata il 5 dicembre 2026 sul ramo `fabio/m3-2-controller-endpoint`. Nessuna dipendenza nuova, nessuna versione di protocollo cambiata e nessun `SCHEMA_VERSION` incrementato; `Cargo.lock`, `rust-toolchain.toml`, `.github/`, `AGENTS.md` e `dependency_perimeter.rs` sono invariati.

**Prove di accettazione.** I due file non sono stati modificati. Passano la prova di `m3_2_acceptance.rs` e le undici di `m3_2_controller.rs`, insieme alle prove esistenti di D3–D10, M1, M2 e M3.1.

**Prove aggiunte.**

- Contratto: due fixture delle ricevute `rejected` con i codici nuovi, entrate in `VALID_FIXTURES` (da 36 a 38), e una prova in `fixtures.rs` sui valori decodificati; due prove unitarie, in `error.rs` e `surface_b.rs`, che fissano i nomi wire scritti a mano contro quelli della codifica.
- Libreria del daemon, trentanove prove: sedici in `controller/wire.rs` (le ricevute di rifiuto, lo snapshot vuoto, le parti correlate e sotto il limite, il salto degli eventi che non sono documenti B, ripresa, battito e risincronizzazione, più dalla revisione le sette sul salto dei documenti troppo grandi); dieci in `controller/service.rs`, su un hub reale senza thread (snapshot e ripresa correlate, secondo `streamOpen`, cursore ignoto e riapertura, `disconnect`, ricevuta di un comando, comando e consultazione senza stream aperto, rifiuto dell'autorizzazione, consumatore lento, battito dopo l'intervallo, consultazione); nove in `controller/client.rs` (collegamento e snapshot, cursore, silenzio che lascia aperta la connessione, chiusura ed endpoint assente, forma del `commandId`, comando legato alla richiesta e validato prima della rete, proiezione, codici di uscita, più dalla revisione gli identificativi tipizzati prima dello stato e della rete); una in `controller/error.rs`, una in `controller/server.rs` (listener reale senza thread dell'hub: ogni connessione chiusa dopo il primo messaggio, limite delle connessioni), una in `controller_registry.rs` (la voce alterata) e una in `command_dispatch.rs` (la consultazione ristretta al chiamante).
- Otto prove di processo in `crates/totum-daemon/tests/m3_2_endpoint.rs`: endpoint protetto e recuperato dopo `SIGKILL` insieme a quello amministrativo; file estraneo al posto di `controller.sock` rifiutato intatto, che non ferma il daemon quando `local-test` è disabilitato; evidenza amministrativa scambiata con quella del controller, rifiutata senza rimozione; evidenza orfana estranea, che blocca l'avvio; evidenza orfana valida, che lo consente; connessioni oltre il limite, trentadue volte con scrittura riuscita e fine connessione; primo messaggio diverso da `streamOpen`, documenti rifiutati e frame troncato chiusi alla scadenza; nessun file del controller senza `local-test`.
- Otto prove di processo in `crates/totum-cli/tests/m3_2_rules.rs`: venticinque usi errati che escono con 2 prima di toccare lo stato; testi fuori dai limiti del contratto come usi errati; gli identificatori di sessione e di richiesta fuori formato come usi errati, anche senza radice e senza endpoint (dalla revisione); i tre comandi senza radice e senza endpoint, con uscita 3 e la diagnosi che nomina `local-test`; la voce alterata nell'elenco, riparata soltanto con `--confirm`; la voce integra invariata; la voce revocata e alterata ripristinata da `enable`.

Scelte fatte e scostamenti dal testo sopra, che resta la specifica:

- **L'endpoint è una tipologia, non una copia.** `admin::EndpointKind` distingue il canale amministrativo da quello del controller: stesso codice di creazione, evidenza, sonda e recupero del residuo, con nome del socket, nome dell'evidenza, slot della radice (`platform::Consumer::Controller`) ed etichetta delle diagnosi propri. `AdminError` porta la tipologia nelle varianti che riguardano l'endpoint, così «endpoint amministrativo inatteso» resta com'era e il controller dice «endpoint del controller inatteso». La cornice di `admin::frame` ha imparato a leggere in due tempi: il primo byte senza scadenza, il resto entro `EXCHANGE_TIMEOUT`.
- **Il magico dell'evidenza distingue i due socket.** La specifica dice «stesso formato»: il formato è lo stesso, ma il magico è `totum-controller-sock` invece di `totum-admin-sock`. Un'evidenza copiata dall'altro endpoint non dimostra la provenienza e l'avvio fallisce senza rimozione; la prova `the_admin_evidence_cannot_vouch_for_the_controller_socket` lo fissa.
- **La connessione oltre il limite è chiusa in scrittura, non distrutta.** `shutdown(Write)` appena accettata: il client legge subito il fine connessione e nessuna risposta. Il socket resta aperto in lettura, senza che nessuno lo legga, per al più sedici connessioni (`REFUSED_CAPACITY` in `controller/server.rs`): un client che ha già scritto il primo messaggio trova così il fine connessione pulito e non un errore di scrittura, che la chiusura immediata gli darebbe a volte. La prova `w10` è deterministica per questa scelta.
- **I comandi viaggiano su uno stream aperto.** «Dopo l'apertura» si legge come: dall'apertura fino alla chiusura dello stream. Dopo `resyncRequired` — o dopo che il journal ha chiuso lo stream con `epochChanged` o `retentionExpired`, che arriva come `resyncRequired` senza correlazione — la connessione resta aperta, ma un `commandSubmit` o un `commandLookup` senza un nuovo `streamOpen` la chiude.
- **Gli eventi dell'amministrazione non si consegnano.** `controllerChanged` e `adapterChanged` hanno destinazione `hub` e sono coperti dal grant, ma non sono documenti della superficie B: sulla rete non esistono. L'endpoint li salta e `seq` conta soltanto i documenti consegnati, come dice D9; il numero d'ordine lo tiene l'endpoint, perché quello della libreria conta anche gli eventi saltati. Il cursore resta quello della libreria, per cui un battito può portare un cursore che il client non ha ricevuto: è opaco e la ripresa da quel cursore funziona.
- **Gli errori dell'hub.** Un errore di `snapshot`, `resume`, `poll` o `heartbeat` chiude la connessione e non blocca l'hub, perché nulla è stato scritto. Su un comando, `Denied` diventa la ricevuta; un errore che coinvolge una scrittura blocca l'hub, come fa il giro di supervisione; ogni altro chiude la connessione.
- **L'endpoint nasce in `startup::open`.** Dopo `admin.sock`, lo `Startup` legge il registro una volta: la voce `local-test` attiva e integra crea `controller.sock`; una voce assente, disabilitata o alterata non crea nulla. Un errore — registro illeggibile, endpoint non creato o protetto — è un avvio non riuscito con codice 1 e nessuna prontezza, come per l'endpoint amministrativo; una voce estranea al posto di `controller.sock` non ferma il daemon se `local-test` è disabilitato. `resident::start` registra `local-test` nell'hub prima che il thread dell'hub parta e avvia per ultimo il thread che accetta le connessioni.
- **Il giro del thread dell'hub.** `resident::Requests` incapsula canale e servizio: `recv_timeout(IDLE_WAIT)` sostituisce il sonno, un giro serve al più 64 richieste, poi `poll` a lotti di 32 e il battito dopo 10 secondi di silenzio. Su Windows `Requests` è il sonno di prima: il ciclo non cambia.
- **Il thread di accettazione non ferma il daemon.** Un errore di `accept` diverso da `EINTR` è segnalato e seguito da un secondo di attesa, così un errore persistente non diventa un ciclo attivo; un panico nel ciclo rimuove l'endpoint con il listener, e i client vedono l'endpoint assente invece di un socket senza nessuno che lo serve.
- **La consultazione è ristretta al chiamante.** `Commands::lookup_for` e `Hub::lookup_for` chiudono il punto che M2.2 lasciava aperto all'endpoint: la ricevuta di un comando va soltanto a chi lo ha registrato, e per ogni altro controller l'esito è `notFound`.
- **La CLI non ha `serde_json`.** Il client vive in `controller::client` e la CLI usa soltanto i tipi del contratto, riesportati da `totum_daemon::controller`, e `encode_line`. Per stampare senza serializzare, il contratto riceve `ErrorCode::wire_name` e i `wire_name` di `RequestState`, `CommandState` e `ResyncReason`, ciascuno fissato da una prova contro la codifica; per `RequestKind` e `RiskClass` la CLI riusa i nomi già esposti dall'amministrazione. Sono aggiunte soltanto di metodi, senza alcun cambio sul filo.
- **`watch` prova una sola volta la prima connessione.** Senza daemon esce subito con 3; le riconnessioni hanno trenta secondi, un tentativo al secondo. In `--json` stampa ogni messaggio ricevuto, `resyncRequired` compreso; in testo stampa `Risincronizzazione: <nome wire del motivo>` e poi il nuovo snapshot.
- **Gli argomenti di `decide` e `reply`.** `--reason` vale soltanto con `reject`; `reply` prende il testo come un argomento unico, che non può iniziare con `--`; un motivo o un testo fuori dai limiti del contratto è un uso errato, deciso prima dello stato e della rete. Dopo l'invio, una connessione che cade lascia l'esito sconosciuto: uscita 4, senza ripetere il comando. `cancelled` non è nell'elenco degli stati definitivi: si interroga fino ai dieci secondi, poi l'uscita è 4.
- **La voce alterata.** `controller_registry::LocalTest` distingue assente, disabilitata, alterata e abilitata; `enable_local_test` ripara una voce attiva alterata con una revisione nuova, come già faceva per una revocata, e la CLI aggiunge il suffisso soltanto alla voce attiva alterata: una revocata non ha un endpoint che dovrebbe abilitare.
- **Nessun controllo nuovo in `totum doctor`.** Il referto non guarda `controller.sock`: la specifica non lo elenca fra i file dell'incremento e resta un punto aperto.

**Limiti.** Le prove sono eseguite su macOS; Linux e Windows non sono eseguiti in locale: il workspace, prove comprese, passa `cargo check --all-targets` per `x86_64-pc-windows-gnu` e `x86_64-unknown-linux-musl`, senza collegamento né esecuzione. L'harness TB-08 non è stato toccato, perché `.github/` resta invariato in questa esecuzione: il rifiuto di un peer di un altro account sull'endpoint del controller è il controllo di `require_same_account`, già provato su ingressi costruiti, e resta da aggiungere all'harness con i due account effimeri. L'hub bloccato è provato come canale chiuso, non con una scrittura fallita. Uno snapshot oltre i 4096 eventi visibili, il limite di D9, chiude la connessione: la retention di Q23 è ancora aperta. Un residuo di `controller.sock` resta nel filesystem se `local-test` viene disabilitato a daemon fermo dopo un arresto non ordinato, e viene recuperato quando la voce torna attiva.

**Revisione (5 dicembre 2026), dopo la revisione del commit `60a0536`.** Le prove di accettazione non sono state toccate; nessuna dipendenza nuova e nessun file di `Cargo.lock`, `rust-toolchain.toml`, `.github/` e `dependency_perimeter.rs` cambiato.

- **Revisione, difetto 1 (medio): un documento troppo grande chiudeva lo stream.** In `wire::snapshot` il documento tolto a una parte che avrebbe ecceduto tornava nella parte seguente senza essere misurato di nuovo da solo, e la parte finale — l'unica con `final` e cursore — non era mai misurata; `push_deliveries` non misurava affatto. Un documento che da solo, con l'involucro, supera `MAX_MESSAGE_BYTES` faceva fallire `encode` in `Service::emit`: la connessione si chiudeva, lo snapshot non arrivava mai e ogni riconnessione, ogni ripresa e ogni consegna dal vivo ripetevano l'errore. Ora snapshot, ripresa e consegne dal vivo seguono la stessa regola: il documento si salta, su standard error va una riga con tipo, identificativo dell'evento e byte — mai il contenuto —, `seq` conta soltanto i documenti consegnati e il cursore avanza oltre, perché resta quello della libreria. La parte finale è misurata come le altre: se i documenti restanti ci stanno soltanto in una parte non finale, escono in una parte non finale e la parte finale resta vuota, con il cursore; un documento da saltare non chiude la parte in corso. La misura è quella della parte che si emetterebbe davvero — `encode`, con il limite come parametro, e non una stima dell'involucro — presa con l'identificativo della parte che il documento aprirebbe; per questo la regola è la stessa nei tre casi, ma la soglia è quella del messaggio reale, e un documento può stare in una parte dello snapshot e non in una consegna, il cui involucro porta cursore e `seq`: lo snapshot lo mostra e la consegna dal vivo lo salta. Con i limiti del contratto in vigore il caso non è raggiungibile, perché il documento valido più grande è una vista con 64 capability e 64 capability assenti, di poco più di 20 KiB: le prove usano lo stesso algoritmo con un limite di 6 KiB, sette in `controller/wire.rs` (documento enorme in ultima posizione, in mezzo e da solo; parte finale che sta soltanto senza il cursore; misura con l'identificativo della parte che si aprirebbe; consegna dal vivo enorme seguita da una normale, che arriva con il `seq` che le spetta; misura anche oltre il limite del contratto). In produzione il limite resta `MAX_MESSAGE_BYTES` e non esiste un'opzione per cambiarlo. Un documento saltato non è visibile al controller: una richiesta il cui `requestUpdate` non si può consegnare resta, per `decide` e `reply`, una richiesta sconosciuta.
- **Revisione, difetto 2 (medio): identificatori malformati in `decide` e `reply`.** `Projection::request` scartava l'errore di formato con `.ok()?`, così `totum decide "sess one" req.one approve --confirm` si collegava, leggeva lo snapshot e usciva con 1 («richiesta sconosciuta»). Ora `check_identifiers` verifica sessione e richiesta prima della scoperta dell'endpoint: fuori formato — vuoto, oltre 128 byte o con caratteri fuori da `[A-Za-z0-9._:-]` — è un uso errato con uscita 2, anche senza radice e senza endpoint, e `Projection::request` riceve identificativi già tipizzati, così un rifiuto di formato non può più confondersi con una richiesta sconosciuta. Prove: una unitaria in `controller/client.rs` e una di processo in `crates/totum-cli/tests/m3_2_rules.rs`, con sedici combinazioni di `decide` e `reply` a uscita 2, senza radice e con stato inizializzato ma daemon fermo, senza creare né cambiare nulla, e un identificativo nel formato che passa il controllo e si ferma all'uscita 3 dell'endpoint assente.

## M3.3 — Named pipe del controller su Windows

**Specifica del 5 dicembre 2026**, scritta dopo il merge di M3.2 (`e42c6f2`). Decisione in [AD-033](decisions.md#ad-033--named-pipe-del-controller-su-windows-m33). M3.3 porta su Windows l'endpoint di M3.2 con le scelte del canale amministrativo di D5.3 ([AD-024](decisions.md#ad-024--canale-amministrativo-su-windows-con-named-pipe-e-autenticazione-dei-due-estremi-d53), [windows-pipe.md](windows-pipe.md)). Il comportamento osservabile della conversazione, della CLI e dei codici d'uscita è quello di M3.2; qui si descrive soltanto ciò che cambia.

### Pipe

- **Nome.** `\\.\pipe\totum-controller-<SID>`, con il SID del token del processo, in modalità byte, con lo stesso limite di 256 caratteri e nessuna variabile o opzione che cambi il nome. Esiste soltanto se `local-test` è attivo e intatto all'avvio, come `controller.sock`; con grant alterati vale la regola di M3.2 (diagnosi su stderr, nessuna pipe).
- **Sicurezza.** DACL esplicita e protetta `O:<SID>D:P(A;;FA;;;<SID>)` a ogni istanza; `FILE_FLAG_FIRST_PIPE_INSTANCE` sulla prima, e un nome già esistente fa fallire l'avvio con uscita 1, senza prontezza, come per la pipe amministrativa. Nessun residuo, evidenza o sonda.
- **Autenticazione dei due estremi.** Il server, prima di decodificare il primo frame di una connessione, impersona il client con `ImpersonateNamedPipeClient`, richiede il proprio SID e torna con `RevertToSelf`; una verifica fallita chiude la connessione senza risposta. L'identità è legata alla connessione: i frame successivi non si riverificano, perché l'handle del client non cambia. La CLI apre con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` e verifica il processo server (SID corrente e immagine `totum-daemon.exe` accanto a `totum`) prima di scrivere; una discrepanza è un endpoint non raggiungibile, uscita 3.
- **Connessioni.** Al più `MAX_CONTROLLER_CONNECTIONS` = 4 istanze connesse. Oltre il limite non c'è un'istanza libera (il client vede la pipe occupata) oppure la connessione è chiusa senza risposta: un client non è mai servito oltre il limite. Una connessione che si chiude rende di nuovo disponibile un'istanza.
- **Lettura e scrittura concorrenti.** Ogni connessione ha, come su Unix, un thread che legge e uno che scrive. Su un handle sincrono Windows serializza le operazioni: una lettura in attesa bloccherebbe la scrittura del battito. Server e client usano quindi handle sovrapposti (`FILE_FLAG_OVERLAPPED`), una struttura `OVERLAPPED` e un evento per ogni operazione in corso, e `CancelIoEx` alla scadenza, come già fa la pipe amministrativa. La scadenza di 5 secondi vale per un frame iniziato e per ogni scrittura; l'attesa del primo byte non ha scadenza. La chiusura dal lato dell'hub interrompe anche la lettura in attesa.
- **Generalizzazione.** Il backend Windows del modulo `admin` si generalizza sul nome della pipe e sul limite delle istanze, come su Unix si è generalizzato sul nome del file; non si duplica il codice.

### Daemon, CLI e adapter di riferimento

- **Thread dell'hub.** Il canale delle richieste di `resident::Requests` vale anche su Windows: il sonno di M3.2 sparisce.
- **CLI.** La diagnosi «non ancora disponibile su Windows» sparisce; `watch`, `decide` e `reply` si comportano come su Unix, con gli stessi messaggi e codici d'uscita. Senza `local-test` abilitato l'uscita è 3 e la diagnosi nomina `local-test`.
- **`totum doctor`** mostra l'endpoint del controller sui tre sistemi: il percorso di `controller.sock` su macOS e Linux, il nome della pipe su Windows, con la stessa forma della riga dell'endpoint amministrativo e senza aprirlo.
- **Adapter di riferimento.** Su Windows l'adapter non può essere avvolto in uno script che passi la modalità. Senza argomento, `totum-reference-adapter` deduce la modalità dal nome del proprio eseguibile: `totum-reference-adapter-<modalità>` (con `.exe` su Windows), per le modalità già esistenti; un suffisso sconosciuto è un errore con uscita diversa da 0; senza suffisso resta la modalità predefinita. Un argomento esplicito prevale sul nome. È codice dell'adapter sintetico, non del daemon.

### Prove

`crates/totum-daemon/tests/m3_3_windows.rs`, `#![cfg(windows)]`: le prove di M3.2 sulla pipe, serializzate da un mutex perché il nome della pipe dipende dall'account. Girano soltanto nel job `rust (windows-latest)` della CI; in locale si verifica la compilazione per `x86_64-pc-windows-gnu`.

| Prova | Comportamento |
| --- | --- |
| `w01` | Senza `local-test` la pipe non esiste; `watch`, `decide`, `reply` escono con 3 e nominano `local-test`, senza la diagnosi di M3.2 |
| `w02` | `doctor` nomina la pipe; lo snapshot arriva in parti correlate con il cursore solo nell'ultima; tre sessioni |
| `w03` | Formato testuale dello snapshot |
| `w04` | Nessun invio senza `--confirm` |
| `w05` | Approvazione applicata, poi «non è più decidibile» |
| `w06` | Risposta a una richiesta di input |
| `w07` | Battito con il cursore mentre la connessione è in lettura, consegna dal vivo con `seq` crescente |
| `w08` | Risincronizzazione con `invalidCursor` dopo il riavvio del daemon |
| `w09` | Limite di 4 connessioni, istanza liberata servita di nuovo, primo messaggio diverso da `streamOpen` chiude |
| `w10` | Grant alterati: niente pipe fino alla riparazione con `--confirm` |

Le prove di libreria, della CLI e dell'adapter di riferimento che l'implementatore aggiunge si elencano nell'esito.

### File che M3.3 tocca

Backend Windows di `admin` (generalizzazione), `controller` (server e client Windows), `resident.rs`, `startup.rs`, `crates/totum-cli/src/surface.rs` e il comando `doctor`, `crates/totum-reference-adapter/src/main.rs`, i documenti (`windows-pipe.md`, `protocol.md`, `cli.md`, `administration.md`, `README.md`, AD-033 «attuata» e l'esito qui sotto). `Cargo.lock`, `rust-toolchain.toml`, `.github/` e `dependency_perimeter.rs` restano invariati: le feature di `windows-sys` già ammesse bastano.

### Limiti dichiarati

Il rifiuto di un client di un altro account sulla pipe è provato soltanto dalla verifica con impersonazione, non con due account reali: estendere l'harness TB-08 all'endpoint del controller, sui tre sistemi, è un incremento separato. Restano i limiti di AD-024: finestra di riassegnazione del PID del server e nessuna verifica della firma dell'eseguibile.

## Fuori perimetro

Harness TB-08 per l'endpoint del controller, rete, relay, pairing, chiavi del controller, app mobile, controller diversi da `local-test`, identificativi Totum dei progetti, lettura di `policy.json` da parte dell'hub residente.

## Regole per l'implementatore

Valgono le regole di [m2-hub.md](m2-hub.md#regole-per-limplementatore-tutte-le-fasi): prove di accettazione intoccabili, prove esistenti adattate solo meccanicamente e nessuna dipendenza nuova. Restano anche niente `unwrap` sugli input esterni, commenti in italiano, CPU bassa e un solo commit senza push.

Le prove esistenti di D9 che usano `Grants::allows` passano a `covers` con un evento costruito dalla destinazione: è un adattamento meccanico. Una prova che asserisce l'assenza di implicazioni gerarchiche cambia con AD-031 e va elencata nel rapporto.
