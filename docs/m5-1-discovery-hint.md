# M5.1 — Avviso di discovery dalla superficie C

**Specifica del 6 dicembre 2026.** Decisione in [AD-034](decisions.md#ad-034--avviso-di-discovery-dalladapter-m51). Prove di accettazione già scritte: [`crates/totum-contract/tests/m5_1_acceptance.rs`](../crates/totum-contract/tests/m5_1_acceptance.rs) (10 prove, con la fixture `valid/discovery-hint.json`) e [`crates/totum-daemon/tests/m5_1_hint.rs`](../crates/totum-daemon/tests/m5_1_hint.rs) (3 prove, solo Unix). L'implementatore non modifica i due file di prova né la fixture; una prova che sembra sbagliata si segnala nella PR.

## Problema

L'hub accetta `requestRaised` soltanto se il proprio catalogo dà già alla sessione la capability di ricezione del tipo della richiesta ([M2.2, «Pump»](m2-hub.md#pump)); altrimenti la provenienza non è verificata e l'adapter viene sospeso (AD-019). Il catalogo si aggiorna soltanto con le discovery, che il daemon residente ripete ogni 30 secondi (`resident::DISCOVERY_INTERVAL`).

Un adapter reale scopre spesso che una sessione è pronta a ricevere approvazioni **dopo** la discovery: per esempio l'adapter Claude Code la rende disponibile soltanto al primo segnale del proprio hook in quella sessione. Oggi l'adapter deve trattenere la richiesta fino alla discovery successiva, e la richiesta arriva al controller con fino a 30 secondi di ritardo, mentre il runtime è fermo ad attendere.

## Soluzione

Un messaggio nuovo della superficie C, `discoveryHint`, con cui l'adapter dice all'hub che le capability o l'elenco di alcune sessioni sono cambiati. L'hub risponde rifacendo **presto** la discovery di quell'adapter. La verifica della provenienza **non cambia**: l'avviso non concede nulla, abbrevia soltanto l'attesa della discovery.

### `discoveryHint` (adapter → hub)

```json
{
  "surface": "adapter",
  "version": { "major": 1, "minor": 0 },
  "id": "fixture-discovery-hint",
  "type": "discoveryHint",
  "sessionIds": ["session-1"]
}
```

| Campo | Regola |
| --- | --- |
| `sessionIds` | obbligatorio: lista degli identificativi **del runtime** delle sessioni cambiate, con le stesse regole di `sessionId`. Almeno uno, al massimo 256, senza ripetizioni. Assente → `MissingField`; vuota, non una lista, con un elemento non valido o ripetuto → `InvalidField`; oltre 256 → `LimitExceeded`; sempre sul campo `sessionIds` |

- Esiste **solo sulla superficie `adapter`**: lo stesso documento con un'altra superficie è `UnknownMessageType`.
- Non porta `correlationId`, come `sessionEvent`; un `correlationId` presente è un errore sul campo `correlationId`.
- I campi sconosciuti si ignorano, come per gli altri messaggi.
- La versione resta 1.0, per la stessa ragione di AD-027 e AD-028: un hub che non conosce il tipo lo tratta come oggi un messaggio inatteso, e un adapter non deve inviarlo prima di aver ricevuto l'`hubHello` (vedi «Compatibilità»).

### Comportamento dell'hub

- **Ricezione.** L'host consegna l'avviso, nell'ordine di arrivo e senza perderlo, come `sessionEvent`, `requestRaised` e `requestResolved`, anche quando arriva mentre l'host attende la risposta a un'operazione o a una discovery.
- **Effetto.** L'avviso segna l'adapter come «da riscoprire». Il daemon residente rifà la discovery di un adapter segnato e `Ready` con lo stesso percorso della discovery periodica (`Hub::rediscover`: discovery, collegamento delle sessioni nuove, barriera, pubblicazione delle viste cambiate) **entro un secondo** dall'arrivo dell'avviso, salvo il limite qui sotto. La discovery fatta per un avviso vale anche come discovery periodica: il prossimo giro a 30 secondi riparte da lì.
- **Limite.** Al più **una** discovery dovuta agli avvisi per adapter **ogni secondo**. Gli avvisi arrivati mentre una discovery è in corso o nel secondo successivo si **fondono** in una sola discovery successiva; nessun avviso si perde, ma molti avvisi non producono molte discovery. Un adapter che invia avvisi senza sosta costa al più una discovery al secondo, e non diventa un motivo di perdita o di sospensione.
- **Contenuto.** `sessionIds` è informativo: l'hub rifà la discovery dell'intero adapter e **non** verifica gli identificativi. Un identificativo che il catalogo non conosce non è una violazione: una sessione nuova è proprio uno dei casi in cui l'adapter può inviare l'avviso. L'avviso non modifica il catalogo, non si journala, non si pubblica e non cambia lo stato di sospensione.
- **Provenienza.** Invariata. Una `requestRaised` che arriva prima che la discovery abbia aggiornato il catalogo resta non verificata e sospende l'adapter come oggi. Spetta all'adapter inviarla **dopo** il `discoveryResult` che riporta la capability: l'hub applica quel risultato al catalogo prima di leggere i messaggi che lo seguono.
- **Fuori dal daemon residente.** `Hub` in libreria espone in qualche forma gli adapter segnati (un metodo che li restituisce e li azzera, o simile: forma libera); `pump` non rifà la discovery da sé, così la sua durata resta limitata dal budget.

### Compatibilità

Un hub precedente a M5.1 riceve `discoveryHint` come un messaggio inatteso e, secondo M2.3, perde l'adapter. Oggi l'unico hub è questo daemon e l'adapter Claude Code fissa la revisione del contratto: l'adapter adotterà l'avviso in un passo separato, insieme all'aggiornamento della revisione, e da allora richiederà un daemon con M5.1. Non si introduce una capability per negoziarlo, per lo stesso motivo per cui non la hanno `requestRaised` e `requestResolved` (AD-028).

### Adapter di riferimento: modalità `late-prepared` e `late-prepared-silent`

Le altre modalità non cambiano. In `late-prepared`:

- `adapterHello` dichiara `discoverSessions`, `readStatus`, `receiveApproval`, `decideApproval`;
- la discovery dichiara una sola sessione, `sess.late`, non conclusa, modalità `observed`. **Prima** dell'`attach` di `sess.late`, `receiveApproval` e `decideApproval` **non** sono fra le sue capability e compaiono in `unavailableCapabilities` con motivo `sessionNotPrepared`;
- all'`attach` di `sess.late` l'adapter invia un `sessionEvent` `updated` con stato `approval` e revisione 1, **poi** un `discoveryHint` con `sessionIds` `["sess.late"]`;
- ogni discovery **successiva** all'`attach` riporta `sess.late` con stato `approval`, revisione 1, e `receiveApproval` e `decideApproval` fra le capability, senza voci in `unavailableCapabilities`;
- subito dopo il **primo** `discoveryResult` che riporta le due capability, l'adapter invia un `requestRaised`: `requestId` `req.late.one`, `kind` `approval`, `sessionRevision` 1, `reportedRisk` `low`, descrizione non vuota e digest di 64 caratteri esadecimali, sempre lo stesso. Lo invia una sola volta per processo;
- `approve` su `req.late.one` riceve `operationAccepted` e poi `operationResult` `succeeded`, come in `requests`.

`late-prepared-silent` è identica, ma non invia il `discoveryHint`: la richiesta si apre soltanto con la discovery periodica.

Entrambe entrano nell'elenco delle modalità deducibili dal nome dell'eseguibile.

## Prove

| Prova | Verifica |
| --- | --- |
| `m5_1_c01`–`c10` | formato wire: fixture valida, nomi in andata e ritorno, campo obbligatorio, lista vuota, limite di 256, identificativi non validi o ripetuti, `correlationId` rifiutato, solo superficie `adapter`, campi sconosciuti ignorati, versione 1.0 |
| `m5_1_h01` | con `late-prepared`, `req.late.one` è `pending` entro 10 secondi dalla prontezza del daemon, e la sessione ha allora `receiveApproval` e `decideApproval` |
| `m5_1_h02` | `totum decide … approve --confirm` riesce (`succeeded`) e la richiesta diventa `applied`: l'adapter non è stato sospeso |
| `m5_1_h03` | con `late-prepared-silent`, per 5 secondi la richiesta non si apre, mentre la sessione è visibile con `receiveApproval` assente per `sessionNotPrepared` |

Le prove interne restano libere; sono attese almeno prove unitarie del limite di una discovery al secondo e della fusione degli avvisi, e della consegna dell'avviso arrivato durante un'operazione.

## File che M5.1 tocca

`crates/totum-contract/src/` (messaggio, decodifica, re-export), `crates/totum-daemon/src/` (host, hub, resident), `crates/totum-reference-adapter/src/main.rs`, `docs/protocol.md` (tabella dei messaggi C e sezione sull'avviso, elenco delle fixture), `docs/m2-hub.md` (rimando dalla sezione «Pump»), questo file (esito dell'implementazione). Nessuna dipendenza nuova.
