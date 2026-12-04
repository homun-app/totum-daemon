# M3 — Superficie B locale e CLI di prova

**Specifica del 4 dicembre 2026.** Il proprietario ha autorizzato M3 «come nel piano», da avviare dopo M2.3, e ha deciso grant gerarchici al posto della corrispondenza esatta di D9 ([AD-031](decisions.md#ad-031--grant-gerarchici-m3)). M3 espone la superficie B sullo stesso account: un controller di prova `local-test` e i comandi `totum watch`, `totum decide` e `totum reply`. Non è un collegamento operativo: niente rete, niente pairing, niente chiavi del controller, niente app.

**Criterio di uscita del piano.** Dalla CLI si vedono lo snapshot e lo stream, si decide una richiesta e si invia un comando all'adapter sintetico. Una connessione da un altro account è rifiutata.

## Due fasi

| Fase | Contenuto | Prove |
| --- | --- | --- |
| **M3.1** | Grant gerarchici in streams, autorizzazione e hub; sei messaggi nuovi della superficie B per controllare lo stream; controller `local-test` nel registro, abilitato e disabilitato dall'amministrazione locale | `m3_1_acceptance.rs` (10), `m3_1_grants.rs` (7), `m3_1_local_test.rs` (4) |
| **M3.2** | Endpoint `controller.sock` (named pipe su Windows) servito da un thread che parla con il thread dell'hub per canali; `totum watch`, `decide`, `reply`; prove di processo | Scritte all'avvio della fase |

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

## M3.2 — Endpoint e CLI (anticipazione, da dettagliare all'avvio)

- **Endpoint.** `controller.sock` nella radice di stato, con le primitive del canale amministrativo: verifica dell'account del peer (AD-015, AD-023) e, su Windows, la named pipe `…-controller` con l'autenticazione dei due estremi (AD-024). Stessa cornice e stesso limite.
- **Thread.** Il thread della connessione non tocca lo stato: inoltra le richieste al thread dell'hub e riceve risposte e consegne per canale (AD-029). Le connessioni simultanee hanno un limite piccolo e fisso; oltre il limite, rifiuto esplicito.
- **Sessione.** `streamOpen` produce uno snapshot a parti o una ripresa; poi seguono consegne e battiti. `commandSubmit` e `commandLookup` ricevono la risposta correlata.
- **CLI.**
  - `totum watch [--json]`: snapshot, poi aggiornamenti dal vivo. Il testo ha una riga per sessione e una per richiesta aperta; `--json` scrive un documento B per riga.
  - `totum decide <sessione> <richiesta> approve|reject [--reason …] [--confirm]` e `totum reply <sessione> <richiesta> <testo> [--confirm]`: leggono revisione e impronta dallo snapshot, generano il `commandId` e stampano la ricevuta. Una richiesta di classe `high` senza `--confirm` non viene inviata.
  - Codici di uscita: 0 riuscito; 1 rifiutato, fallito o negato; 2 uso errato; 3 daemon non raggiungibile; 4 esito sconosciuto.
- **Prove.**
  - Di processo: snapshot e stream dalla CLI, decisione e risposta sull'adapter sintetico in modalità `requests`, `local-test` disabilitato che fa rifiutare la connessione, `resyncRequired` dopo un riavvio.
  - Il rifiuto di un altro account si prova soltanto nell'attrezzatura effimera di TB-08 in CI, mai su una macchina di sviluppo.

## Fuori perimetro

Rete, relay, pairing, chiavi del controller, app mobile, controller diversi da `local-test`, identificativi Totum dei progetti, lettura di `policy.json` da parte dell'hub residente.

## Regole per l'implementatore

Valgono le regole di [m2-hub.md](m2-hub.md#regole-per-limplementatore-tutte-le-fasi): prove di accettazione intoccabili, prove esistenti adattate solo meccanicamente e nessuna dipendenza nuova. Restano anche niente `unwrap` sugli input esterni, commenti in italiano, CPU bassa e un solo commit senza push.

Le prove esistenti di D9 che usano `Grants::allows` passano a `covers` con un evento costruito dalla destinazione: è un adattamento meccanico. Una prova che asserisce l'assenza di implicazioni gerarchiche cambia con AD-031 e va elencata nel rapporto.
