# Catalogo, eventi e ciclo di vita degli adapter (D7)

D7 collega l'host degli adapter di D6 a un catalogo con revisioni e al journal
D4. Sono moduli di libreria del crate `totum-daemon`:

- `totum_daemon::registry` — catalogo di adapter, runtime, progetti e sessioni,
  capacità efficaci e riconciliazione della discovery;
- `totum_daemon::event_normalizer` — documenti versionati degli eventi nel
  journal e replay;
- `totum_daemon::lifecycle` — il coordinatore fra host, catalogo e journal.

Nessuno dei tre parla il protocollo del binario: sono la libreria che l'hub
usa. Dal M2.3 il daemon residente apre l'hub all'avvio, avvia gli adapter
elencati in `adapters.json` — oggi il solo riferimento sintetico — e lo
supervisiona sul thread dell'hub ([AD-030](decisions.md#ad-030--revisione-totum-perdita-delladapter-e-supervisione-dellhub-residente-m23)).

Dal 4 dicembre 2026 il catalogo conserva anche lo stato `unknown` e le
capacità assenti con il motivo dichiarati dall'adapter (M1, [AD-027](decisions.md#ad-027--stato-unknown-e-capability-assenti-con-motivo-m1)).
Dal M2.3 una sessione porta due revisioni e il catalogo conosce la perdita
dell'adapter.

## Modello

