# C2 — Esito osservato dopo un esito incerto

**Specifica del 9 dicembre 2026.** Decisione in [AD-036](decisions.md#ad-036--esito-osservato-dopo-un-esito-incerto-c2). Prove di accettazione: [`crates/totum-reference-adapter/tests/c2_observed_outcome.rs`](../crates/totum-reference-adapter/tests/c2_observed_outcome.rs) (1 prova di accettazione, con la modalità `late-effect` dell'adapter di riferimento, più tre prove unitarie di `requests`). L'implementatore non modifica il file di prova; una prova che sembra sbagliata si segnala nella PR.

## Problema

Il collaudo end-to-end del passo 2 (M7) ha mostrato che un'approvazione remota può essere riportata come riuscita senza effetto: l'hook del runtime conferma di aver **ricevuto** la decisione, non che il runtime l'abbia **applicata**. Se la decisione presa localmente nel terminale vince la gara, oppure se il runtime non esegue l'azione, l'hub dichiara `succeeded` e la richiesta risulta `applied`: l'utente può credere che un comando sia stato eseguito.

La correzione ha due metà. La prima è dell'adapter: non dichiarare `succeeded` finché non ha osservato l'effetto, e rispondere altrimenti `outcomeUnknown` con un motivo. La seconda è dell'hub, ed è questa specifica: senza una strada per correggere un esito incerto, un adapter onesto resterebbe per sempre con una richiesta che il runtime ha invece risolto.

## Soluzione

Una richiesta già chiusa con esito incerto passa ad `applied` quando l'adapter comunica `requestResolved` con risoluzione `applied`.

### Regole

- **L'unica correzione ammessa è `outcomeUnknown` → `applied`.** Ogni altra chiusura rifiuta una seconda risoluzione con `AlreadyResolved`, come oggi: `applied`, `expired` e lo stesso `outcomeUnknown` non si riaprono.
- **Un esito incerto non si ribadisce.** Un `requestResolved` con risoluzione `outcomeUnknown` su una richiesta già `outcomeUnknown` è rifiutato e non produce eventi: non si journala una transizione che non cambia nulla.
- **Nessun nuovo evento, nessun nuovo stato, nessuna nuova versione del contratto.** La transizione passa da `resolvedByRuntime`, già nel journal di D8-P3, e il replay la applica come le altre.
- **Provenienza invariata.** Il messaggio è verificato come oggi: la sessione deve essere nel catalogo per quell'adapter, collegata e con la capability di ricezione del tipo della richiesta; altrimenti l'adapter è sospeso per violazione di provenienza (AD-019).
- **Il comando non cambia.** La ricevuta con cui `decide` ha risposto resta quella che è: un comando chiuso come `outcomeUnknown` non torna indietro. La verità sull'applicazione della decisione è lo stato della richiesta, che lo stream pubblica con `requestUpdate`.
- **L'hub non decide nulla.** Non è l'hub a stabilire che l'azione è stata eseguita: registra soltanto ciò che l'adapter ha osservato e lo pubblica.

### Adapter di riferimento: modalità `late-effect`

- `sess.one` solleva la stessa approvazione delle altre modalità con richieste, con la stessa impronta sintetica.
- All'operazione di `approve`, `reject` o `reply` — ogni operazione che si riferisce a una richiesta; `stop` non ne ha una e si comporta come nelle altre modalità — l'adapter risponde `operationAccepted` e poi `operationResult` con esito `outcomeUnknown` e motivo `runtimeUnobservable`: il runtime ha accettato la decisione ma non ha lasciato osservare l'effetto.
- Subito dopo invia `requestResolved` con risoluzione `applied` per la richiesta dell'operazione.
- Le altre modalità non cambiano. `late-effect` entra nell'elenco delle modalità deducibili dal nome dell'eseguibile.

## Prove

| Prova | Verifica |
| --- | --- |
| `c2_p01_an_uncertain_outcome_becomes_applied_when_the_effect_shows_up` | Con `late-effect`: la ricevuta di `approve` è `outcomeUnknown` con motivo `runtimeUnobservable`; la richiesta passa ad `applied`; gli stream pubblicano `pending`, `decided`, `outcomeUnknown`, `applied`; il comando conserva il suo esito e la richiesta resta applicata |
| `requests::tests::an_uncertain_outcome_becomes_applied_when_the_runtime_shows_the_effect` | La transizione e il rifiuto di una seconda risoluzione su una richiesta applicata |
| `requests::tests::an_uncertain_outcome_is_not_repeated_and_no_other_closure_reopens` | Un esito incerto non si ribadisce; una richiesta scaduta non si riapre |
| `requests::tests::replay_rebuilds_an_uncertain_outcome_that_becomes_applied` | Il replay del journal ricostruisce la stessa sequenza `outcomeUnknown` → `applied` dello stato in memoria |

La prova di accettazione copre `approve`; `reject` e `reply` seguono lo stesso ramo del codice e non hanno una prova propria. La prova di accettazione fallisce senza la modifica: senza la transizione l'hub ignora il `requestResolved` e la richiesta resta `outcomeUnknown`.

## Limiti

- La metà dell'adapter è fuori da questo repository: l'adapter Claude Code adotterà la regola in un passo separato del monorepo privato, e fino ad allora un hub con C2 si comporta come prima.
- Un esito incerto resta tale se l'adapter non osserva mai l'effetto: la correzione non trasforma un esito ignoto in un successo, lo aggiorna soltanto quando l'effetto è stato visto.
- Nel runtime reale un `reject` non produce un evento successivo osservabile, quindi lì resta un esito incerto anche con C2; la modalità `late-effect` dell'adapter di riferimento simula invece l'effetto per ogni operazione che ha una richiesta.
