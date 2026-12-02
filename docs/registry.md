# Catalogo, eventi e ciclo di vita degli adapter (D7)

D7 collega l'host degli adapter di D6 a un catalogo con revisioni e al journal
D4. Sono moduli di libreria del crate `totum-daemon`:

- `totum_daemon::registry` — catalogo di adapter, runtime, progetti e sessioni,
  capacità efficaci e riconciliazione della discovery;
- `totum_daemon::event_normalizer` — documenti versionati degli eventi nel
  journal e replay;
- `totum_daemon::lifecycle` — il coordinatore fra host, catalogo e journal.

Nessuno dei tre è collegato al percorso di avvio del binario residente, non
esiste un comando che li esponga e il daemon continua a non avviare adapter.
L'unica istanza usata dalle prove è `totum-reference-adapter`.

## Modello

| Livello | Chiave | Contenuto |
| --- | --- | --- |
| Adapter | `adapterInstanceId` dell'hello | prodotto, superficie tecnica, versione, capacità dichiarate |
| Runtime | adapter + `runtimeId` | stato, versione, capacità del runtime (o quelle dell'adapter se assenti) |
| Progetto | adapter + `projectId` | etichetta facoltativa |
| Sessione | adapter + runtime + `sessionId` + `executionId` | stato, modalità, conversazione, esecuzione, revisione, capacità efficaci |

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

## Revisioni e riconciliazione

Ogni evento di sessione porta una revisione. La prima sessione creata da una
discovery ha revisione 0.

- Revisione uguale a quella corrente: duplicato, nessuna transizione e nessun
  nuovo record nel journal.
- Revisione inferiore: `RegressiveRevision`, senza modifiche.
- Sessione del fornitore sconosciuta o ambigua fra runtime dello stesso
  adapter: errore contestuale, senza dedurre una sessione.

Una discovery è uno snapshot riconciliato:

- le sessioni già note mantengono l'identificativo Totum e la revisione; lo
  stato viene preso dalla discovery solo alla revisione 0, così un evento già
  applicato non viene sovrascritto da uno snapshot meno recente;
- le sessioni note all'adapter ma assenti dallo snapshot passano a `offline`
  con revisione incrementata, salvo quelle già concluse o già offline; non
  viene inventato alcun esito;
- una sessione conclusa conserva il proprio esito anche se una discovery
  successiva non la riporta.

Il catalogo vive in memoria e viene ricostruito dal journal: non esistono
scritture del catalogo fuori dai record descritti sotto.

## Journal e replay

Gli eventi di dominio sono `RegistryEvent::Discovery` e
`RegistryEvent::Session`, con campi in camelCase. Il normalizzatore li avvolge
in un documento `{"schemaVersion":1,"event":…}`, rifiuta documenti oltre
64 KiB, schemi futuri e JSON non valido. La discovery viene journalata sempre;
un evento di sessione solo quando produce una transizione.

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
- `discover` esegue una discovery, riconcilia il catalogo e journala lo
  snapshot, restituendo i conteggi e la posizione del record;
- `pump_event` consegna il prossimo evento al catalogo e lo journala solo se
  applicato; uno scadere del timeout significa `None`, non un errore;
- `check_health` invia un ping e restituisce l'ultimo stato di salute ricevuto,
  se l'adapter ne ha inviato uno;
- `attach` inoltra all'host il riferimento della sessione, che deve comparire
  nella discovery; `stop` chiude il processo in modo cooperativo.

Il coordinatore non invia operazioni, non applica policy, non conosce grant e
non registra l'esito di un comando.

## Limiti

- L'host e il riferimento restano attrezzatura di prova: il daemon residente
  non li avvia e non esiste un comando per abilitarli.
- Il catalogo è in memoria; la persistenza è il journal e il replay dal floor.
- Lo stato `offline` è una riconciliazione, non una prova che l'esecuzione sia
  terminata.
- Il coordinatore non copre ancora la ripresa dopo un arresto del daemon con
  adapter ancora in esecuzione: quella riconciliazione richiede il percorso
  operativo e resta aperta.
- Il processo adapter non è una sandbox dello stesso account; valgono i limiti
  di [adapter-host.md](adapter-host.md).
- La prova di ciclo di vita con journal viene saltata quando il processo è
  elevato, perché la radice di stato verrebbe rifiutata: il runner Windows
  della matrice Rust è elevato, quindi lì restano valide le prove separate di
  journal e host, mentre la prova completa gira su macOS e Linux.

## Prove

- `crates/totum-daemon/src/registry.rs`: 7 prove di unità su esecuzioni
  distinte, duplicati, revisioni regressive, istanze distinte, intersezione
  delle capacità, sessione assente e replay.
- `crates/totum-daemon/src/event_normalizer.rs`: 4 prove su round trip, schema
  futuro, dimensione e replay.
- `crates/totum-daemon/tests/registry_journal.rs`: riapertura del journal e
  catalogo ricostruito; payload estraneo.
- `crates/totum-reference-adapter/tests/lifecycle.rs`: discovery, evento,
  riavvio con identificativi stabili e replay con il riferimento sintetico.
