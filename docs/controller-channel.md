# Canale del controller: trasporto, ascolto, riconoscimento, primo collegamento, superficie B e processo residente (D13 P1–P5)

**Ambito: D13 passi P1–P5 e probe Rust di prova, 11–14 dicembre 2026 (AD-041,
AD-042, AD-043, AD-044, AD-045 e AD-048).** Descrive il trasporto cifrato e la sua configurazione come
libreria del crate `totum-daemon`, il comando `totum channel` e, da P5, il
listener collegato al binario residente. P1–P4 usano il server in memoria e
socket locali per le prove; P5 legge `channel.json` all'avvio, apre l'ascolto
prima della prontezza e serve la superficie B dal processo. P2 aggiunge il
riconoscimento del controller dal registro dopo l'handshake, il rifiuto
esplicito di un controller revocato e le migrazioni degli schemi del pairing e
del registro. P3 aggiunge la prima consegna: la credenziale del relay è
persistita prima dell'invio, `welcome`/`welcomeAck` registrano il primo contatto
e chiudono il record di pairing. La cerimonia di pairing sul canale arriva con
un passo successivo.

## Configurazione dell'ascolto

`channel.json` è un documento schema 1 con i soli campi `schemaVersion`,
`enabled` e `port`:

```json
{"schemaVersion":1,"enabled":true,"port":7777}
```

- L'assenza del documento significa ascolto spento e non è un errore; un
  documento presente ma inutilizzabile è un rifiuto. La configurazione non
  viene mai riparata né interpretata con valori predefiniti.
- Lo schema futuro è riconosciuto e rifiutato; campi sconosciuti, duplicati,
  tipi errati, documenti troncati e file oltre 64 KiB sono rifiuti.
- La porta è nell'intervallo 1024–65535. Lo zero sceglierebbe una porta
  effimera diversa a ogni avvio e le porte privilegiate richiederebbero
  l'elevazione che il prodotto non usa.
- La lettura usa le primitive verificate di `platform`: niente collegamenti,
  niente file di altri tipi, protezione dell'oggetto verificata.
- La scrittura è riservata al lock esclusivo, quindi al daemon fermo: temporaneo
  `.channel.<pid>.<contatore>.tmp` a 0600, sincronizzazione del file,
  sostituzione atomica e sincronizzazione della voce di directory, con la
  distinzione consueta fra `Committed` e `CommittedNotDurable`.
- La configurazione vale dal prossimo avvio del daemon: in P1 nessun processo la
  legge per aprire un listener.

`totum channel [status]` è in sola lettura e non crea la radice;
`totum channel enable --confirm [--port <n>]` e `totum channel disable`
richiedono il lock esclusivo e quindi un daemon fermo. L'accensione richiede
`--confirm` perché espone l'ascolto sulla rete locale; senza `--port` la porta
corrente resta e, se il documento è assente, vale 7777. I dettagli della CLI
sono in [cli.md](cli.md).

## Certificato dell'hub

`hub.crt` è il certificato autofirmato P-256 dell'hub, persistito in DER nella
radice verificata. Non è uno stato dell'identità ma un artefatto derivato dalla
chiave di `keys.json`:

- lo scalare della chiave dell'hub si converte in una chiave PKCS#8 in memoria
  (`Zeroizing`, mai scritta su disco) e il certificato si genera con `rcgen`:
  CN `Totum Hub`, `BasicConstraints` NoCa, Key Usage `digitalSignature`,
  Extended Key Usage `serverAuth`, nessun Subject Alternative Name, validità
  2026-01-01 – 2056-01-01 e un numero di serie derivato da `SHA-256` della
  chiave pubblica;
- il certificato si genera **una sola volta**: la firma ECDSA non è
  deterministica, quindi rigenerarlo cambierebbe l'impronta che il client
  fissa al primo collegamento;
- un file presente viene riusato se e soltanto se lo SPKI compresso coincide
  con la chiave pubblica dell'hub ricavata da `keys.json`. Un file corrotto,
  non DER, non P-256 o di un'altra chiave viene **sostituito** in modo atomico:
  è un artefatto derivato e l'azzeramento dell'identità (D11) cambia la chiave,
  quindi il certificato deve seguire la chiave senza richiedere un comando;
- la sostituzione riusa il percorso dei documenti amministrati: temporaneo
  0600, sincronizzazione, sostituzione atomica e sincronizzazione di directory
  al meglio delle possibilità.

Il client fissa l'impronta `SHA-256` del DER. L'impronta non è un segreto e non
è una prova di possesso: la prova è l'autenticazione mutua del passo successivo.

## Trasporto TLS 1.3

Il server parla soltanto TLS 1.3 con autenticazione mutua e senza stato di
sessione:

- nessun biglietto di ripresa (`send_tls13_tickets = 0`) e nessun early data:
  ogni connessione autentica il controller da capo;
- una negoziazione TLS 1.2, o un tentativo di ricaduta, viene rifiutata come
  `PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported`;
- il certificato del controller non è verificato per catena: è autofirmato e
  ogni certificato P-256 ben formato supera il verificatore di trasporto. Il
  possesso della chiave privata è dimostrato dal `CertificateVerify`, mentre il
  confronto con l'identità del controller avviene **dopo** l'handshake, contro
  il registro (vedi la sezione successiva);