| Livello | Chiave | Contenuto |
| --- | --- | --- |
| Adapter | `adapterInstanceId` dell'hello | prodotto, superficie tecnica, versione, capacità dichiarate |
| Runtime | adapter + `runtimeId` | stato, versione, capacità del runtime (o quelle dell'adapter se assenti) |
| Progetto | adapter + `projectId` | etichetta facoltativa |
| Sessione | adapter + runtime + `sessionId` + `executionId` | stato, modalità, conversazione, esecuzione, revisione Totum, revisione d'origine, capacità efficaci, capacità assenti con motivo |

Una conversazione può avere più esecuzioni: `conversationId` condivide la
conversazione, `executionId` distingue le sessioni. Il catalogo conserva una
mappatura fra la chiave del fornitore e un identificativo Totum opaco
(`totum.session.<n>`), stabile finché la mappatura resta nel journal. Due
istanze dello stesso adapter restano distinte, anche sugli stessi
identificativi del fornitore.

Le capacità efficaci di una sessione sono l'intersezione dei tre livelli —
capacità dell'adapter, del runtime e della sessione — nell'ordine dichiarato
dalla sessione, senza duplicati. Un runtime che omette `declaredCapabilities`
eredita le capacità dell'adapter (AD-018).

Le capacità assenti (`unavailableCapabilities`) sono un elenco separato: ogni
voce porta una capacità e un motivo chiuso fra `sessionNotPrepared`,
`runtimeVersionUnsupported`, `previewNotEnabled` e `notImplemented`. Il
catalogo le conserva come le ha dichiarate la sessione e non le usa nel
calcolo delle capacità efficaci: il motivo spiega l'assenza, non concede nulla,
e una capacità assente non è mai fra quelle dichiarate dalla sessione. I
motivi sono descritti in [protocol.md](protocol.md).

## Revisioni e riconciliazione

Ogni evento di sessione porta la revisione dell'adapter. Una sessione creata
dalla discovery nasce con entrambe le revisioni a zero. Dal M2.3 (AD-030) una
sessione porta **due contatori distinti**:

- `revision` è la **revisione Totum**: avanza di uno a ogni cambio applicato
  alla sessione, qualunque ne sia l'origine — un evento dell'adapter, la
  discovery, la perdita dell'adapter — ed è il numero che `sessionUpdate`
  pubblica e che il controller vede crescere sempre, anche fra generazioni;
- `source_revision` (`sourceRevision`) è la **revisione dell'adapter nella
  generazione corrente**: serve soltanto a scartare i duplicati e rifiutare le
  regressioni. Un evento con revisione uguale è un duplicato: nessuna
  transizione e nessun nuovo record nel journal. Minore è `RegressiveRevision`,
  senza modifiche. Maggiore è applicato: `source_revision` prende la revisione
  dell'evento e la revisione Totum avanza di uno.

`source_revision` torna a zero soltanto con la perdita dell'adapter. Un
adapter che riparte ricomincia dalle proprie revisioni — il riferimento riparte
da 1 — e il catalogo non le giudica regressive. `sessionRevision` delle
richieste del runtime resta la revisione dell'adapter e non si confronta con la
revisione Totum.

- Sessione del fornitore sconosciuta o ambigua fra runtime dello stesso
  adapter: errore contestuale, senza dedurre una sessione.

Lo stato `unknown` è dichiarato dall'adapter, con la discovery o con un evento
`updated`, e il catalogo lo conserva come gli altri stati. Il catalogo non lo
deduce mai dagli eventi. È distinto da `offline`: `unknown` dice che l'adapter
non sa in che stato è la sessione, `offline` che il catalogo non la vede più.
Dal M2.3 è anche lo stato in cui il catalogo mette una sessione il cui adapter
è stato perso, come descritto sotto.

Una discovery è uno snapshot riconciliato:

- le sessioni già note mantengono l'identificativo Totum; lo stato dichiarato
  si applica soltanto se `source_revision` è zero, cioè se la generazione
  corrente non ha ancora prodotto eventi per la sessione, così un evento già
  applicato non viene sovrascritto da uno snapshot meno recente. Modo,
  capability efficaci e capability assenti seguono l'ultima discovery che ha
  dichiarato la sessione. Ogni cambio della vista (stato, modo o capability) è
  un cambio della sessione: la revisione Totum avanza di uno, una volta sola per
  discovery, così il controller non riceve due viste diverse con la stessa
  revisione;
- le sessioni note all'adapter ma assenti dallo snapshot passano a `offline`
  con revisione Totum incrementata, salvo quelle già concluse o già offline;
  anche una sessione in stato `unknown` segue questa regola, perché `offline`
  non dipende dallo stato precedente; non viene inventato alcun esito. La
  revisione d'origine non cambia;
- una sessione dichiarata porta anche le sue capacità assenti: l'elenco
  sostituisce quello della discovery precedente e non vi si unisce. Una
  sessione assente dallo snapshot conserva invece le capacità efficaci e le
  capacità assenti dell'ultima discovery che l'ha dichiarata;
- una sessione conclusa conserva il proprio esito anche se una discovery
  successiva non la riporta.

**Una discovery si journala soltanto se cambia il catalogo** (M2.3, AD-030).
Cambia il catalogo tutto ciò che l'evento porterebbe: runtime, progetti,
sessioni nuove, stato, modo, capability efficaci, capability assenti e il
passaggio ad `offline`, oltre all'identità dichiarata dell'adapter. Una
discovery identica alla precedente non produce `RegistryEvent::Discovery`:
`Registry::apply_discovery` restituisce `None`, `AdapterLifecycle::discover`
non scrive nulla e l'hub non pubblica viste. Il daemon residente ripete la
discovery ogni trenta secondi: senza questa regola scriverebbe circa 1,5 KiB a
giro, cioè circa 4 MiB al giorno per adapter. Il replay resta identico, perché
applicare uno snapshot che non ha cambiato nulla non cambiereva nulla.

## Perdita dell'adapter

Quando l'hub perde un adapter — il processo termina, il canale si chiude, un
frame è ostile o un messaggio è inatteso, oppure il catalogo rifiuta un suo
messaggio con `UnknownSession`, `AmbiguousSession` o `RegressiveRevision` —
applica al catalogo l'evento `AdapterLost { adapterInstanceId }`:

- ogni sessione non conclusa dell'istanza che non sia già `unknown` con
  `source_revision` zero passa a `unknown`: la revisione Totum avanza di uno e
  la revisione d'origine torna a zero, così la generazione che riparte ricomincia
  dalle proprie revisioni; modalità, capacità ed esito non cambiano;
- se nessuna sessione cambia, il catalogo non produce l'evento e nulla si
  journala.

La stessa perdita si applica all'avvio del daemon: `Hub::mark_detached_unknown`
journala `AdapterLost` per ogni istanza che ha sessioni non concluse e nessun
adapter pronto a sostenerle, perché lo stato journalato di una vita precedente
non è attuale finché l'adapter non lo ridichiara.

**Ogni passaggio dallo stato `Ready` a uno stato diverso produce la perdita.**
L'hub la applica nel punto in cui vede l'host cambiare stato: nella lettura di
`pump`, durante l'avvio e la discovery, e anche quando è una consegna a
lasciare l'host non pronto — un evento incoerente arrivato mentre l'host
attendeva un'operazione mette fine alla generazione. `Hub::mark_lost(name)`
applica la stessa perdita a un adapter configurato che non è più pronto ed è
idempotente: una perdita già applicata, un adapter ancora pronto o un adapter
che non ha mai completato l'handshake non cambiano nulla e non scrivono. Il
supervisore la chiama ogni volta che conclude che un adapter non è pronto, così
un percorso che lasciasse la perdita indietro la troverebbe applicata dal giro
successivo. Restano fuori, per scelta, `Hub::close` e l'arresto dell'hub
bloccato: lì il catalogo non cambia e all'avvio seguente è
`mark_detached_unknown` a segnare le sessioni scollegate.

Il catalogo vive in memoria e viene ricostruito dal journal: non esistono
scritture del catalogo fuori dai record descritti sotto.

## Journal e replay

Gli eventi di dominio sono `RegistryEvent::Discovery`,
`RegistryEvent::Session` e, dal M2.3, `RegistryEvent::AdapterLost`, con campi in
camelCase (`{"kind":"adapterLost","adapterInstanceId":"…"}`). Il normalizzatore
li avvolge in un documento `{"schemaVersion":1,"event":…}`, rifiuta documenti
oltre 64 KiB, schemi futuri e JSON non valido. Una discovery si journala
soltanto se cambia il catalogo; un evento di sessione solo quando produce una
transizione; la perdita solo quando cambia almeno una sessione. Un journal
scritto quando ogni discovery veniva journalata si rilegge senza migrazione.

Dal N3 ([AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller))
esiste un quarto evento, `RegistryEvent::SessionDeclared`
(`{"kind":"sessionDeclared",…}`): la sessione nata da un avvio dal controller
entra nel catalogo dal descrittore del suo risultato con
`Registry::declare_session`, che la crea — alla revisione zero, con il modo e
lo stato dichiarati dall'adapter e il `projectId` dell'elenco che l'operazione
portava — e con lei, se mancano, il runtime e il progetto, senza toccare le
altre. `runtime` e `project` stanno nell'evento soltanto quando li ha creati,
e il replay li ricrea nello stesso ordine; i due corpi più grandi stanno dietro
un puntatore, come il descrittore del contratto, e sul filo non cambia nulla.
Se una discovery ha già dichiarato la stessa esecuzione, non cambia nulla e non
si scrive, come per una discovery identica. Il progetto creato da un avvio
nasce senza etichetta nel catalogo — quella del telefono viene dall'elenco
locale —, così la discovery che lo ridichiara non cambia nulla. Stesso
documento e stesso schema: nessun `SCHEMA_VERSION` nuovo e un journal scritto
prima si rilegge; un journal con questo evento non si rilegge con un daemon
precedente, come per `AdapterLost`.

La `revision` di `RegistryEvent::Session` resta la revisione dell'adapter: il
journal non cambia forma per gli eventi esistenti e il replay ricalcola entrambi
i contatori. Nessuna migrazione e nessun `SCHEMA_VERSION` nuovo: un journal
scritto prima del M2.3 si rilegge.

Lo snapshot di una sessione porta anche `unavailableCapabilities`. Lo schema
resta 1: i documenti scritti prima di M1 non hanno il campo e il replay li
legge con un elenco vuoto. Un elenco vuoto non viene scritto, quindi una
discovery senza capacità assenti produce lo stesso documento di prima di M1.

Il replay legge dal floor corrente dell'epoch fino all'high-water a pagine di
16 record e applica gli eventi nello stesso ordine, ricostruendo lo stesso
catalogo. Un payload non decodificabile interrompe il replay con un errore: non
viene saltato né reinterpretato.

Limite dichiarato: il replay parte dal floor e D7 non carica gli snapshot di
D4. Se la retention ha rimosso le prime discovery, il solo journal non basta a
ricostruire le mappature rimosse; l'integrazione con gli snapshot resta
aperta.

## Ciclo di vita

`AdapterLifecycle` avvolge un `AdapterHost`:

- `start` e `restart` avviano il processo, completano l'handshake e fissano
  l'identità logica dell'adapter dall'hello;
- `discover` esegue una discovery e riconcilia il catalogo; journala lo
  snapshot soltanto se cambia il catalogo. `DiscoveryOutcome` riporta i
  conteggi e le sessioni dichiarate e dice se l'evento è stato journalato:
  `is_journaled()` è vero e `journal_sequence` porta la posizione del record
  soltanto quando qualcosa è stato scritto;
- `pump_event` consegna il prossimo evento al catalogo e lo journala solo se
  applicato; uno scadere del timeout significa `None`, non un errore;
- `check_health` invia un ping e restituisce l'ultimo stato di salute ricevuto,
  se l'adapter ne ha inviato uno;
- `attach` inoltra all'host il riferimento della sessione, che deve comparire
  nella discovery; `stop` chiude il processo in modo cooperativo;
- `generation` è la generazione dell'host, che avanza a ogni avvio anche
  fallito.

Il coordinatore non invia operazioni, non applica policy, non conosce grant e
non registra l'esito di un comando. Non conosce nemmeno la perdita
dell'adapter: quando un'operazione fallisce è l'hub a fermare il processo e a
journalare `AdapterLost`.

## Limiti

- L'host e il riferimento restano attrezzatura di prova: il daemon residente
  avvia gli adapter che `totum agents` ha elencato in `adapters.json` — il
  riferimento, dal M7.1 (AD-035) l'adapter di prodotto `claude-code` e da AD-049
  l'adapter di prodotto `zcode`, con gli argomenti della voce — e nessun adapter
  di prodotto è pubblico.
- Il catalogo è in memoria; la persistenza è il journal e il replay dal floor.
- Lo stato `offline` è una riconciliazione, non una prova che l'esecuzione sia
  terminata.
- Lo stato `unknown` dopo una perdita dice soltanto che l'adapter non sostiene
  più la sessione: il catalogo non sa se l'esecuzione sia terminata, e le
  capability efficaci restano quelle dell'ultimo stato noto.
- Dopo un arresto del daemon con adapter ancora in esecuzione, le sessioni non
  concluse passano a `unknown` al riavvio e tornano allo stato dichiarato solo
  con la discovery dell'adapter che riparte.
- Il processo adapter non è una sandbox dello stesso account; valgono i limiti
  di [adapter-host.md](adapter-host.md).
- La prova di ciclo di vita con journal viene saltata quando il processo è
  elevato, perché la radice di stato verrebbe rifiutata: il runner Windows
  della matrice Rust è elevato, quindi lì restano valide le prove separate di
  journal e host, mentre la prova completa gira su macOS e Linux.

## Prove

- `crates/totum-daemon/src/registry.rs`: 14 prove di unità su esecuzioni
  distinte, duplicati, revisioni regressive, istanze distinte, intersezione
  delle capacità, sessione assente, capacità conservate da una sessione passata
  a `offline` e replay; dal M2.3 la perdita che tocca solo le sessioni non
  concluse dell'istanza, il replay della perdita, lo stato dichiarato che si
  applica solo prima del primo evento della generazione e la sessione conclusa
  che la perdita non cambia; dalla seconda tornata la discovery che produce un
  evento per ogni aspetto che cambia il catalogo e per nessuno di quelli che
  non lo cambiano, con il replay degli eventi prodotti, e lo snapshot superato
  da un evento della generazione che non è un cambio.
- `crates/totum-daemon/src/event_normalizer.rs`: 8 prove su round trip,
  dominio del documento, documento senza dominio, schema futuro, dimensione,
  replay, elenco vuoto assente dal documento e perdita dell'adapter nello
  stesso documento del dominio.
- `crates/totum-daemon/tests/m1_registry.rs`: 7 prove di M1 su stato `unknown`
  e capacità assenti nel catalogo, nel documento del journal e nel replay,
  evento che porta a `unknown`, sessione `unknown` che passa a `offline`,
  sostituzione dell'elenco con una discovery successiva e documento scritto
  prima di M1 che si rilegge. Il formato wire è fissato dalle 17 prove di
  `crates/totum-contract/tests/m1_acceptance.rs`.
- `crates/totum-daemon/tests/registry_journal.rs`: riapertura del journal e
  catalogo ricostruito; payload estraneo.
- `crates/totum-reference-adapter/tests/lifecycle.rs`: discovery, evento,
  riavvio con identificativi stabili e replay con il riferimento sintetico;
  dal M2.3 la discovery identica che segue il riavvio non si journala.
- Dal M2.3, `crates/totum-reference-adapter/tests/m2_3_hub.rs` (9 prove di
  accettazione) copre sull'hub in libreria l'attesa crescente, la perdita con
  stato `unknown` e revisione nuova, la vista `unknown` nello stream, il
  riavvio con gli stessi identificativi e senza regressioni, le sessioni
  scollegate dopo la riapertura, la perdita riletta dal replay, l'host senza
  quarantena e la discovery identica che non fa crescere il journal;
  `m2_3_hub_rules.rs` (3 prove dell'implementatore, seconda tornata) copre una
  consegna che lascia l'adapter non pronto e applica la perdita nello stesso
  punto, `Hub::mark_lost` idempotente su una perdita già applicata, su un
  adapter mai avviato e su uno pronto, e il ciclo di vita che journala la
  discovery soltanto quando il catalogo cambia; `m2_3_supervisor.rs` (4 prove
  dell'implementatore) copre il supervisore con un istante iniettato: primo
  tentativo dovuto subito e raddoppio dell'attesa a ogni fallimento, perdita e
  riavvio con revisione Totum crescente fino all'azzeramento dopo la
  stabilità, la perdita osservata dal supervisore che arriva al catalogo una
  sola volta con la discovery periodica che non scrive nulla, e una scrittura
  rifiutata dal journal che blocca il supervisore, ferma l'adapter e pubblica
  `faulted`.
