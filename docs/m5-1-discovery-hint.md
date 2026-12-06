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
- **Effetto.** L'avviso segna l'adapter come «da riscoprire». Il daemon residente rifà la discovery di un adapter segnato e `Ready` con lo stesso percorso della discovery periodica (`Hub::rediscover`: discovery, collegamento delle sessioni nuove, barriera, pubblicazione delle viste cambiate) **entro un secondo** dall'arrivo dell'avviso, salvo il limite e la quota qui sotto. La discovery fatta per un avviso vale anche come discovery periodica: il prossimo giro a 30 secondi riparte da lì.
- **Limite.** Al più **una** discovery dovuta agli avvisi per adapter **ogni secondo**. Gli avvisi arrivati mentre una discovery è in corso o nel secondo successivo si **fondono** in una sola discovery successiva; nessun avviso si perde, ma molti avvisi non producono molte discovery. Un adapter che invia avvisi senza sosta costa al più una discovery al secondo, e non diventa un motivo di perdita o di sospensione.
- **Quota del thread dell'hub (revisione del 6 dicembre 2026).** La discovery è sincrona sul thread dell'hub e una risposta lenta, ma entro `RESPONSE_TIMEOUT`, lo occupa fino a qualche secondo fra discovery e barriera. Perché gli avvisi non diventino un modo di monopolizzarlo:
  - la discovery per avviso successiva dello stesso adapter è dovuta non prima di un secondo dall'**inizio** della precedente e non prima di **dieci volte la sua durata** dalla sua **fine**. Una discovery di pochi millisecondi lascia il limite a un secondo; una che dura due secondi rinvia la successiva di venti. Così le discovery per avviso di un adapter occupano al più circa un decimo del thread;
  - **al più una discovery per avviso per giro** del supervisore, fra tutti gli adapter: se più adapter segnati sono dovuti nello stesso giro, si serve quello atteso da più tempo e gli altri restano segnati per i giri successivi. La discovery periodica non è toccata da questa regola;
  - «entro un secondo» vale quindi per un adapter la cui discovery è rapida e in assenza di altri adapter in attesa; non è una garanzia in tempo reale.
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

## Esito dell'implementazione (6 dicembre 2026)

Implementata il 6 dicembre 2026 sul ramo `m5-1-discovery-hint` e corretta lo stesso giorno dopo la revisione, con la quota del thread dell'hub descritta sopra. Le 13 prove di accettamento passano senza modifiche — le 10 del contratto in `m5_1_acceptance.rs` e le 3 sul binario reale in `m5_1_hint.rs`, eseguite tre volte di seguito su macOS — insieme a tutte le prove esistenti del workspace. Trentatré prove nuove dell'implementatore le completano: 10 in `crates/totum-contract/tests/m5_1_wire.rs` (valori decodificati e confini del formato), 10 unitarie nel daemon (3 nell'host e 7 nel supervisore), 5 in `crates/totum-reference-adapter/tests/m5_1_requests.rs` (le modalità dell'adapter, parlando con il processo sul filo), 5 in `m5_1_hub.rs` (l'hub in libreria) e 3 in `m5_1_supervisor.rs` (il supervisore con l'istante iniettato); la fixture `valid/discovery-hint.json` è nell'elenco `VALID_FIXTURES` di `fixtures.rs`. Linux e Windows non sono eseguiti in locale: il workspace, prove comprese, passa `cargo clippy --all-targets` con `-D warnings` per `x86_64-pc-windows-gnu`.

Scelte non ovvie, rispetto al testo sopra che resta la specifica:

