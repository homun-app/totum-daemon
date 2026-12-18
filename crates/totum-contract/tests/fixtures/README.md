# Fixture dei contratti A, B e C

Dati interamente sintetici, senza percorsi, nomi di progetto o identificatori
reali. Le fixture sono contratti di lavoro rivedibili, non schemi stabili.

## `valid/`

Un esempio per ogni messaggio supportato dalle superfici A, B e C. I campi
verificati dai test sono i valori decodificati, non soltanto il round-trip del
serializzatore. `adapter-hello.json` dichiara anche `futureCapability`, che
resta un dato valido ma non riconosciuto dalla negoziazione.

Da M2.2, `session-update.json` mostra la vista di una sessione per il
controller con le capability effettive e una capability assente con il motivo;
`session-update-ended.json` mostra una sessione conclusa, con `ended` e senza
l'elenco vuoto delle capability assenti. Sono nell'elenco `VALID_FIXTURES` di
`fixtures.rs`, quindi soggette anche alle prove di round-trip e di assenza di
panici sui byte troncati o alterati. `request-update.json` porta `revision`
accanto a `state`: la revisione corrente della richiesta, che il controller
rimanda nel comando.

Da M3.1, otto fixture dei messaggi che controllano lo stream sulla superficie
del controller: `stream-open.json` e `stream-open-fresh.json` (apertura con e
senza cursore), `stream-snapshot.json` (ultima parte di uno snapshot: due
documenti incorporati e il cursore), `stream-snapshot-part.json` (parte non
finale, senza cursore), `stream-resumed.json`, `resync-required.json`,
`stream-delivery.json` e `heartbeat.json`. I documenti incorporati in `events`
e in `message` sono messaggi completi — `sessionUpdate` oppure `requestUpdate`,
con il loro envelope — e soltanto quelli. Anche queste fixture sono
nell'elenco `VALID_FIXTURES` di `fixtures.rs`.

Da M3.2, due ricevute `rejected` con cui l'hub rifiuta una decisione per
autorizzazione (AD-032): `command-receipt-rejected-confirmation-required.json`,
con il codice `confirmationRequired`, riprovabile, e
`command-receipt-rejected-permission-denied.json`, con il codice
`permissionDenied`, non riprovabile. Il `detail` è il solo nome della variante
del rifiuto. Sono nell'elenco `VALID_FIXTURES` di `fixtures.rs`.

## `invalid/`

Input che la decodifica deve rifiutare senza panico: superficie e tipo
sconosciuti, campo obbligatorio mancante, tipo errato, JSON malformato,
carattere di controllo nel testo, impronta non valida, correlazione mancante o
non ammessa, intervallo di versioni invalido, capability duplicata,
`hubHello` che riconosce una capability sconosciuta a questa revisione,
classificazione di rischio incoerente con la base dichiarata, ricevuta con
stato ed esito incoerenti e consultazione che restituisce la ricevuta di un
altro comando.

Di M2.2: revisione della vista negativa
(`session-update-negative-revision.json`; la revisione zero è valida, è lo
stato appena scoperto dalla discovery), capability insieme efficace e assente
(`session-update-also-declared.json`) e prodotto mancante dalla vista
(`session-update-missing-product.json`).

Di N1 (AD-059): `command-receipt-session-id-early.json`, una ricevuta
`dispatched` che nomina la sessione nata, perché `sessionId` si scrive
soltanto con `succeeded`, `failed` e `outcomeUnknown`. Gli altri rifiuti di
N1 — prompt vuoto o con caratteri di controllo, `cwd` relativo, vuoto o con
NUL, elenco dei progetti fuori ordine, ripetuto o oltre i limiti — sono
costruiti nelle prove.

I casi fuori limite (65 capability, testo oltre 4096 caratteri, messaggio oltre
64 KiB) sono costruiti nei test per restare leggibili.

Di D14 (AD-050): `admin-list-controllers.json`, `admin-controller-list.json`,
`admin-revoke-controller.json`, `admin-controller-revoked.json`,
`admin-controller-error.json` e `admin-status-report-channel.json`, verificate da
`d14_acceptance.rs`. Le voci di `controllerList` sono chiuse ai campi
sconosciuti: la chiave pubblica intera e la credenziale del relay non vi
compaiono.

Di N2 (AD-059) non ci sono fixture nuove: `admin-controller-list.json` resta
com'era, perché una voce senza azioni non porta il campo `actions`, e
`n2_wire.rs` costruisce nei test la voce che lo porta — `actions:
["startSession"]` — insieme ai rifiuti di un'azione ripetuta o sconosciuta.

Di D15 (AD-051): `admin-shutdown.json` e `admin-shutdown-accepted.json`, due
messaggi della superficie A senza campi, verificati da `d15_acceptance.rs` e
nell'elenco `VALID_FIXTURES` di `fixtures.rs`. `admin-shutdown.json` è la
richiesta di arresto ordinato del daemon: il nome wire `shutdown` è lo stesso
del `shutdown.json` della superficie C, che chiede l'arresto dell'adapter e porta
`reason`; la superficie dichiarata nell'envelope decide quale dei due è.
`admin-shutdown-accepted.json` è la risposta `shutdownAccepted`, con la
correlazione obbligatoria pari all'`id` della richiesta. Entrambi rifiutano i
campi sconosciuti.

Di D16 (AD-058): `admin-read-log.json`, `admin-log-records.json`,
`admin-log-error.json` e `admin-status-report-log.json`, verificati da
`d16_acceptance.rs` e nell'elenco `VALID_FIXTURES` di `fixtures.rs`.
`readLog` porta `limit` e `minLevel` facoltativi; `logRecords` è l'elenco dei
record — tempo, livello, codice e identificativi opachi — con `truncated`, ed
è chiuso ai campi sconosciuti come il record su disco di D10: un contenuto non
ha un campo dove stare; `logError` porta il solo codice `logUnavailable` con
un dettaglio breve; lo `statusReport` porta lo stato del log, `available`
oppure `unavailable`.

Di N1 (AD-059, `docs/new-session.md`), verificate da `n1_acceptance.rs` e
`n1_wire.rs` e nell'elenco `VALID_FIXTURES` di `fixtures.rs`:
`start-session.json`, l'avvio di una sessione richiesta dal controller con
tutti i campi, `list-projects.json`, la richiesta senza campi dell'elenco dei
progetti, e `project-list.json`, la risposta con la correlazione uguale
all'`id` della richiesta — voci in ordine di identificativo, la prima con
`label` e due agenti, la seconda senza etichetta e con un agente —; sulla
superficie dell'adapter `session-start.json`, con il solo percorso del
contratto in `cwd`, e i tre esiti in `session-start-result-started.json` —
`started` con il descrittore completo della sessione nata, che non dichiara
`startTask` e dichiara assenti `pause`, `resume` e `retry` —,
`session-start-result-failed.json`, senza sessione, e
`session-start-result-outcome-unknown.json`, con la sessione in stato
`unknown`. `command-receipt-start-session.json` è la ricevuta `succeeded` di
un avvio, con il `sessionId` della sessione nata. I percorsi sono inventati e
valgono come assoluti sui tre sistemi.

## `incompatible/`

`adapter-hello-v2.json` dichiara la maggiore 2.0: la decodifica la rifiuta come
incompatibile e non la considera compatibile per via della sola minore.