- la chiave del certificato presentato deve essere una P-256: l'algoritmo
  `id-ecPublicKey` e la curva `prime256v1` sono verificati prima del punto;
- la firma del `CertificateVerify` è comunque verificata con gli algoritmi del
  provider `ring`, quindi la chiave presentata deve possedere la controparte
  privata;
- prima dell'autenticazione non esiste alcun byte applicativo. Un client che
  invia testo, una richiesta HTTP o un hostname che punta alla rete locale non
  riceve alcuna risposta applicativa; al più il trasporto risponde con un
  avviso TLS (`alert`), che non trasporta dati dell'applicazione.

La configurazione del server è costruita una volta e condivisa fra le
connessioni; il verificatore si descrive senza materiale nei rapporti di debug.

## Riconoscimento e rifiuto

P2 collega l'identità del controller alla connessione senza cambiare il
trasporto:

- il server usa `AnyP256ClientVerifier`: l'handshake esige e valida un
  certificato client P-256, ma non conosce ancora il registro;
- dopo l'handshake, `Session::peer_spki()` restituisce lo SPKI compresso di
  33 byte del peer e `channel::access::recognize` lo cerca nel registro con
  `Registry::by_public_key`, quindi per esadecimale minuscolo della chiave;
- `Recognition::Active` è l'unico esito che apre una sessione applicativa;
- `Recognition::Revoked`, e qualunque altro stato diverso da `active`, riceve
  un solo documento, `{"schemaVersion":1,"type":"appError","code":"revoked"}`,
  nel framing condiviso a 4 byte big-endian, e la connessione si chiude senza
  altri contenuti;
- una chiave sconosciuta, un certificato assente o uno SPKI non P-256 portano
  alla chiusura in silenzio: nessun oracolo distingue una chiave mai registrata
  da una revocata, che invece riceve il codice.

`appError` è un documento locale al canale: la superficie B non ha un messaggio
d'errore e `MessageType::Error` appartiene alla superficie degli adapter. Il
rifiuto non è una risposta della superficie B e non introduce versioni future
del contratto; il client sa che un `appError` chiude la sessione.

Un'associazione creata da D12 è priva di chiave pubblica e quindi non può
autenticarsi: la connessione è chiusa in silenzio e serve un nuovo pairing, che
crea una voce nuova con la chiave. La voce originaria resta nel registro come
non autenticabile finché l'amministrazione locale non la revoca. Allo stesso
modo, una chiave presentata che il registro non contiene è indistinguibile da
un'associazione mai esistita.

## Prima consegna (P3)

Quando la sessione autenticata appartiene a una voce `active` senza
`firstContact`, l'hub esegue la prima consegna in `channel::contact`:

1. `prepare` cerca lo SPKI nel registro. Una voce non `active` produce
   `Lookup::Revoked` (solo `appError revoked`, poi chiusura); una chiave
   sconosciuta produce `Lookup::Unknown` (chiusura in silenzio). Per una voce
   attiva genera, se manca, una credenziale di 32 byte casuali (64 esadecimali
   minuscoli) e la **persiste nel registro prima di restituire alcunché**;
   `DeliveryPreparation` riporta credenziale, revisione dei grant, grant
   correnti e `firstDelivery` (vero quando `firstContact` è assente).
2. `send_welcome` invia il frame `welcome` con schema 1,

   ```json
   {"schemaVersion":1,"type":"welcome","grantRevision":4,"grants":{...},"relayCredential":"…","firstDelivery":true}
   ```

   `grants` sono i grant correnti della voce; dal N2 (AD-059) portano
   `actions` soltanto per il controller che ha ricevuto un'azione, così i byte
   di un `welcome` a un controller senza azioni restano quelli di D13 P3.

3. il client risponde `{"schemaVersion":1,"type":"welcomeAck"}`; schema e tipo
   sono controllati, campi sconosciuti e tipi diversi sono rifiuti;
4. `accept` scrive `firstContact` (istante in millisecondi, prima scrittura
   vince) e, quando il record di pairing è ancora `confirmed` e appartiene a
   questo controller per identificativo e chiave pubblica, lo porta a `closed`.
   Un record assente, di un altro controller o non confermato resta intatto;
5. solo dopo la persistenza l'hub invia `{"schemaVersion":1,"type":"ackOk"}`.

I tre documenti sono locali al canale, come `appError`: non appartengono alla
superficie B e usano il framing condiviso a quattro byte big-endian con il
limite di 64 KiB. La credenziale e il primo contatto **non** sono grant: non
avanzano la revisione, non pubblicano eventi nel journal e non hanno un comando
amministrativo; le scritture sono riservate al canale.

Guasti e riprese (`G2`–`G4`):

- **G2 — arresto prima della persistenza**: nessun byte lascia l'hub; al
  tentativo successivo la credenziale manca ancora e viene generata una nuova
  (la prova rende la radice non scrivibile, `prepare` fallisce senza modificare
  il registro e il tentativo riuscito è coerente);
- **G3 — arresto dopo la persistenza e prima dell'invio**: la credenziale è già
  nel registro e la riconnessione consegna lo stesso valore;
