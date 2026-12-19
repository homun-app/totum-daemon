# Dispatch dei comandi (D8-P4)

`totum_daemon::command_dispatch` collega la superficie B all'host D6: un
`CommandSubmit` ammesso da `authz` viene registrato, consegnato come operazione
della superficie C e seguito fino alla ricevuta. Nessun comando raggiunge
l'adapter senza un `authz::Authorization` che corrisponda a sessione, richiesta
e impronta dell'azione. Il modulo non apre canali, non conosce controller e
non è collegato al binario residente.

## Autorizzazione

`Commands::receive` e `dispatch` pretendono il token prodotto da
`Authorizer::authorize`. Il token viene confrontato con il comando: la sessione
e la richiesta devono coincidere e l'impronta dell'azione deve essere quella
approvata. Un token di un'altra richiesta produce
`DispatchError::AuthorizationMismatch` e nessuna registrazione.

Il comando `stop` non ha un percorso di autorizzazione in questo incremento:
non esiste una richiesta su cui `authz` produca un token, quindi viene
rifiutato con `DispatchError::UnsupportedStop`.

## Ciclo di vita

| Stato | Significato |
| --- | --- |
| `accepted` | l'hub ha autorizzato e registrato il comando |
| `rejected` | l'hub o l'adapter hanno rifiutato il comando: nessun effetto |
| `dispatched` | l'operazione è stata consegnata all'adapter |
| `succeeded` | esito confermato dal runtime |
| `failed` | fallimento certo comunicato dal runtime |
| `outcomeUnknown` | l'hub non può stabilire l'esito; non è un fallimento |
| `cancelled` | accettato ma non consegnato, annullato dalla riconciliazione |
| `expired` | scadenza raggiunta prima dell'invio |

`accepted` non è un esito: dice soltanto che l'hub ha autorizzato e registrato
il comando. `dispatched` segue l'accettazione dell'operazione da parte
dell'adapter, e soltanto da lì arrivano `succeeded`, `failed` e
`outcomeUnknown`.

## Deduplicazione e scadenza

Lo stesso identificativo ripresentato con lo stesso payload restituisce la
ricevuta corrente senza una seconda dispatch, anche dopo una riconnessione; lo
stesso identificativo con un payload diverso è
`DispatchError::IdempotencyConflict`. Un comando che arriva dopo la scadenza
chiude subito con la ricevuta `expired` e l'errore `requestExpired`, e nessuna
operazione raggiunge l'adapter.

`Commands::lookup` restituisce la ricevuta di un comando noto o `notFound`; si
usa dopo una disconnessione avvenuta fra invio e ack.

## Riconciliazione

`Commands::reconcile` si esegue all'avvio, dopo il replay: un comando
`accepted` non confermato passa a `cancelled`, un comando `dispatched` senza
esito passa a `outcomeUnknown` con motivo `connectionLost`, perché il processo
che lo eseguiva non c'è più. Nessun esito viene inventato e la riconciliazione
restituisce gli eventi da journalare.

## Journal

Ogni transizione è un evento versionato (`accepted`, `rejected`, `dispatched`,
`succeeded`, `failed`, `outcomeUnknown`, `cancelled`, `expired`) scritto nel
journal condiviso con il dominio `commands`, schema 1 e limite di 64 KiB. Il
replay applica soltanto i documenti del proprio dominio e ricostruisce lo
stesso stato; un evento non applicabile interrompe il replay.

Un errore dell'host in attesa dell'esito lascia il comando `dispatched`: la
riconciliazione all'avvio lo chiuderà come `outcomeUnknown`. La scrittura nel
journal segue l'applicazione in memoria, come per le richieste di D8-P3.

## Avvio di una sessione (N3, [AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller))

Un `startSession` riusa tutto ciò che sta sopra — identificativi, ricevute,
consultazione, idempotenza, riconciliazione e dominio del journal — senza
nominare una sessione che all'avvio non esiste ancora:

- la parte deduplicabile è `StartSubmission`: agente, progetto dell'elenco,
  scadenza e **digest SHA-256** del primo prompt (`prompt_digest`), mai il
  testo. `Submission` la affianca alla decisione nello stesso documento: le due
  forme si distinguono dai campi obbligati, il documento di una decisione resta
  byte per byte quello di prima e un journal scritto prima si rilegge senza
  migrazione. Gli avvii condividono con i comandi lo spazio degli
  identificativi: un `commandId` già usato è un conflitto di idempotenza in
  entrambe le direzioni, e `Commands::registered_start` lo dice prima di ogni
  altra informazione;
- `start` pretende `StartAuthorization`, il token di
  `Authorizer::authorize_start`, e verifica che corrisponda al comando
  consegnato; registra `accepted` — oppure `expired`, con `requestExpired` e
  senza operazione — poi invia il `sessionStart` con il `cwd` risolto dall'hub
  e attende al più i due secondi di sempre: `dispatched` oppure `rejected`,
  journalati. L'esito non si attende;
- `mark_start_resolved` chiude il comando con `CommandEvent::StartResolved
  { commandId, sessionId?, outcome }`, e la ricevuta — anche alla
  consultazione — nomina la sessione nata soltanto negli stati `succeeded`,
  `failed` e `outcomeUnknown`, quando l'adapter l'ha dichiarata;
- `Commands::start_in_course` dice se un controller ha un avvio in corso, cioè
  un comando `dispatched` non ancora concluso: è il limite di uno per
  controller. Un comando `accepted` la cui consegna non ha avuto risposta non
  conta, perché l'adapter non ha accettato nulla. Un avvio in corso alla
  perdita dell'adapter è `outcomeUnknown` con `connectionLost`; alla riapertura
  valgono le regole di riconciliazione di sopra.

## Limiti

- Il comando `stop` non è autorizzabile e non raggiunge l'adapter.
- Nessuna identità del controller: il token porta un `controller_id` opaco
  fornito dai test; l'associazione controller–grant arriva con il registro di
  D9.
- Nessun canale reale: il controller è simulato dai test e il dispatcher è
  chiamato direttamente.
- Gli esiti incerti del riferimento sintetico vengono dalla modalità
  `crash-after-ack`; gli stati `accepted` e `dispatched` senza esito sono
  provati dalla riconciliazione.
- Le prove dei contratti sono in [d8-contracts.md](d8-contracts.md).
