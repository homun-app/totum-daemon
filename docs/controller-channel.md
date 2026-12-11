# Canale del controller: trasporto, ascolto e riconoscimento (D13 P1–P2)

**Ambito: D13 passi P1 e P2, 11 dicembre 2026 (AD-041 e AD-042).** Descrive il
trasporto cifrato e la sua configurazione come libreria del crate `totum-daemon`
e il comando `totum channel`. Il listener **non è collegato al binario
residente** e non parla ancora la superficie B: le prove usano il server in
memoria e socket locali. P2 aggiunge il riconoscimento del controller dal
registro dopo l'handshake, il rifiuto esplicito di un controller revocato e le
migrazioni degli schemi del pairing e del registro. La cerimonia di pairing sul
canale e il primo collegamento arrivano con i passi successivi.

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
  connessioni; `Session::peer_spki()` espone lo SPKI compresso del peer
  autenticato.
- `channel::access::{recognize, refuse}` confrontano lo SPKI con il registro e
  scrivono il rifiuto; `Recognition` distingue `Active`, `Revoked` e
  `Unknown`; `refusal_document(code)` produce gli stessi byte senza canale,
  per i test.
- `administration::upgrade_registry(&SharedRoot)` applica la migrazione del
  registro e riporta `RegistryUpgrade { migrated, durability }`.

## Prove

Le prove di libreria sono 24 (21 in `crates/totum-daemon/src/channel/tests.rs`,
due in `access.rs` e una in `server.rs` per il tetto dei secchielli): documento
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
volta in schema 3, con contenuti conservati e seconda chiamata identica; il
contenitore iniziale e uno schema futuro restano invariati.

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

- P1 e P2 non aprono alcun listener nel processo residente, non leggono
  `channel.json` all'avvio e non collegano il canale all'hub.
- Non esiste ancora una superficie B sul canale, né una cerimonia di pairing di
  rete: il pairing di D12 usa soltanto il canale di prova stdio.
- Non esiste discovery: nessun mDNS, nessun annuncio e nessuna pubblicazione
  dell'indirizzo. Il client riceve il nome dell'hub fuori banda.
- La credenziale del relay nascerà al primo collegamento effettivo, non al
  commit del pairing: si persiste prima dell'invio e si riusa nelle ripetizioni
  e nei riavvii.
- P3 porta il primo collegamento con `welcome`/`welcomeAck` e la credenziale;
  P4 la superficie B; P5 l'ascolto controllato sulla rete locale con TB-09 e
  TB-16 estese.