- **G4 — arresto dopo l'invio e prima del riscontro**: la consegna si ripete
  identica, con `firstDelivery: true` finché `firstContact` è assente; un
  `welcomeAck` ripetuto dopo la registrazione è accolto e risponde `ackOk`
  senza riscrivere né `firstContact` né il record di pairing, e `welcome`
  porta `firstDelivery: false` con la stessa credenziale.

La preparazione è serializzata nel processo: due prime connessioni simultanee
condividono una sola credenziale e una sola scrittura del registro. Ogni punto
di commit è una scrittura atomica (`.admin.<pid>.<n>.tmp` a 0600, sostituzione
e sincronizzazione della directory) eseguita sotto lo stesso lock della radice
delle altre modifiche amministrative.

Revoca: se la voce è revocata fra handshake e consegna, o fra `welcome` e
`welcomeAck`, l'hub risponde soltanto `appError revoked` e non consegna né
persiste nulla; lo stesso vale per un riscontro ripetuto dopo la revoca.

Redazione (`N20`): nessun documento porta chiavi, impronte o percorsi; la
forma `Debug` di `Prepared` redige la credenziale. La credenziale attraversa
solo il frame `welcome`, che viaggia cifrato: una prova registra tutti i byte
del dialogo (handshake compreso) e verifica che la credenziale non compaia mai
in chiaro, né nella forma esadecimale né nei marcatori `welcome`/`welcomeAck`.

## Superficie B sul canale (P4)

Dopo la prima consegna la stessa sessione TLS parla la superficie B di M3 a
nome del controller reale. Il modulo `channel::surface` ha due lati:

- **il thread della connessione** (`serve_connection`) possiede la
  `Session` TLS e non tocca mai l'hub. Alterna letture con scadenza di 100 ms e
  scritture delle consegne, tiene un lettore incrementale (una lettura scaduta
  non consuma il frame successivo) e parla con l'hub soltanto per canali: la
  richiesta di attacco con identità e grant, gli `streamOpen`, i comandi, le
  consultazioni e i cambi di grant del registro. Il primo frame deve essere
  `streamOpen`; poi valgono le regole della conversazione di M3 (un solo stream
  aperto, comandi e consultazioni soltanto su uno stream aperto,
  `resyncRequired` non correlato a una chiusura). Un messaggio fuori dalla
  conversazione chiude la connessione senza byte applicativi; un frame iniziato
  che non si completa entro la scadenza di scambio è un errore. Una chiusura
  del peer senza `close_notify` — un processo terminato o uno stream
  rilasciato — è una connessione chiusa, non un guasto: nessun frame parziale è
  stato consegnato.
- **il broker** (`Broker`) vive sul thread dell'hub, come il servizio di M3
  (AD-029), e tiene un `controller::Service` per connessione. All'attacco
  registra o aggiorna i grant del controller nel nucleo con
  `Hub::sync_controller`; ogni giro serve le richieste in coda e fa girare gli
  stream. L'hub resta il solo proprietario di journal e stream: il modulo non
  introduce un secondo percorso di scrittura.

