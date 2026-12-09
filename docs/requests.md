# Ciclo di vita delle richieste (D8-P3)

`totum_daemon::requests` tiene in memoria lo stato delle richieste approvate o
risposte dai controller e lo persiste nel journal di D4. Il modulo non parla
il protocollo, non apre canali, non applica policy e non è collegato al
binario residente: riceve richieste e decisioni già ammesse da `authz` e
restituisce gli eventi da journalare.

## Stati

| Stato | Significato | Decidibile |
| --- | --- | --- |
| `pending` | aperta, nessuna decisione | sì |
| `decided` | prima decisione valida registrata, non ancora applicata | no |
| `deliveryFailed` | la decisione non è stata consegnata al runtime; la revisione è cresciuta | sì |
| `applied` | esito `applied` confermato o osservato | no |
| `outcomeUnknown` | l'hub non può stabilire l'esito; non è un fallimento | no |
| `expired` | scaduta senza decisione | no |

La revisione iniziale è quella della richiesta (`sessionRevision`); cresce
soltanto quando una consegna fallisce. Una decisione con revisione diversa da
quella corrente è rifiutata con `StaleRevision` e non produce transizioni.

## Regole

- La prima decisione valida vince. Una seconda decisione riceve
  `AlreadyResolved` con lo stato corrente: non esiste doppia esecuzione.
- L'impronta della decisione deve coincidere con quella dell'azione della
  richiesta (`DigestMismatch`) e il tipo deve corrispondere a quello della
  richiesta (`KindMismatch`): `approve`/`reject` per `approval`, `reply` per
  `input`.
- Una chiave già aperta è un rifiuto (`DuplicateRequest`).
- Un esito comunicato dal runtime chiude la richiesta anche senza una
  decisione remota: `resolve_by_runtime` accetta una richiesta pendente,
  decisa o con consegna fallita, perché una decisione presa localmente vince.
- Una richiesta già chiusa con esito incerto passa ad `applied` quando il
  runtime mostra l'effetto che l'hub non aveva potuto osservare (C2,
  [c2-observed-outcome.md](c2-observed-outcome.md)). È l'unica chiusura che si
  corregge: un esito incerto non si ribadisce tale e nessun'altra chiusura si
  riapre.
- `expire` chiude solo le richieste ancora decidibili con scadenza raggiunta e
  restituisce gli eventi, in ordine di chiave. Una richiesta già decisa non
  scade.
- `mark_outcome_unknown` chiude come `outcomeUnknown` una richiesta non
  conclusa (`pending`, `decided`, `deliveryFailed`) e restituisce l'evento;
  una richiesta conclusa lo rifiuta. Gli eventi usano l'`outcomeUnknown` già
  esistente, che `apply` ammette dagli stessi tre stati. È la primitiva con
  cui l'hub riconcilia all'avvio le richieste che nessun adapter ha rimesso
  (C4, AD-037): le ammissioni vivono in memoria e un adapter al riavvio è una
  nuova istanza con nuove sessioni, quindi nessuna richiesta di una vita
  precedente può più progredire. La riconciliazione non vive qui: è
  `Hub::reconcile_requests`, che chiude le sole richieste senza ammissione al
  primo giro di supervisione completato, e `requests` non sa cosa sia
  un'ammissione.

## Eventi e journal

Ogni transizione è un evento versionato: `opened`, `decided`,
`deliveryFailed`, `applied`, `outcomeUnknown`, `resolvedByRuntime`,
`expired`. `append` scrive il documento con schema 1 e limite di 64 KiB e
restituisce la sequenza assegnata; `replay` rilegge il journal a pagine dalla
posizione più bassa conservata e ricostruisce lo stesso stato. Un evento del
proprio dominio non applicabile interrompe il replay senza inventare stato.

Il journal è condiviso con gli eventi del registry di D7. Ogni documento porta
un campo `domain`: `registry` per il catalogo, `requests` per questo modulo.
Un documento di un altro dominio produce `Decoded::Foreign` e il replay lo
ignora. I documenti scritti prima dell'introduzione del dominio non hanno il
campo e appartengono al `registry`, così il journal di D7 resta leggibile.

## Limiti

- Lo stato vive in memoria; la persistenza è il journal, riletto dal replay.
- Nessuna identità né autorizzazione: la decisione arriva già ammessa, il
  modulo non conosce controller e grant.
- Nessun canale: il dispatcher di D8-P4 collega `Authorization` alle
  transizioni; le prove dei contratti sono in [d8-contracts.md](d8-contracts.md).
- `stop` non è ancora modellato come transizione: la superficie B lo
  definisce, ma il ciclo di vita delle richieste non lo riceve.