- **Dove l'host conserva l'avviso arrivato durante un'operazione.** `AdapterHost::next_adapter_event` consegna `AdapterEvent::DiscoveryHint` esattamente come `requestRaised`: un avviso arrivato mentre l'host attende una discovery, un'operazione o un ping finisce nella stessa coda interna che già parcheggia eventi e richieste (`pending`), ne esce prima che venga letto un messaggio nuovo e conserva l'ordine di arrivo rispetto agli altri messaggi dell'adapter. L'operazione non ne risente. `AdapterHost::next_event`, la lettura di D6 che consegna soltanto eventi di sessione, lo tratta come un messaggio inatteso e mette in quarantena la generazione, come già fa con `requestRaised`: è la regola unica del lettore che non conosce il tipo, non una scelta nuova.
- **Che cosa fa e che cosa non fa l'hub in libreria.** Un avviso conta come applicato in `Hub::pump` — ha avuto un effetto: l'adapter è segnato — ma non tocca catalogo, journal, stream e sospensione, e `pump` non rifà mai la discovery. L'hub espone due letture, `Hub::is_hinted(name)` e `Hub::hinted_adapters()`: il segno **non** lo toglie chi le chiama, ma la discovery dell'adapter — `Hub::rediscover`, quella periodica o l'avvio dopo una perdita —, e lo toglie all'inizio, prima di chiedere lo snapshot. Così un avviso scritto dall'adapter dopo il risultato, prima del pong che chiude la barriera, viene letto dalla lettura finale della stessa discovery e resta pendente per la successiva: non si perde, e non viene scambiato per già servito. Su un adapter non pronto il segno non ha effetto — il supervisore guarda soltanto gli adapter pronti — e l'avvio dopo una perdita lo azzera.
- **Come il residente applica il limite.** Per ogni adapter la supervisione conserva in quale giro è stata fatta l'ultima discovery che ha servito un avviso e quanto è durata. Una discovery per avviso è dovuta subito la prima volta e poi, soltanto, quando è trascorso il più lungo fra un secondo da quel giro (`HINT_DISCOVERY_INTERVAL`) e undici volte la durata della discovery, cioè dieci volte la sua durata dalla sua fine (`HINT_DISCOVERY_SPACING`). Una discovery che trova l'adapter segnato consuma il limite qualunque scadenza l'abbia fatta partire — anche la periodica —; un fallimento azzera il limite, perché la generazione nuova rifà comunque la discovery all'avvio. Scadenze e intervalli restano misurati sull'istante iniettato in `Supervisor::tick`, come il resto della supervisione.
- **Scostamento dalla specifica: il secondo conta dal giro, non dalla fine.** La specifica dice che l'intervallo si misura dalla fine ed è il maggiore fra un secondo e dieci volte la durata. L'attuazione conta quel secondo dall'inizio del giro in cui la discovery è stata fatta. Ogni volta che dieci volte la durata supera un secondo l'attesa è quella della specifica, misurata dalla fine; sotto, è il maggiore fra un secondo dal giro e dieci volte la durata dalla fine, che con una discovery di pochi millisecondi — è il caso dell'adapter di riferimento — è il secondo dal giro, cioè la durata stessa prima della fine. È la scelta che lascia intatta la prova scritta con la prima implementazione, `hints_without_end_cause_at_most_one_discovery_per_second_and_merge`: con l'adapter reale attende la discovery successiva esattamente un secondo dopo il giro, e un secondo misurato dalla fine l'avrebbe fatta fallire di pochi millisecondi. La quota del thread non ne risente: le discovery per avviso di un adapter occupano comunque al più un undicesimo del thread.
- **Come si misura la durata.** Attorno alla chiamata a `Hub::rediscover`, dalla richiesta dello snapshot al pong che chiude la barriera, con l'orologio del supervisore, che in produzione è `Instant::now`: l'istante iniettato in `Supervisor::tick` dice quando comincia il giro, non quanto dura una discovery. Le prove del crate costruiscono il supervisore con un orologio loro (`Supervisor::with_clock`), così una discovery «dura» quanto la prova decide e l'attesa si prova senza attendere davvero.
- **Come il residente applica la fusione.** Non ha uno stato proprio: gli avvisi arrivati mentre una discovery è in corso o mentre l'attesa è in corso si limitano a tenere alto il segno nell'hub, e il giro in cui il limite scade fa **una** sola discovery che li serve tutti. Molti avvisi restano un segno solo, e un adapter che avvisa senza sosta ottiene una discovery al secondo se la sua discovery è rapida e una ogni dieci volte la sua durata se è lenta, senza diventare una perdita né un errore.
- **Al più una discovery per avviso per giro.** Prima di sistemare gli adapter il giro sceglie l'unico a cui spetta la discovery per avviso: fra quelli pronti, segnati e il cui limite è scaduto, quello che attende da più tempo, dove l'attesa conta dal giro della sua ultima discovery per avviso o, se non ne ha in questa generazione, da quando è pronto; a parità di attesa vince il primo per nome. L'istante dell'avviso non è stato scelto perché l'hub non lo misura: il segno è un insieme di nomi, e sarebbe comunque approssimato al giro in cui l'avviso viene letto. Chi resta segnato è servito dal giro subito dopo, che parte senza attesa. La discovery periodica non è toccata: resta una per adapter e, trovando l'adapter segnato, serve l'avviso e consuma il limite con la propria durata.
- **Come si combina con la discovery periodica.** La discovery fatta per un avviso aggiorna anche l'istante dell'ultima discovery: l'intervallo di 30 secondi riparte da lì, e un adapter che avvisa più spesso di ogni 30 secondi non vede mai una discovery periodica in più. L'avvio **non** consuma il limite: un avviso letto durante l'avvio — è il caso di `late-prepared` — è servito dal giro subito dopo, perché attendere un secondo violerebbe proprio il «entro un secondo». L'avvio ha chiesto lo snapshot prima che l'adapter annunciasse il cambiamento, quindi non serve quell'avviso.
- **Modalità di prova oltre le due della specifica.** `hint-before-pong` manda tre avvisi prima di ogni pong e, dopo la prima, cambia a ogni discovery l'etichetta di `proj.one`: un adapter che avvisa senza sosta, le cui discovery si contano nel journal. Serve al limite e alla fusione. `hint-on-operation` è identica a `requests`, ma prima di rispondere a un'operazione manda un avviso per `sess.ghost`: serve alla consegna durante un'operazione e alla non verifica degli identificativi. Nelle due modalità della specifica i nomi non fissati sono `rt.late`, `proj.late`, `conv.late`, `exec.late`, e la discovery prima del collegamento dichiara lo stato `working`.
- **Adapter di prova senza processo.** Le prove unitarie della quota hanno bisogno di due adapter pronti e di una durata decisa dalla prova, e dentro il crate non c'è un binario che parli la superficie C. `adapter_host::fake_adapter` crea un host già pronto, con l'hello ricevuto e un thread al posto del processo che risponde a ogni discovery con uno snapshot senza sessioni, a ogni ping con il pong e conta le discovery; `AdapterLifecycle::started` e `Hub::add_started_adapter` lo inseriscono nell'hub. Esistono soltanto nelle prove del crate e nulla di essi è raggiungibile dal daemon.
- **Prove sensibili.** Si è verificato che le prove del limite e della combinazione con la periodica falliscono quando si toglie il limite o quando l'intervallo periodico non riparte dalla discovery per avviso: la prima discovery per avviso è servita 900 ms dopo l'avvio, così trenta secondi dopo l'avvio la periodica non è ancora dovuta. Nelle prove della quota, togliendo la durata dall'attesa falliscono le tre prove della discovery lunga, togliendo la scelta di un adapter per giro falliscono le due prove con due adapter e scegliendo per nome fallisce quella di chi attende da più tempo.
- **File toccati oltre l'elenco.** `crates/totum-daemon/src/lib.rs` (una frase di documento del modulo) e, per la quota, `adapter_host.rs` e `lifecycle.rs` (soltanto l'attrezzatura di prova senza processo), oltre ai file di prova nuovi elencati sopra, con le prove unitarie dentro i sorgenti dell'host e del supervisore. `Cargo.lock`, `rust-toolchain.toml`, `.github/` e le prove esistenti non sono stati toccati, salvo l'elenco `VALID_FIXTURES` di `fixtures.rs`; `docs/protocol.md` e `docs/m2-hub.md`, già nell'elenco, riportano la quota nella frase sul limite; nessun `unsafe` nuovo e nessun `unwrap`, `expect` o `panic!` nuovo su input esterni nel codice di libreria.

Limiti:

- **«Entro un secondo» e la quota non sono tetti rigidi.** L'avviso è servito dal giro che lo legge, a meno del limite, e il thread dell'hub attende al più 50 ms fra due giri senza lavoro. Ma una discovery è sincrona sul thread dell'hub: con più adapter l'avvio, una discovery lenta di un altro adapter o la discovery periodica di un altro adapter nello stesso giro ritardano quello successivo. La quota limita soltanto le discovery per avviso: un adapter lento continua a occupare il thread con l'avvio di ogni generazione e con la discovery periodica, e la durata si misura attorno a `Hub::rediscover`, non al giro intero.
- **`sessionIds` non è letto da nessuno.** L'hub rifà sempre la discovery dell'intero adapter, come dice AD-034; una discovery mirata resta la revisione indicata in quella decisione.
- **Non provato.** Un adapter perso con un avviso pendente, perché l'adapter di riferimento non combina `exit-once` con gli avvisi; più adapter che avvisano insieme **con processi reali**, perché l'adapter di riferimento dichiara un'istanza fissa: la quota di una discovery per giro è provata soltanto con gli adapter di prova senza processo; l'esecuzione su Linux e su Windows, affidata alla CI.