Dal N3 ([AD-059](decisions.md#ad-059--avvio-di-una-sessione-dal-controller)) il
canale accetta anche `startSession` e `listProjects`, soltanto a stream aperto
e con le regole della conversazione di M3: l'avvio di una sessione ha come
ricevuta `dispatched` oppure `rejected`, la vista della sessione nata arriva
dal vivo come `sessionUpdate` a revisione zero — col `projectId` scelto e in
modalità `managed` — e `commandLookup`, anche dopo una riconnessione, ritrova
la ricevuta finale con il `sessionId`; `listProjects` riceve un `projectList`
correlato con identificativi ed etichette, mai percorsi, vuoto per chi non ha
l'azione. Una ricevuta di rifiuto dell'autorizzazione — `permissionDenied` con
dettaglio `projectNotGranted`, `actionNotGranted`, `classAboveGrant` o
`suspended` — non chiude la connessione; un `startSession` o un `listProjects`
prima dello `streamOpen` la chiudono senza risposta. Tre prove in
`src/channel/tests.rs` lo coprono con TLS reale e un adapter di prova.

Riconoscimento e ricontrollo sono **letture** del registro
(`administration::load_registry`): non occupano lo slot
dell'amministrazione, che è singolo per radice, così più connessioni
simultanee possono identificarsi e ricontrollarsi senza contendersi la
risorsa. Ogni secondo il thread della connessione rilegge la voce: se è
revocata l'hub scrive soltanto `appError revoked` e chiude (`Outcome::Revoked`),
se è sparita chiude in silenzio (`Outcome::Closed`), se i grant sono cambiati
li invia al broker (`Request::Grants`). Il broker li applica con
`Hub::sync_controller`: come in D9, una riduzione chiude gli stream con
`GrantsChanged` e al client arriva `resyncRequired` con `grantsChanged`, senza
chiudere la connessione, che resta aperta per un nuovo snapshot. Dopo la
riduzione le destinazioni rimosse non producono consegne e un comando verso la
sessione senza grant è respinto con la ricevuta
`permissionDenied`/`sessionNotGranted`, senza eseguire nulla. Un registro
momentaneamente illeggibile non decide nulla e si riprova al controllo
successivo.

Le decisioni seguono il percorso dell'host di D6–D8 con l'autorizzazione di
M3: la richiesta alzata dall'adapter (`requestRaised`) entra nel catalogo,
diventa visibile allo stream del controller come `requestUpdate` e la prima
decisione valida vince; la seconda riceve `alreadyResolved`. La classe
effettiva è il più alto fra la classe riportata, quella dell'azione e il
minimo di policy (predefinito `high`), una classe assente vale `high` con base
`absent` e una decisione di classe alta senza conferma esplicita è respinta
con `confirmationRequired` riprovabile.

Il listener ammette al più otto connessioni autenticate simultanee; il broker
le serve in sequenza sul thread dell'hub e ogni connessione ha la propria coda
in uscita da `OUTBOUND_CAPACITY` (256) frame. Se il broker chiude la coda, la
connessione termina senza risposta. Nel processo residente (P5) il canale verso
il broker ha capacità `REQUEST_BATCH` (64) frame e le richieste della superficie
condividono il `Requests` del thread dell'hub con l'endpoint locale del
controller.

## Ascolto nel processo residente (P5)

`resident::start`, prima del journal e dell'hub, legge `channel.json` con
`channel::load`:

- se il documento manca, il processo resta quello di M2.3, nessun certificato
  viene creato e la prontezza dichiara «nessun listener di rete»;
- se è acceso, carica o crea il certificato con `channel::cert::load_or_create`
  (0600), costruisce il trasporto con `AnyP256ClientVerifier` e apre
  `channel::Server` sulla porta configurata con i limiti predefiniti. Una porta
  occupata, un certificato non scrivibile o un errore di bind sono un avvio non
  riuscito (uscita 1) e nessuna prontezza segue. Il certificato è preparato
  prima del bind e dell'hub e resta persistito anche se un passo successivo
  dell'avvio fallisce: è idempotente e viene riusato se lo SPKI coincide.

La coda verso la superficie ha capacità `REQUEST_BATCH` (64) e il `Requests`
del thread dell'hub serve due sorgenti: l'endpoint locale del controller e la
superficie B. `wait_for_first` attende la prima richiesta del primo canale
aperto — l'endpoint locale ha la precedenza — e ogni giro svuota comunque
entrambe le code fino al lotto, così una richiesta della superficie non resta in
coda fino alla scadenza dell'attesa locale. Le due code si svuotano in
sequenza, prima l'endpoint locale: un endpoint che producesse senza pause
almeno un lotto di richieste per giro terrebbe la superficie fuori dal giro.
Oggi l'endpoint è il solo controller `local-test` di sviluppo; quando un
controller reale e un endpoint locale saranno attivi insieme, l'ordine andrà
rivisto per sorgente.

La `Session` TLS non dipende più dal `Server`: `accept_raw` separa
l'accettazione TCP dall'handshake, `Accepted::handshake` completa il TLS con la
scadenza di cinque secondi e restituisce una sessione spostabile su un altro
thread. Il thread `totum-channel` accetta in un ciclo; ogni connessione ammessa
ottiene un thread `totum-channel-conn` che completa l'handshake, esegue
`contact::run` e, soltanto su `Delivered`, `surface::serve_connection`. Una
connessione rifiutata dai limiti è saltata, un errore di `accept` riprende dopo
un secondo senza fermare il listener e un handshake fallito chiude la sola
connessione.

La riga di prontezza è l'ultimo passo dell'avvio e nomina la porta effettiva
del canale quando è acceso:

```
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo ... (al massimo 8 connessioni contemporanee); canale del controller in ascolto sulla porta 7777
```

Senza canale la stessa riga dice «nessun listener di rete». `Resident` espone
`channel_port()` e `is_serving_channel()` per le prove e il riepilogo; il
listener non è esposto all'amministrazione.

## Migrazioni degli schemi

P2 scrive in avanti soltanto:

- `pairing.json` passa allo schema 2: il blocco `controller` porta anche
  `publicKey` (33 byte compressi in 66 esadecimali minuscoli) e lo stato
  terminale `closed`; un documento schema 1 resta leggibile ma non viene
  riscritto finché una nuova cerimonia non lo sostituisce;
- `controllers.json` passa allo schema 3: `publicKey` obbligatoria per le voci
  create dal pairing, `firstContact` e `relayCredential` presenti ma assenti
  fino al primo collegamento; `local-test` non può portare i campi del canale;
- all'avvio il daemon riscrive `controllers.json` dalla versione 2 alla 3 sotto
  lo stesso lock, prima della configurazione e del journal
  (`administration::upgrade_registry`); un documento della versione iniziale o
  di una versione futura resta intatto;
- nessun comando amministrativo anticipa la migrazione: un'operazione rifiutata
  non riscrive nulla, e una scrittura riuscita produce già lo schema corrente.

## Listener e limiti

`Server::bind` apre l'ascolto su tutte le interfacce, preferendo un socket IPv6
con `IPV6_V6ONLY=0` impostato esplicitamente prima del bind, che accetta anche
IPv4 mappato, e ripiegando su `0.0.0.0` se IPv6 non è disponibile. Il valore
esplicito è necessario: su Windows il socket IPv6 è solo-IPv6 per impostazione
predefinita e senza di esso i client IPv4 non raggiungerebbero il daemon. Una
porta occupata è un errore esplicito all'avvio: la collisione si verifica, non
si nasconde. I limiti del modello si applicano prima e durante l'handshake:

| Limite | Valore |
| --- | --- |
| Handshake TLS simultanei | 4 |
| Connessioni ammesse prima dell'autenticazione | 16 |
| Connessioni autenticate simultanee | 8 |
| Tempo massimo della fase non autenticata | 5 secondi |
| Handshake per indirizzo sorgente | 30 al minuto, raffica 10 |

Oltre i limiti la connessione si chiude in silenzio, senza risposta
applicativa. Il secchiello per indirizzo è disattivabile soltanto nelle prove
locali, dove tutti i client condividono il loopback; il backend usato dal
binario non ha opzioni, variabili o bypass. La tabella dei secchielli è limitata
a 1024 indirizzi: prima di rifiutare una sorgente nuova vengono scartati i
secchielli già ricaricati alla raffica piena, che equivalgono a uno nuovo, e se
la tabella resta piena la sorgente nuova è rifiutata.

`Server::accept` restituisce `Ok(None)` per una connessione rifiutata dai limiti
o dall'handshake e una `Session` soltanto per una connessione autenticata. La
sessione implementa `Read` e `Write`, espone l'indirizzo del peer e trattiene il
conteggio delle connessioni fino alla chiusura; non espone la configurazione TLS
e non può parlare altro che il flusso applicativo del passo P4.

## API della libreria

- `channel::load(&VerifiedRoot)` e `channel::load_shared(&SharedRoot)` leggono
  la configurazione; `channel::save(&SharedRoot, &Settings)` la sostituisce;
  `Settings::new(enabled, port)` è l'unico costruttore e convalida la porta;
  `Commit::durable()` riporta se la voce di directory è stata sincronizzata.
- `channel::cert::load_or_create(&VerifiedRoot)` restituisce l'`HubCertificate`
  riusato o appena generato; `der()` e `sha256()` sono l'oggetto e l'impronta da
  fissare, `key_pkcs8()` resta interno al crate.
- `channel::tls::PinnedClientVerifier::new(spki)` fissa una sola chiave,
  utile alle prove; `channel::tls::AnyP256ClientVerifier` accetta ogni
  certificato client P-256 e lascia il riconoscimento al registro.
  `channel::tls::server_config(&HubCertificate, verifier)` costruisce il
  trasporto.
- `channel::server::{Server, Limits, Session}` gestiscono ascolto, limiti e
  connessioni; `accept_raw` e `Accepted::handshake` separano l'accettazione TCP
  dall'handshake, `Session::peer_spki()` espone lo SPKI compresso del peer
  autenticato e `set_read_timeout`/`set_write_timeout` governano le scadenze
  dopo l'autenticazione. Dal D15 ([AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15))
  `Server::set_nonblocking` pone il listener in modalità non bloccante, così il
  thread `totum-channel` del residente esce dal ciclo sulla richiesta di
  arresto ordinato invece di restare dentro `accept`; le connessioni accettate
  sono sempre riportate allo stato bloccante e con l'arresto il listener si
  chiude.
- `channel::access::{recognize, refuse}` confrontano lo SPKI con il registro e
  scrivono il rifiuto; `Recognition` distingue `Active`, `Revoked` e
  `Unknown`; `refusal_document(code)` produce gli stessi byte senza canale,
  per i test.
- `channel::contact::{prepare, accept}` eseguono i due passi della prima
  consegna e restituiscono `Lookup` e `Acceptance`; `welcome_document`,
  `ack_ok_document`, `send_welcome`, `read_welcome_ack` e `send_ack_ok` sono i
  documenti e le cornici usati dalle prove; `run(&SharedRoot, &mut Session<'_>,
  now_ms)` compone i passi e restituisce `Outcome` con `Delivered`,
  `Refused` o `Silent`; `Prepared` espone la credenziale solo dai propri
  getter e la redige in `Debug`.
- `channel::surface::{Broker, serve_connection, Request, Sink, Outcome,
  Connection}` compongono la superficie B sul canale: `serve_connection`
  serve una sessione autenticata e già consegnata su un thread, `Broker::serve`
  e `Broker::poll` girano sul thread dell'hub con le richieste ricevute dal
  `Sink`; una connessione reale `Connection` identifica i due lati anche con
  più client contemporanei.
- `administration::upgrade_registry(&SharedRoot)` applica la migrazione del
  registro e riporta `RegistryUpgrade { migrated, durability }`.

## Prove

Le prove di libreria di P1 e P2 sono 24 (21 in
`crates/totum-daemon/src/channel/tests.rs`, due in `access.rs` e una in
`server.rs` per il tetto dei secchielli): documento
canonico e rifiuti
rigorosi per schema futuro, campi sconosciuti, duplicati, porte fuori intervallo
e documenti oltre il limite; assenza del documento; round-trip sotto il lock,
con la durabilità attesa per piattaforma (su Windows il commit riesce ma la
voce di directory non è sincronizzabile); certificato persistito e riusato
identico; Key Usage, Extended Key Usage e CN;
sostituzione di un certificato corrotto e di uno di un'altra chiave; handshake
in memoria accettato con il controller fissato; rifiuto per chiave diversa,
certificato assente e certificato dell'hub alterato; testo in chiaro e HTTP
senza risposta applicativa (TB-09); client valido servito; raffica di
connessioni non valide seguita da un client valido servito (TB-16); secchiello
che rifiuta l'eccesso; SPKI non P-256 rifiutato; biglietti di ripresa
disattivati.

Le prove di P2 in `tests.rs` coprono: una chiave del controller sostituita in
registro (TB-02, N8) — l'handshake riesce perché il certificato è valido, ma
il riconoscimento è `Unknown` e non esiste alcuna sessione né byte applicativo;
un controller revocato (TB-03) riceve soltanto l'`appError` `revoked`, nel
framing corretto, con i soli campi `schemaVersion`, `type` e `code`, e poi la
chiusura; un handshake e un frame applicativo registrati da una sessione
ricostruiti su un server nuovo (TB-04) non producono alcuna sessione con
l'attaccante — il volo TLS registrato non si decifra contro il nuovo
`ServerHello` e il testo cifrato applicativo non supera l'AEAD della seconda
sessione. Le due prove di `access.rs` verificano il riconoscimento per stato e
la forma esatta del documento di rifiuto.

La migrazione del registro è provata in `crates/totum-daemon/tests/d13_registry.rs`
(2): un registro schema 2 con una voce senza chiave viene riscritto una sola
volta nella versione corrente — lo schema 3 di D13 P2, oggi lo schema 4 di N2 —,
con contenuti conservati e seconda chiamata identica; il contenitore iniziale e
uno schema futuro restano invariati.

Le prove di P3 in `tests.rs` (10, una sola su Unix) e in `contact.rs` (4)
coprono: credenziale persistita prima di `welcome`; G2 — radice non scrivibile
che fa fallire la preparazione senza toccare il registro e tentativo successivo
coerente; G3 —
riavvio che riusa la stessa credenziale; G4 — riconnessione prima del riscontro
che ripete la stessa consegna, riscontro ripetuto accolto senza riscritture,
primo contatto mai sovrascritto; record di pairing chiuso solo per il proprio
controller; due prime connessioni simultanee con una sola credenziale; revoca
prima e dopo `welcome` che rifiuta senza contenuti; consegna TLS con la
credenziale assente dai byte registrati (N20). Le quattro prove di
`contact.rs` verificano il documento `welcome` canonico, `ackOk` canonico, il
rifiuto di riscontri con schema o tipo errati e la redazione in `Debug`.

Le prove di P4 in `tests.rs` (9) usano TLS reale, un adapter di prova senza
processo e un hub aperto sul journal temporaneo; il thread principale serve il
broker mentre i client girano in parallelo:

- snapshot con la vista della sessione e `requestRaised` consegnata dal vivo
  come `requestUpdate` pendente, con classe assente `high` e base `absent`;
- TB-05: due controller aprono e vedono la richiesta pendente, decidono in
  simultanea e la prima decisione vince — una ricevuta `succeeded`, l'altra
  `rejected` con `alreadyResolved`;
- TB-06: la classe riportata bassa non abbassa quella della policy — la
  richiesta è `high` con base `policy`, il comando senza conferma è respinto
  con `confirmationRequired` riprovabile e quello con conferma riesce;
- TB-21: la classe assente vale `high` con base `absent` e richiede la stessa
  conferma esplicita;
- TB-24: la riduzione dei grant nel registro durante la connessione produce
  `resyncRequired` con `grantsChanged` senza chiudere la connessione, lo
  snapshot riaperto è vuoto e un comando verso la sessione senza grant riceve
  la ricevuta `permissionDenied`/`sessionNotGranted` senza esecuzione;
- la revoca durante la connessione scrive soltanto `appError` `revoked` e
  chiude; una chiave sconosciuta chiude senza byte; un primo frame fuori dalla
  conversazione chiude senza byte; un controller che sparisce senza
  `close_notify` dopo aver aperto lo stream è una connessione chiusa e non un
  guasto del server.

Le prove del modulo `channel` sono quindi 47 (40 in `tests.rs`, 4 in
`contact.rs`, 2 in `access.rs` e una in `server.rs`).

Le prove di processo in `crates/totum-daemon/tests/d13_p5_channel.rs` (7)
avviano il binario residente con una HOME temporanea, un `channel.json` acceso,
il certificato dell'hub generato dal processo e un registro schema 3 con la
chiave pubblica del controller di prova; il client parla TLS 1.3 con il
certificato dell'hub fissato e decide come un controller reale:

- senza `channel.json` la prontezza dichiara l'assenza di listener, nessun
  certificato nasce e nessuna porta resta aperta (TB-09 nella parte di canale);
- percorso reale: prima consegna con credenziale, snapshot con la vista della
  sessione, richieste `req.approval.one` (classe riportata bassa, effettiva
  `high` con base `policy`, TB-06) e `req.input.two` (classe assente `high` con
  base `absent`, TB-21), comando senza conferma respinto con
  `confirmationRequired` riprovabile, comandi con conferma riusciti; N20 sulle
  registrazioni cifrate del dialogo completo — né la credenziale né l'impronta
  dell'azione né il testo dell'azione compaiono sul filo o nei log;
- TB-05: due controller ricevono la stessa richiesta e decidono in simultanea;
  una ricevuta `succeeded`, l'altra `rejected` con `alreadyResolved`;
- TB-02 e TB-03: una chiave sconosciuta chiude dopo l'handshake senza alcun
  byte applicativo, una voce revocata riceve il solo `appError revoked` e poi
  la chiusura, e un controller valido è ancora servito;
- TB-09, TB-16 e TB-04: richiesta HTTP in chiaro, byte casuali e connessione
  vuota non producono alcun `ServerHello` e il server chiude; la trascrizione
  TLS registrata di un client valido, riprodotta su una connessione nuova,
  ottiene la risposta TLS e la chiusura del residente senza servire la
  superficie, e dopo i rifiuti un client valido riceve la prima consegna. Il
  tipo di record non è una prova: in TLS 1.3 il volo successivo al `ServerHello`
  viaggia cifrato in record applicativi, e l'assenza di byte applicativi prima
  dell'autenticazione resta provata dal codec delle prove di P1–P2;
- TB-16 nella forma della raffica: sei connessioni invalide non aprono handshake
  e non trattengono i posti dei quattro handshake simultanei;
- TB-24: la sostituzione atomica del registro con grant senza destinazioni
  produce `resyncRequired` `grantsChanged` senza chiudere la connessione, lo
  snapshot riaperto è vuoto e un comando riceve
  `permissionDenied`/`sessionNotGranted` senza esecuzione.

La prova fra due host sulla rete di sviluppo è stata eseguita il 15 dicembre
2026 con il probe Rust descritto sotto: host A macOS (`192.168.0.18`), host B
Linux (`192.168.0.8`), daemon e probe al commit `ef91db4` (PR #36, AD-048),
porta 7777, certificato dell'hub fissato tramite SHA-256
`d73d0b2c7769d779ff29d823f91f29b75226421952241e8e332b3785dff9010e`.
Le dieci voci TB-02, TB-03, TB-04, TB-05, TB-06, TB-09, TB-16, TB-21, TB-24 e
N20 sono passate con riepilogo `esito: 10 superate, 0 fallite` e uscita 0;
nessuna voce è rimasta non eseguita. Il log del daemon non è stato passato al
probe per N20, che ha controllato i soli byte TLS e stampato la nota; i log di
host A sono stati verificati a parte e contengono solo le tre righe di avvio,
senza credenziali del relay, impronte delle azioni o descrizioni delle
richieste. L'evidenza esterna è in `/tmp/totum-d13-evidence.fYlrca/esito-probe.txt`
sull'host B, fuori dai repository. **D13 è chiuso il 15 dicembre 2026.** Il
client Flutter reale e la verifica sul telefono restano fuori dalla chiusura di
D13 lato Rust.

## Probe Rust di prova fra due host

Il repository include l'esempio eseguibile `channel_probe`, separato dal
binario di produzione e non collegato all'hub, per eseguire la Parte B del
collaudo di chiusura D13 da un secondo host. Si compila con:

```sh
cargo build -p totum-daemon --example channel_probe --locked
```

Sul primo host, prima di avviare il daemon, il probe genera le identità e il
registro schema 3:

```sh
target/debug/examples/channel_probe init --dir /percorso/chiavi
target/debug/examples/channel_probe registry --keys /percorso/chiavi
```

`init` crea otto file `.crt.der` e `.key.der` a 0600 in una directory a 0700 e
stampa soltanto le chiavi pubbliche compresse dei quattro ruoli (`alice`,
`bob`, `revoked`, `stranger`); un secondo `init` sulla stessa directory non
sovrascrive le chiavi. `registry` stampa il documento schema 3 completo per
`alice` e `bob` con grant pieni, `revoked` come voce revocata e `stranger`
omesso, da usare per la provvisione dell'host A con il daemon fermo. Le chiavi
private non vengono mai stampate.

Dall'host B, con la chiave pubblica dell'hub fissata tramite il certificato
`hub.crt` oppure il pin SHA-256 esadecimale, il probe esegue la matrice:

```sh
target/debug/examples/channel_probe run --host <host-A> --port <porta> \
  --keys /percorso/chiavi --cert /percorso/hub.crt [--daemon-log /percorso/log]
```

`run` copre TB-09 e TB-16 con richiesta HTTP, byte casuali, connessione vuota e
raffica di sei connessioni invalide, TB-02 con la chiave non registrata, TB-03
con il controller revocato, TB-04 con la trascrizione TLS riprodotta, TB-06 e
TB-21 con conferma obbligatoria e decisione riuscita, TB-05 con due controller
sulla stessa richiesta, TB-24 con la riduzione dei grant dal vivo e N20 sui byte
TLS registrati e sul log del daemon quando fornito. Dopo le connessioni grezze
attende dieci secondi per il limite di frequenza del listener, poi usa un client
per ruolo e per la trascrizione. Stampa `[PASS]` o `[FAIL]` per ogni voce con un
riepilogo finale ed esce con 1 se almeno una voce fallisce; per TB-24 attende
INVIO dopo che l'operatore ha sostituito il registro sull'host A con i grant
ridotti. Senza `--daemon-log` la voce N20 controlla i soli byte TLS e stampa
una nota che rinvia alla verifica dei log sull'host A. Il probe non stampa né
registra credenziali del relay, chiavi private o contenuti delle richieste.

`crates/totum-daemon/tests/d13_probe.rs` (Unix) verifica protezione e mancata
sovrascrittura delle chiavi e, con una HOME temporanea, abilita l'adapter di
riferimento in modalità `requests`, provvisiona il registro schema 3, accende
il canale e esegue lo stesso probe contro il daemon residente sostituendo il
registro per TB-24: tutte le dieci voci devono passare. Il probe non aggiunge
dipendenze e non cambia i binari di produzione.

Il collaudo fra due host è stato eseguito il 15 dicembre 2026 e D13 è chiuso;
l'esito è registrato sopra.

Le prove di processo in `crates/totum-cli/tests/d13_channel.rs` (6) coprono:
stato su radice assente senza creare nulla; accensione senza `--confirm` che
esce con 2 e non scrive; documento canonico scritto con `--confirm`; porta
corrente conservata e porta nuova applicata; spegnimento; porta non numerica
(2), porta sotto il minimo (1) e opzioni sconosciute (2) senza scritture;
modifica rifiutata mentre il lock è detenuto, con la lettura che resta
disponibile; schema futuro o documento invalido che fermano sia la lettura sia
la modifica senza sostituire il file; modifica su stato non inizializzato
rifiutata.

Il test del perimetro delle dipendenze è aggiornato, non disattivato. La prova
di possesso lato server è coperta da TB-02 e TB-04; il client reale, i vettori e
la verifica sul telefono arrivano con i passi successivi e sono una condizione
della release, non della chiusura di D13 lato Rust.

## Stato della voce e grant riletti sul thread dell'hub (AD-070, AD-071)

- Una voce `pending` — associata al commit della cerimonia, in attesa del telefono — è riconosciuta dall'handshake e **si attiva al primo contatto autenticato**: è la prova di possesso della chiave. `contact::accept` la tratta come una `active` per la prima consegna e scrive il `firstContact`, e da lì la voce è `active`. Una `pending` scaduta — revocata dal residente, o in attesa che il giro periodico la raggiunga — e una `revoked` ricevono il solo `appError revoked`.
- Il `welcome` porta i grant correnti del registro, che sono quelli scelti alla conferma della cerimonia o cambiati da `setControllerGrants`.
- **`Attach` e `Grants` non portano i grant.** Il thread di una connessione legge il registro quando apre e lo rilegge ogni secondo; ma ciò che mette in coda al thread dell'hub sono soltanto l'identità e la connessione, ed è il thread dell'hub a rileggere stato e grant della voce dal registro quando serve la richiesta. Un cambio applicato dall'amministrazione fra le due letture non viene annullato dalla richiesta più vecchia; una voce non più attiva chiude la connessione; una lettura che fallisce pure, perché un hub che non sa quali grant dare non ne dà nessuno. È la chiusura della nota di sicurezza del 22 dicembre 2026 ([decisions.md](decisions.md), AD-071), provata da `ad071_the_grants_of_a_queued_attach_are_those_of_the_registry_now` in `src/channel/tests.rs`.
- **Cambio dei grant a caldo.** `setControllerGrants` è servito dal thread dell'hub: verifica i grant, scrive il registro e chiama `Hub::sync_controller`; una riduzione chiude gli stream aperti con `resyncRequired` `grantsChanged`, come la primitiva di D9. Se l'hub non riesce ad applicare ciò che il registro ha accettato, il controller è dimenticato (`Hub::forget_controller`) e le sue connessioni chiuse dal broker: il telefono resta scollegato finché non si ricollega e rilegge il registro.

## Dipendenze

Le dipendenze nuove, tutte dal registro pubblico e con versione esatta, sono:

- `rustls` 0.23.46 con il solo provider `ring`;
- `rcgen` 0.14.12 per la generazione del certificato;
- `x509-cert` 0.3.1 per leggere lo SPKI di un DER;
- `p256` 0.14.0 senza feature predefinite, con le sole `arithmetic`, `pkcs8` e
  `std`, già presente per il pairing, per la conversione dello scalare;
- `socket2` 0.6.6, senza feature, per fissare `IPV6_V6ONLY=0` prima del bind
  del listener: `std` non espone l'opzione.

Il loro albero — `ring`, `rustls-pki-types`, `rustls-webpki`, `ecdsa`, `pkcs8`,
`spki`, `x509-parser`, `time`, `nom` e le crate di supporto — è ammesso dal test
del perimetro con i grafi esatti di `cargo metadata`.

## Limiti e passi successivi

- Da P5 il binario residente apre il listener soltanto con `channel.json`
  acceso e prima della prontezza; senza il documento il processo resta quello
  di M2.3 senza porte in ascolto.
- Un errore di accettazione non spegne il canale: il ciclo riprende dopo un
  secondo. Un guasto del thread del canale non è ancora riportato nel riepilogo
  dell'hub (`is_serving_channel` è interno alle prove).
- Il collaudo fra due host sulla rete di sviluppo è stato eseguito il 15
  dicembre 2026 con l'esempio `channel_probe` e D13 è chiuso. Il client reale
  (Flutter) e la verifica sul telefono restano fuori dalla chiusura di D13 lato
  Rust.
- Non esiste ancora una cerimonia di pairing di rete: il pairing di D12 usa
  soltanto il canale di prova stdio.
- Non esiste discovery: nessun mDNS, nessun annuncio e nessuna pubblicazione
  dell'indirizzo. Il client riceve il nome dell'hub fuori banda.
- La credenziale del relay nasce al primo collegamento effettivo, non al
  commit del pairing: si persiste prima dell'invio e si riusa nelle ripetizioni
  e nei riavvii.
