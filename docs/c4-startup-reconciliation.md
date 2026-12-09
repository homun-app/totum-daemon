# C4 — Riconciliazione delle richieste all'avvio

**Specifica del 9 dicembre 2026.** Decisione in [AD-037](decisions.md#ad-037--riconciliazione-delle-richieste-non-concluse-allavvio-c4). Prove di accettazione: [`crates/totum-daemon/tests/c4_startup_reconciliation.rs`](../crates/totum-daemon/tests/c4_startup_reconciliation.rs), più unità di `requests` e `hub` e la suite del supervisore [`crates/totum-reference-adapter/tests/c4_supervisor.rs`](../crates/totum-reference-adapter/tests/c4_supervisor.rs). L'implementatore non modifica il file di prova; una prova che sembra sbagliata si segnala nella PR.

## Problema

Il collaudo end-to-end del passo 2 (M7) ha mostrato il limite L5: dopo la caduta o il riavvio del daemon una richiesta già risolta nel terminale resta `pending` fino alla scadenza. Lo stato è dentro il contratto, ma il client non vede la decisione locale — e non può nemmeno prendere quella remota.

La causa è strutturale. Le ammissioni vivono in memoria e a ogni apertura ripartono vuote; un adapter è un processo figlio che termina con il canale dell'hub, e al riavvio si presenta come una nuova istanza con nuove sessioni. Nessuna richiesta di una vita precedente può quindi essere decisa con effetto: `decide` risponde `rejected` con `targetUnavailable`, riprovabile, e la richiesta resta `pending`. Lo stesso vale per una richiesta `decided` o `deliveryFailed`: nessun adapter potrà mai applicarla o consegnarla.

## Soluzione

Al primo giro di supervisione completato, quando ogni adapter configurato ha tentato l'avvio e quelli pronti hanno rimesso le proprie richieste, il daemon chiede all'hub `Hub::reconcile_requests`: ogni richiesta non conclusa e ancora senza ammissione diventa `outcomeUnknown` con l'evento già nel journal.

### Regole

- **La riconciliazione è un passo esplicito dell'hub, non dell'apertura.** `Hub::open` resta fedele al journal e non chiude nulla: un adapter riavviato può rimettere la stessa richiesta, con lo stesso identificativo Totum, e quella deve restare decidibile (M2.2, prove H10 e H11). Chiudere all'apertura renderebbe impossibile riprendere un dialogo che il terminale ha ancora aperto.
- **Si fa una sola volta, al primo giro di supervisione completato.** Prima di quel momento gli adapter pronti hanno ripresentato le proprie richieste — con l'ammissione in memoria — mentre gli altri hanno fallito l'avvio. Chi è stato rimesso non si tocca; chi resta senza ammissione appartiene a una vita precedente e nessun processo potrà più deciderlo né eseguirlo.
- **`reconcile_requests` chiude soltanto le richieste non concluse senza ammissione.** Le richieste `pending`, `decided` e `deliveryFailed` che nessuno ha rimesso ricevono un evento `outcomeUnknown` journalato, in ordine di chiave, e diventano `outcomeUnknown`. Una richiesta con ammissione resta nello stato in cui è, e quelle concluse — `applied`, `outcomeUnknown`, `expired` — non cambiano e non producono eventi. Un secondo invito non ha nulla da chiudere.
- **Nessun nuovo evento, nessun nuovo stato, nessuna nuova versione del contratto.** Si riusa `outcomeUnknown`, già nel journal di D8-P3; `requests::apply` lo ammette anche da `pending` e da `deliveryFailed`, oltre che da `decided`. Il replay lo applica come le altre transizioni.
- **È una riconciliazione interna.** Non passa da un adapter e non verifica alcuna provenienza: l'hub registra ciò che sa — che nessuna richiesta di una vita precedente può più progredire — senza attribuire l'esito a un runtime che non ha osservato.
- **Perché `outcomeUnknown` e non un'altra chiusura.** `expired` sarebbe falso finché la scadenza non è raggiunta, e comunque l'hub non sa che il terminale non ha risposto: il dialogo nativo può essere ancora aperto o già chiuso. `applied` sarebbe un effetto mai osservato. `resolvedByRuntime` attribuirebbe al runtime un esito che l'hub non ha ricevuto. `outcomeUnknown` significa «l'hub non può stabilire l'esito: non è un fallimento», che è esattamente la condizione.
- **Compatibilità con C2 (AD-036), che vive in un ramo separato.** In questo ramo, che parte da `main` senza la correzione C2, `outcomeUnknown` è terminale: nessun ramo di `apply` ne esce. La correzione C2 (`c2-observed-outcome`, AD-036) modifica il solo ramo `ResolvedByRuntime` e ammette `outcomeUnknown → applied` quando un adapter osserva l'effetto con un `requestResolved` verificato; la riconciliazione non tocca quel ramo, quindi le due correzioni integrate insieme restano compatibili. La prova di quella transizione è nel ramo C2 (`crates/totum-reference-adapter/tests/c2_observed_outcome.rs`), non qui.
- **La riconciliazione journala e pubblica.** Ogni chiusura passa per `commit_request`, come le altre transizioni delle richieste: l'evento è nel journal e la vista `requestUpdate` è pubblicata agli stream, così i client che stanno guardando vedono la chiusura senza riaprire nulla.
- **Nessun downgrade.** Un journal che contiene una transizione `outcomeUnknown` da `pending` non è leggibile da una versione precedente del daemon, che interromperebbe il replay; come per ogni avanzamento del journal, le versioni distribuite non tornano indietro.

### Momento della riconciliazione

Il supervisore del daemon residente la chiede alla fine del primo `tick` che conclude senza errori, dopo `pump` e dopo il giro di `settle` di tutti gli adapter: un avvio riuscito completa handshake, discovery e collegamenti prima di tornare, quindi le richieste rimesse sono già ammesse. Se la riconciliazione chiude qualcosa, il giro è `busy` e il riepilogo viene pubblicato. Un errore dell'hub la blocca come qualunque altra mutazione, e l'hub resta `faulted`.

## Prove

| Prova | Verifica |
| --- | --- |
| `c4_p01_every_unfinished_request_becomes_uncertain_after_a_restart` | Un journal con una richiesta `pending`, una `decided` e una `deliveryFailed`, più una `applied`, una `outcomeUnknown` e una `expired`, riaperto con `Hub::open`: l'apertura da sola non chiude nulla, `Hub::reconcile_requests` chiude esattamente le tre non concluse e journala gli eventi, un secondo invito chiude zero; un hub riaperto ritrova gli stessi stati |
| `hub::tests::the_startup_reconciliation_leaves_the_requests_an_adapter_re_admitted` | Con una richiesta rimessa (ammissione in memoria) e una orfana, la riconciliazione chiude solo la seconda e lascia la prima `pending` |
| `c4_supervisor.rs::the_reconciliation_closes_the_orphans_once_and_only_at_the_first_round` | Due richieste lasciate da una vita precedente, un hub senza adapter: il primo giro è `Busy` e le chiude, il secondo è `Idle` e non le tocca più |
| `c4_supervisor.rs::a_request_the_ready_adapter_re_presented_stays_decidable` | L'adapter di riferimento pronto, in modalità `requests`, rimette le stesse richieste durante il `settle` del primo giro: restano `pending`, anche al giro successivo |
| `c4_supervisor.rs::a_ready_adapter_that_did_not_re_present_leaves_the_request_to_the_reconciliation` | Lo stesso adapter, pronto ma in modalità `normal`, non le rimette: il primo giro le chiude come `outcomeUnknown` |
| `requests::tests::an_uncertain_outcome_closes_a_request_that_is_not_concluded` | `apply` ammette `outcomeUnknown` da `pending`, `decided` e `deliveryFailed`; le richieste concluse rifiutano l'evento con `InvalidTransition` o `AlreadyResolved` secondo lo stato |
| `requests::tests::replay_rebuilds_a_restarted_uncertain_outcome` | Il replay ricostruisce lo stato `outcomeUnknown` prodotto dalla chiusura |
| `m7_live.rs::t08_daemon_stopped_with_open_request` (monorepo, dal vivo) | Claude Code 2.1.332 e daemon residente: richiesta aperta, daemon fermato per SIGTERM, decisione presa nel terminale, riavvio; nessun effetto e, dopo il riavvio, lo stream mostra la richiesta `outcomeUnknown`. Lo snapshot di un client nuovo rigioca la storia visibile del journal, quindi la prova attende il documento che segue il `pending` iniziale |

La prova d'integrazione verifica anche che senza la riconciliazione la richiesta `pending` resterebbe decidibile dopo la riapertura: è il difetto che la correzione chiude.

## Limiti

- La riconciliazione non distingue una richiesta davvero ancora in attesa nel terminale da una già risolta lì: in entrambi i casi l'hub non può stabilire l'esito, e il client vede `outcomeUnknown`. È il prezzo onesto della perdita del runtime.
- Il client deve trattare `outcomeUnknown` come «esito non osservato», non come successo né come rifiuto: è lo stesso significato che ha in C2.
- Un adapter che al primo tentativo fallisce e riparte più tardi non può riammettere una richiesta già chiusa: il primo giro ha deciso senza di lui. È accettato perché un adapter fermo al primo giro non ha una connessione dimostrabile con le sessioni della vita precedente; se in futuro un adapter potesse sopravvivere al riavvio dell'hub e dimostrare la provenienza, la decisione andrà rivista.
- Le prove del supervisore usano un solo adapter, perché l'adapter di riferimento dichiara un'identità fissa e due istanze confliggerebbero: il codice percorre il `settle` di tutti gli adapter prima di riconciliare, e un secondo adapter configurato seguirebbe lo stesso ordine. La ripetizione della riconciliazione, resa innocua dal filtro idempotente, è coperta solo indirettamente: la bandiera del supervisore non ha una prova diretta.
