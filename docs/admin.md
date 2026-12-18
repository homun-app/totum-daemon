# Canale amministrativo locale (D5.1 su macOS, D5.2 su Linux, D5.3 su Windows)

**Stato al 3 dicembre 2026: implementato e provato su macOS; esteso a Linux con D5.2 e verificato dalla CI Linux; esteso a Windows con D5.3 (AD-024) e verificato dal job Windows a token non elevato.** Il canale è locale, per account e a richiesta/risposta singola: non è un protocollo di rete, non è il futuro trasporto mobile e non introduce sessioni, adapter o comandi remoti. Il dettaglio del backend Windows è in [windows-pipe.md](windows-pipe.md). Dal 4 dicembre 2026 (M2.3, [AD-030](decisions.md#ad-030--revisione-totum-perdita-delladapter-e-supervisione-dellhub-residente-m23)) la risposta porta il riepilogo dell'hub residente, letto da una cella in memoria. Dal 17 dicembre 2026 (D15, [AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15)) il canale serve anche `shutdown`, con cui il processo si arresta in modo ordinato. Dal 18 dicembre 2026 (D16, [AD-058](decisions.md#ad-056--log-del-daemon-residente-d16)) serve `readLog`, con cui si legge il log del daemon mentre è in esecuzione, e lo `statusReport` porta lo stato del log.

## Endpoint

`totum-daemon` crea **un solo endpoint**: `admin.sock` nella radice di stato per account già verificata (`~/Library/Application Support/Totum` su macOS, `$XDG_STATE_HOME/totum` su Linux, con `~/.local/state/totum` predefinito) e, su Windows, la named pipe `\\.\pipe\totum-admin-<SID>` nel namespace globale del sistema, derivata dal SID del token e non dalla radice. L'ordine è quello di `startup::open`: inizializzazione dell'identità, apertura di configurazione e journal sotto lo stesso lock, poi creazione e protezione dell'endpoint. La riga di prontezza arriva solo se anche il socket è in ascolto e protetto; un errore dell'endpoint è un avvio non riuscito con codice 1 e nessuna prontezza.

- La radice è 0700 e i suoi ACL non concedono diritti ad altri account; il file del socket riceve comunque modalità 0600 imposta e verificata.
- Il nome è un singolo componente della radice ancorata: non esistono percorsi con `..`, directory condivise, socket in `/tmp` o fallback TCP. Prima di `bind` il percorso ancorato viene riverificato: un antenato rinominato è un rifiuto (`PathChanged`) e nessun socket nasce fuori dalla radice.
- `sun_path` è limitato a 103 byte su macOS e 107 su Linux, terminatore escluso. Un percorso più lungo produce una diagnosi esplicita (`PathTooLong`, con byte osservati e limite) e nessun nome accorciato. Radici molto profonde non sono quindi utilizzabili: è un limite del sistema, non un ripiego silenzioso.
- La creazione non sostituisce una voce esistente: se il nome compare fra la verifica e `bind`, l'esito è ambiguo e non viene cancellato nulla.
- Dopo `bind` la modalità viene impostata a 0600 e la voce deve risultare un socket, posseduto dall'utente, con modalità esattamente 0600. Su macOS `fchmodat` accetta `AT_SYMLINK_NOFOLLOW`; su Linux quel flag non è implementato, quindi la voce viene classificata **prima** della modifica, il solo socket dell'utente appena creato è ammesso, e dispositivo e inode vengono riletti **dopo** per escludere una sostituzione intervenuta nel frattempo. Il legame fra descrittore e nome è verificato con `getsockname`, perché su macOS `fstat` di un socket non riporta l'inode della voce nel filesystem. Subito dopo `bind`, **prima** della protezione, il daemon persiste l'evidenza della creazione descritta sotto. Se la protezione non è confermata, il socket appena creato viene rimosso soltanto se l'evidenza è stata persistita e la voce coincide ancora con quella registrata; altrimenti resta e l'avvio fallisce.
- Alla chiusura dell'endpoint, compreso un errore, il `Drop` rimuove la voce soltanto se coincide ancora con quella creata e protetta (tipo, proprietario, modalità, dispositivo e inode); solo allora rimuove anche l'evidenza. Non esiste una cancellazione incondizionata. Dall'arresto ordinato del D15 la stessa rimozione è esplicita e il suo esito è riportato (vedi «Arresto ordinato»).

## Windows: named pipe

Su Windows non esiste un socket di dominio Unix assimilabile e l'endpoint è una named pipe per account, descritta per intero in [windows-pipe.md](windows-pipe.md):

- il nome `\\.\pipe\totum-admin-<SID>` deriva dal SID del token del processo, con limite esplicito di 256 caratteri e senza alcuna variabile d'ambiente che possa cambiarlo;
- ogni istanza è creata con una DACL esplicita e protetta, `O:<SID>D:P(A;;FA;;;<SID>)`, che ammette il solo utente; il default senza descrittore sarebbe condiviso fra account;
- la prima istanza usa `FILE_FLAG_FIRST_PIPE_INSTANCE` e un nome già occupato è un rifiuto senza rimozione; fino a 8 istanze con la stessa DACL servono le connessioni;
- non esistono residui, evidenze o recupero: l'oggetto sparisce con l'ultimo handle e il riavvio non riclassifica nulla;
- il server verifica il client leggendo il solo prefisso di lunghezza, impersonando la pipe e confrontando il SID, con `RevertToSelf` sempre eseguito e il corpo letto solo dopo; il client verifica PID, token e percorso immagine del processo server e qualunque discrepanza è `UnverifiedServer`;
- dopo la risposta il worker attende la chiusura del client, al più fino alla scadenza dello scambio, e solo allora scollega l'istanza (dal 5 dicembre 2026): `DisconnectNamedPipe` scarta i dati che il client non ha letto, e con i buffer espliciti una scrittura conclude appena la risposta è nella pipe. Un client che legge e chiude libera subito l'istanza, uno che non chiude la libera alla scadenza come un client lento.

## Evidenza della creazione

Tipo, proprietario, modalità e rifiuto della connessione descrivono lo **stato** di una voce, non chi l'ha creata. Per distinguere un residuo di Totum da un socket altrui con lo stesso aspetto, il daemon scrive accanto al socket un file `admin.sock.evidence` nella stessa radice:

```text
totum-admin-sock v1 <dispositivo> <inode>
```

- il file è creato nuovo, con modalità 0600 imposta e verificata, al massimo 128 byte, e non è mai un collegamento né un tipo diverso; una voce preesistente con quel nome produce un errore, mai una sovrascrittura;
- contiene il dispositivo e l'inode della voce restituita da `bind`: è l'identità filesystem della creazione, non un identificativo di processo, di utente o di eseguibile;
- viene scritto e sincronizzato (`F_FULLFSYNC` sul file, `fsync` sulla directory) prima della protezione del socket e quindi prima della prontezza; un errore di scrittura lascia il socket **senza evidenza**, non lo rimuove e fa fallire l'avvio;
- esiste soltanto mentre esiste il socket che descrive: viene rimosso insieme alla voce quando Totum recupera un residuo, quando la pulizia dopo un errore rimuove il socket appena creato e alla chiusura del `Bound`;
- ogni rimozione dell'evidenza ricontrolla che il nome indichi ancora il file le cui protezioni e il cui contenuto sono stati letti, o il file appena creato e scritto: il confronto usa tipo, proprietario, modalità, dispositivo e inode del descrittore, non del percorso. Un'evidenza sostituita nel frattempo resta al suo posto. Il confronto e l'`unlink` sono due operazioni distinte e il codice non presume atomicità fra loro;
- un'evidenza rimasta **senza** socket è il residuo di un recupero o di una chiusura interrotti: prima del nuovo `bind` viene letta con la stessa apertura protetta e senza seguire collegamenti, con lo stesso limite di 128 byte e la stessa convalida del formato usati nel recupero; solo un'evidenza valida viene rimossa e consente il riavvio. Un contenuto illeggibile o non riconosciuto, una voce di tipo diverso o protezioni inattese sono un rifiuto (`UnexpectedEvidence`) senza rimozione: il file resta e l'avvio esce con 1 prima della prontezza.

L'evidenza è persistente ma non segreta: un processo dello stesso account può leggerla e riscriverla. Serve a distinguere la provenienza nel modello di minaccia dichiarato di D5.1 (altri account, software che non coopera, residui di processi terminati), non a resistere a un attaccante dello stesso account, che resta fuori perimetro.

### Condivisione con l'endpoint del controller (M3.2)

Dal 5 dicembre 2026 le primitive di questa pagina — creazione protetta, evidenza, sonda e recupero del residuo, cornice dei frame — sono comuni ai due socket locali del daemon e si specializzano sulla tipologia (`admin::EndpointKind`), invece di essere duplicate: il canale amministrativo e l'endpoint del controller di prova ([m3-controller.md](m3-controller.md)) coesistono nella stessa radice, ciascuno con il proprio slot, il proprio socket, la propria evidenza e la propria etichetta nelle diagnosi. L'evidenza del controller ha lo stesso formato e un magico proprio:

```text
totum-controller-sock v1 <dispositivo> <inode>
```

Così l'evidenza di un socket non può dichiarare la creazione dell'altro: una voce `controller.sock` con accanto l'evidenza di `admin.sock` è di provenienza ignota e l'avvio fallisce senza rimozioni, come un socket senza evidenza. La cornice ha imparato a leggere in due tempi — il primo byte senza scadenza, il resto entro i 5 secondi — perché una connessione di `watch` resta muta per ore; per il canale amministrativo, che legge l'intero frame entro la scadenza dello scambio, nulla cambia. Il limite delle connessioni servite è proprio di ciascun canale: 8 per l'amministrativo, 4 per il controller.

## Framing

Ogni frame è un **prefisso di lunghezza unsigned a 32 bit big-endian** seguito da un documento JSON UTF-8 del crate `totum-contract`. Il prefisso è trasporto, non envelope: non aggiunge campi al contratto.

- La lunghezza è validata **prima** dell'allocazione: zero è `EmptyFrame`, un valore oltre `MAX_MESSAGE_BYTES` (64 KiB) è `OversizedFrame` e nessun buffer viene allocato per il corpo.
- Un frame troncato, una connessione chiusa a metà o un JSON non valido chiudono la connessione senza risposta di successo.
- Lettura e scrittura usano una **scadenza assoluta** di 5 secondi (`EXCHANGE_TIMEOUT`) dalla connessione: ogni attesa è limitata al tempo residuo, quindi un mittente lento byte per byte non allunga lo scambio. Il client invia la richiesta e imposta i timeout alla prima lettura o scrittura: macOS rifiuta `SO_RCVTIMEO`/`SO_SNDTIMEO` con `EINVAL` su un socket AF_UNIX già disconnesso, e in quel caso il timeout non viene imposto; la lettura ottiene subito EOF e la scrittura un errore di peer, entrambi trattati come chiusura, non come successo. Su Linux i timeout vengono imposti normalmente e il caso `EINVAL` resta gestito allo stesso modo.

## Messaggi serviti

È servita la superficie A di lavoro (`ADMIN_SURFACE_VERSION`, 1.0): `getStatus`, e dal D12 P6 (AD-046) i tre messaggi della finestra di pairing, `openPairing`, `pairingStatus` e `pairingConfirm`. Ogni risposta porta lo stesso identificatore della richiesta e `correlationId` uguale al `id` della richiesta; una richiesta con superficie, tipo, corpo, versione o correlazione diversi non produce una risposta di successo.

- la risposta a `getStatus` è un `statusReport`;
- `hubVersion` è la versione del pacchetto del **daemon**, mai quella della CLI;
- `identity` è lo stato persistito reale: dal D11 la prima esecuzione crea l'archivio delle chiavi, quindi la risposta è `present` con l'impronta del contratto; `notInitialized` resta il valore di un'identità assente o schema 1 senza archivio. Il client non inventa mai un'impronta;
- dal M2.3 (AD-030) la risposta porta anche `hub`, il riepilogo dell'hub residente descritto sotto;
- dal D16 (AD-058) la risposta porta `log`: `{ "state": "available" }` quando il processo possiede il log e vi scrive, `{ "state": "unavailable" }` quando l'apertura è fallita e il daemon gira senza log; un rapporto di un processo che non dichiara il log resta valido senza il campo;
- `openPairing` risponde `pairingOpened` solo se il processo serve finestre: altrimenti `pairingError` con `unavailable`. Una seconda finestra viva è `alreadyOpen`;
- `pairingStatus` osserva la finestra senza aprirla e senza servizio risponde `inactive`;
- `pairingConfirm` decide la conferma locale soltanto nella fase `awaitingConfirmation` e con l'identificativo della finestra corrente; ogni altro caso è `pairingError` con `wrongPhase` o `pairingMismatch`. La conferma resta un gesto locale: `totum pair` la chiede su `/dev/tty`, mai al controller.

La specifica della finestra, del QR e dei due percorsi è in [pairing-endpoint.md](pairing-endpoint.md).

Da D14 (AD-050) il canale serve anche l'amministrazione dei controller con il daemon acceso:

- `listControllers` risponde `controllerList`, letto dal registro senza occupare lo slot dell'amministrazione: nome, stato, revisione, grant — e, dal N2 (AD-059), le azioni concesse `actions`, scritte soltanto quando non sono vuote — e impronta `SHA-256[..8]` della chiave, mai la chiave intera né la credenziale del relay;
- `revokeController` è eseguito dal thread dell'hub e risponde `controllerRevoked`; le connessioni del canale TLS rileggono il registro ogni secondo e il controller revocato riceve il solo `appError revoked`;
- un rifiuto è `controllerError` con `unknownController`, `unsupported` (`local-test`), `unavailable`, `timeout` o `internal`;
- lo `statusReport` porta `channel`: `off` oppure `listening` con la porta effettiva.

La specifica è in [d14-admin.md](d14-admin.md).

### Arresto ordinato (D15)

Da D15 ([AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15)) il canale chiede anche l'arresto ordinato del processo. Specifica: [d15-service.md](d15-service.md).

| Richiesta | Risposta | Correlazione |
| --- | --- | --- |
| `shutdown` (nessun campo) | `shutdownAccepted` (nessun campo) | obbligatoria nella risposta, vietata nella richiesta |

- `shutdown` è servito a qualunque peer che superi la verifica dell'account già esistente: non introduce un'autorizzazione nuova ed è coerente con il limite dichiarato per i processi dello stesso account (Q31 resta aperta). Un campo sconosciuto o una `correlationId` nella richiesta chiudono la connessione senza risposta e non avviano alcun arresto;
- la risposta è scritta e svuotata **prima** che l'arresto chiuda i listener: il ciclo di accettazione esce appena la richiesta è registrata, e il binario attende che le connessioni già accettate concludano il proprio scambio entro il limite di 5 secondi e comunque entro la scadenza complessiva di 10 secondi. Un secondo `shutdown` su una connessione già accettata riceve ancora `shutdownAccepted` — la prima richiesta ha già fissato la sorgente —; le connessioni nuove possono essere rifiutate;
- `shutdown` e un segnale (SIGTERM, SIGINT o SIGHUP su macOS e Linux) attivano lo stesso percorso interno: canale fermo, thread dell'hub che ferma gli adapter e chiude il journal, listener chiusi, `admin.sock` ed evidenza rimossi, stato rilasciato, uscita con 0. La sequenza è descritta in [d15-service.md](d15-service.md);
- il client di libreria è `admin::request_shutdown`: verifica l'account del processo server come `getStatus`, pretende `shutdownAccepted` con la correlazione della richiesta e restituisce `Ok(())` soltanto per quella risposta. `Ok(())` dice che la richiesta è accettata, non che il daemon è uscito.

**Rimozione delle voci all'arresto.** Su macOS e Linux `admin.sock` e `admin.sock.evidence` sono rimossi in modo esplicito, con lo stesso criterio del recupero del residuo: chiuse le connessioni in corso, il socket in ascolto si chiude, la voce viene riclassificata e si cancella soltanto se tipo, proprietario, modalità, dispositivo e inode coincidono ancora con quelli creati e protetti da questo processo; l'evidenza si rimuove soltanto insieme al socket e soltanto se è ancora il file creato da questa istanza. Una voce diversa al suo posto **non viene toccata**: produce la riga `totum-daemon: arresto ordinato: endpoint amministrativo inatteso (…): la voce non coincide più con quella creata da questo processo; nessuna rimozione`, che è una diagnosi e non un errore d'uscita. Al riavvio quella voce è un residuo di provenienza non dimostrata e l'avvio esce con 1 come per qualunque socket estraneo. Su Windows non c'è nulla da rimuovere: la pipe sparisce con l'ultimo handle.

### Lettura del log (D16)

Da D16 ([AD-058](decisions.md#ad-056--log-del-daemon-residente-d16)) il canale legge il log del daemon residente — i file redatti di [d10-diagnostics.md](d10-diagnostics.md), che il processo ora scrive — con gli stessi messaggi sui tre sistemi. Specifica: [d16-log.md](d16-log.md).

| Richiesta | Risposte | Correlazione |
| --- | --- | --- |
| `readLog { limit?, minLevel? }` | `logRecords { records, truncated }` oppure `logError { code, detail }` | obbligatoria nelle risposte, vietata nella richiesta |

- `limit` è facoltativo, da 1 a 500, e vale 200 se manca: sono gli ultimi record, dal più vecchio al più recente. `minLevel` è facoltativo fra `info`, `warn` ed `error` e vale `info`: il filtro è applicato prima del limite, così `limit` conta soltanto i record che lo superano; `debug` non si può chiedere. Un campo sconosciuto, un limite fuori intervallo o una `correlationId` nella richiesta chiudono la connessione senza risposta;
- ogni record porta `timestampMs`, `level`, `code` e gli identificativi opachi facoltativi `session`, `request`, `controller`, `adapter` e `project`, nient'altro: una voce che portasse un campo di contenuto — testo, percorso, nome, porta o impronta — è rifiutata dalla decodifica, come il record su disco. `adapter` è il nome della tabella chiusa degli adapter, `controller` l'identificativo opaco del registro, mai il nome del telefono;
- `truncated` è vero quando il log conservava altri record che superano il filtro e non sono stati elencati, per `limit` o per il limite di un messaggio: un elenco che non entra in 64 KiB perde i record più vecchi finché ci sta, e nessun record è mai riportato a metà;
- la lettura è servita dal thread della connessione e non attende il thread che scrive il log: legge i file dalla radice con la stessa lettura tollerante di D10 (righe parziali e documenti estranei scartati), e una rotazione in corso non la fa fallire. Valgono le stesse regole di accesso di ogni lettura del canale (stesso account);
- se il processo non ha un log — l'apertura è fallita, oppure il log non si legge in quel momento — la risposta è `logError` con il codice `logUnavailable` e un dettaglio di categoria, mai un percorso: la connessione non si chiude in silenzio. Lo `statusReport` lo dichiara in anticipo con `log` = `unavailable`;
- il client di libreria è `admin::log_exchange`: scoperta, verifica del processo server e correlazione sono quelle della finestra di pairing, e un `logError` è una risposta valida che viene restituita al chiamante. `totum log` ne è il lato CLI: con il daemon in esecuzione passa da qui, altrimenti legge sotto lock ([cli.md](cli.md)).

### Riepilogo dell'hub

Il daemon ospita l'hub in un thread proprio, che ne è l'unico proprietario (AD-029). `getStatus` non legge il journal e non parla con quel thread: legge una **cella del riepilogo**, l'unica memoria condivisa fra i due thread, che il thread dell'hub aggiorna alla fine di un giro in cui qualcosa è cambiato. Il lock della cella è tenuto soltanto per copiare l'`Arc` del riepilogo o sostituire il valore — il riepilogo stesso è copiato fuori dal lock — e mai durante un'operazione di I/O: `getStatus` non attende mai il thread dell'hub, e viceversa.

```json
"hub": {
  "state": "running",
  "adapters": [
    { "name": "reference", "state": "ready", "generation": 2, "consecutiveFailures": 1 }
  ],
  "sessions": {
    "total": 4,
    "ended": 1,
    "byState": [ { "state": "input", "count": 2 }, { "state": "unknown", "count": 1 } ]
  }
}
```

- `state` è `running` oppure `faulted`: nel secondo caso una scrittura sul journal è fallita, gli adapter sono stati fermati e il thread dell'hub è terminato; il daemon resta in esecuzione e continua a rispondere.
- `adapters` elenca gli adapter configurati in `adapters.json`, in ordine di nome e al più 16: `state` è `starting` (nessun tentativo ancora concluso), `ready` (l'host è pronto) oppure `backoff` (in attesa del prossimo tentativo, dopo un fallimento o una perdita); `generation` avanza a ogni avvio, anche fallito, ed è zero prima del primo; `consecutiveFailures` sono i fallimenti consecutivi della supervisione, che tornano a zero dopo 60 secondi di adapter pronto. Nell'hub bloccato un adapter già avviato resta `backoff`.
- `sessions.total` sono le sessioni del catalogo, `sessions.ended` quante sono concluse e `byState` conta le non concluse per stato, in ordine di nome dello stato (`approval`, `completed`, `error`, `input`, `offline`, `paused`, `unknown`, `working`), con stati distinti e conteggi maggiori di zero. La somma dei `count` più `ended` è `total`: in un rapporto ricevuto un valore che non torna è rifiutato sul campo `hub`.
- Il riepilogo contiene soltanto nomi, stati e conteggi: nessun identificativo di sessione, del runtime o del fornitore, e nessun contenuto. Un `statusReport` senza `hub` resta valido: è quello di un daemon precedente al M2.3 o di un server che non ospita l'hub.

Il riepilogo è una fotografia al momento della lettura: la presenza di un adapter `ready` non dimostra che una sessione sia interrogabile, e uno stato `unknown` dice che l'adapter che la sosteneva è stato perso e non ha ancora ridichiarato lo stato ([registry.md](registry.md)).

## Verifica dell'account

La verifica usa le credenziali del peer fornite dal sistema (`getpeereid` su macOS, `SO_PEERCRED` su Linux, fissate dal kernel al momento della connessione), in entrambe le direzioni. Su Windows il server impersona la pipe dopo il solo prefisso e confronta il SID del token con il proprio, mentre il client confronta il SID del token del processo server e il suo percorso immagine con `totum-daemon.exe` accanto al binario `totum`:

- il daemon controlla l'UID della connessione **prima** di leggere il frame; un UID diverso o non leggibile chiude **solo quella connessione**, con una riga su standard error, e il daemon continua a servire. La radice 0700 rende comunque l'endpoint irraggiungibile dagli altri account;
- il client controlla l'UID del server **prima** di inviare la richiesta; un UID diverso o non leggibile è `ForeignServer`/`PeerUnavailable` e l'uscita è 1.

Due processi dello **stesso account** restano indistinguibili: l'identità verificata è quella dell'account, non dell'eseguibile. Un processo dello stesso account fuori perimetro può quindi presentarsi come daemon; è il limite dichiarato, non un'autenticazione.

## Scoperta del client

`totum status` non crea nulla: risolve la radice nominale per account, la apre in **sola lettura** con la stessa politica del daemon in variante non mutante e compone il percorso dell'endpoint. Su Windows la scoperta non legge nemmeno la radice: deriva il nome della pipe dal SID del token, senza aprire la pipe e senza creare file. Una radice assente è `StateAbsent` («radice di stato assente …: il daemon non è in esecuzione») e resta assente. La scoperta non apre `state.lock`, non repara protezioni e non avvia servizi; non legge il journal e non tocca configurazione o identità.

Un endpoint assente o non in ascolto (`NotFound`, `ConnectionRefused`) produce `EndpointAbsent`; su Windows l'assenza del nome della pipe produce lo stesso esito e tutte le istanze occupate restano `Connect`. Ogni altro guasto di connessione resta `Connect`. Non esiste un percorso che trasformi un errore in uno stato raggiungibile presunto.

## Recupero dell'endpoint residuo

Su Windows non esiste alcun recupero: il nome sparisce con l'ultimo handle e il riavvio non dipende da una sonda. La sezione seguente vale per macOS e Linux.

Un arresto non ordinato — `SIGKILL`, un crash, un arresto ordinato non concluso entro la scadenza o interrotto da un secondo segnale — lascia `admin.sock` e la sua evidenza nel filesystem; l'arresto ordinato del D15 li rimuove invece in modo esplicito. Il recupero avviene **soltanto sotto il lock esclusivo della radice**, quindi quando nessun'altra istanza cooperante può esistere, e richiede quattro osservazioni concordi:

1. la voce è un socket posseduto dall'utente con modalità esattamente 0600; un file regolare, un collegamento, un altro proprietario o un'altra modalità sono `UnexpectedEndpoint` e restano intatti;
2. una connessione di sonda, eseguita in un thread separato con attesa massima di 250 ms, non trova un listener: `ConnectionRefused` o `NotFound` sono l'evidenza del residuo; una connessione riuscita è `ServerAlreadyListening` e nessun avvio; un errore diverso o una sonda non conclusa sono `AmbiguousEndpoint`;
3. esiste un'evidenza valida (file regolare dell'utente a 0600, contenuto nel formato, al massimo 128 byte) e il suo dispositivo e inode coincidono con quelli della voce classificata; un'evidenza assente o non interpretabile è `UnprovenEndpoint`, un'identità diversa è `EvidenceMismatch`;
4. la rimozione ricontrolla che il nome indichi ancora **quella** voce (tipo, proprietario, modalità, dispositivo e inode) e non una sostituzione avvenuta nel frattempo. Lo stesso ricontrollo vale per l'evidenza, con l'identità del descrittore da cui sono stati letti i byte: un'evidenza sostituita nel frattempo resta al suo posto e l'avvio fallisce.

Una connessione fallita da sola **non** autorizza la cancellazione, e nemmeno uno stato indistinguibile da un residuo: senza evidenza la provenienza non è dimostrata. Il controllo dell'identità e l'`unlink` sono due operazioni distinte e il codice **non** presume atomicità fra loro, né per il socket né per l'evidenza; il lock consultivo coordina le istanze di Totum, non software dello stesso account che lo ignora. Quando il residuo viene rimosso, l'evidenza viene rimossa con esso e il daemon lo segnala prima della prontezza:

```text
totum-daemon: endpoint amministrativo residuo rimosso: /Users/esempio/Library/Application Support/Totum/admin.sock
```

Un socket senza evidenza, con evidenza invalida o con identità discordante **resta intatto**: l'avvio esce con 1, la diagnosi dichiara il motivo e non compare la prontezza. Per esempio:

```text
totum-daemon: avvio non riuscito: apertura dell'endpoint amministrativo fallita: endpoint amministrativo di provenienza ignota (/Users/esempio/Library/Application Support/Totum/admin.sock): nessuna evidenza persistita della creazione da parte di Totum; nessuna rimozione
```

```text
totum-daemon: avvio non riuscito: apertura dell'endpoint amministrativo fallita: identità dell'endpoint amministrativo discordante dall'evidenza (/Users/esempio/Library/Application Support/Totum/admin.sock): evidenza dispositivo 16777234 inode 1234, voce dispositivo 16777234 inode 5678; nessuna rimozione
```

```text
totum-daemon: avvio non riuscito: apertura dell'endpoint amministrativo fallita: evidenza dell'endpoint amministrativo inattesa (/Users/esempio/Library/Application Support/Totum/admin.sock.evidence): contenuto dell'evidenza non riconosciuto; nessuna rimozione
```

Se il processo si interrompe fra `bind` e la persistenza dell'evidenza, il socket resta senza prova di provenienza: il riavvio lo preserva e fallisce, come sopra. Un residuo lasciato da una versione precedente a questo criterio ha lo stesso esito; la rimozione richiede un intervento esplicito del proprietario. Un'evidenza senza socket viene invece rimossa prima del `bind` solo se supera la stessa apertura protetta, lo stesso limite di 128 byte e la stessa convalida del formato: un contenuto estraneo o illeggibile resta al suo posto e l'avvio fallisce, come nel terzo esempio.

## Connessioni servite

- Al massimo `MAX_CONNECTIONS` (8) connessioni sono servite contemporaneamente; le eccedenti vengono chiuse subito, senza coda applicativa illimitata. La prontezza riporta il limite effettivo.
- Ogni connessione accettata e dello stesso account ha un thread proprio con una sola richiesta e una sola risposta. Lo slot è rilasciato alla fine del thread, anche per panico.
- Un client lento o malformato occupa un solo slot: dopo la sua scadenza non impedisce a un client valido di ricevere risposta. Un client di un altro account non occupa slot.
- Su macOS e Linux il socket in ascolto è non bloccante dal D15: senza connessioni in arrivo il ciclo attende la richiesta di arresto per al più 50 millisecondi, e le connessioni accettate tornano bloccanti. Su Windows le istanze in attesa di una connessione attendono, insieme al completamento dell'I/O sovrapposto, un evento di risveglio dell'arresto ordinato ([windows-pipe.md](windows-pipe.md)).
- Il ciclo di accettazione esce soltanto sulla richiesta di arresto ordinato (D15); un errore di accettazione termina il processo con codice 1 e la prontezza non è più valida.

## Errori, output e codici

`totum status` esce con **0 soltanto dopo una risposta valida**. Esce con 1 per daemon assente, endpoint non in ascolto, connessione rifiutata, credenziali non leggibili o di un altro account, versione incompatibile, correlazione assente o diversa, frame non valido e scadenza dei 5 secondi. Gli argomenti non supportati escono con 2.

Esito positivo, standard output:

```text
Daemon: raggiungibile
Versione del daemon: 0.1.0
Identità: presente, impronta 0123456789abcdef
Hub: attivo
Adapter reference: pronto, generazione 2, fallimenti consecutivi 1
Sessioni: 4, concluse 1
Sessioni input: 2
Sessioni unknown: 1
```

Dal M2.3 le righe da `Hub:` in poi compaiono soltanto se il rapporto porta il riepilogo; con l'hub bloccato la prima è `Hub: bloccato`, uno stato dell'adapter è `in avvio`, `pronto` oppure `in attesa di riavvio`, e una riga `Sessioni <stato>: <n>` segue per ogni voce di `byState`, nell'ordine del rapporto. Un daemon senza adapter configurati stampa `Hub: attivo` e `Sessioni: 0, concluse 0`.

Daemon non in esecuzione, standard error:

```text
totum: stato non disponibile: endpoint amministrativo assente o non in ascolto (/Users/esempio/Library/Application Support/Totum/admin.sock): il daemon non è in esecuzione
```

Le diagnosi sono redatte: nominano percorso, UID o limite, mai byte di un frame o contenuto di un documento.

## Prove eseguite

Su macOS (Apple Silicon) con la toolchain fissata 1.95.0 e radici temporanee sotto `/tmp`, perché i percorsi di `target/` superano `sun_path`; le stesse suite sono eseguite dal job Ubuntu della matrice `rust`:

- 10 test di libreria in `crates/totum-daemon/src/admin/tests.rs`: round-trip con prefisso, riassemblaggio byte per byte, frame vuoto, oltre il limite senza allocazione, troncato, mittente bloccato che termina alla scadenza, nessuna risposta di successo oltre la scadenza, accettazione dello stesso account e rifiuto di un peer estraneo o non leggibile, rapporto con versione del daemon, identità reale e correlazione, versione incompatibile classificata;
- 13 prove d'integrazione in `crates/totum-daemon/tests/admin.rs` con il binario reale: versione del daemon e identità presente con l'impronta di sedici cifre esadecimali minuscole che D11 crea alla prima esecuzione; richiesta frammentata; frame ostili (vuoto, oltre il limite, troncato, JSON non valido, superficie adapter, `getHubIdentity`, versione maggiore) che chiudono solo la propria connessione mentre una richiesta valida successiva riesce; client lento limitato che non blocca un client valido; `SIGKILL` seguito da riavvio che recupera il residuo, rimuove e riscrive l'evidenza e ricrea il socket, poi risponde; file regolare e collegamento simbolico preesistenti che fanno rifiutare l'avvio prima della prontezza lasciando la voce intatta; socket proprio a 0600 chiuso **senza evidenza**, con evidenza invalida e con identità discordante dall'evidenza, che restano intatti mentre l'avvio esce con 1 senza prontezza; evidenza orfana (senza socket) a 0600 con contenuto estraneo, che resta con la stessa identità e gli stessi byte mentre l'avvio esce con 1 senza prontezza; percorso oltre `sun_path` rifiutato con byte e limite e senza prontezza; seconda istanza rifiutata mentre la prima risponde; tre interrogazioni che non modificano lo stato persistito (confronto nome, inode, modalità e byte);
- 5 prove in `crates/totum-cli/tests/status.rs`: output esatto con la versione del daemon e lo stato presente con l'impronta, poi uscita 1 a daemon fermo; `SIGKILL` seguito da un nuovo processo `totum status` che, dopo il riavvio del daemon, riceve versione e identità reali e il recupero dichiarato del residuo; riavvio con evidenza orfana valida (socket rimosso dalla prova) che consente al daemon di ripartire e a un nuovo processo `totum status` di ricevere versione e identità reali; correlazione o versione diverse rifiutate senza stampare uno stato raggiungibile; server che non risponde mai, con diagnosi del limite di 5 secondi e tempo trascorso misurato;
- la suite `startup` (16 prove) verifica `admin.sock` ed evidenza — tipo socket, modalità 0600, voci presenti — **mentre il processo è in servizio**, e la loro assenza dopo l'arresto ordinato; le prove di percorso usano una base corta sotto `/tmp` per rispettare `sun_path`.
- le 8 prove di [`m2_3_acceptance.rs`](../crates/totum-contract/tests/m2_3_acceptance.rs) fissano il formato wire del riepilogo `hub` — round-trip, riepilogo vuoto, rapporto senza `hub`, e i rifiuti di conteggi che non tornano, conteggio zero, stato o adapter ripetuti o fuori ordine, più di 16 adapter e stati sconosciuti —; le 7 di [`m2_3_resident.rs`](../crates/totum-daemon/tests/m2_3_resident.rs) interrogano il binario reale su macOS e Linux con l'adapter di riferimento abilitato: riepilogo con le sessioni dell'adapter, daemon senza adapter, riavvio con sessioni `unknown`, adapter che muore e torna in una generazione nuova, programma assente che non blocca la prontezza, `adapters.json` malformato che ferma l'avvio e le righe di `totum status`.
- su Windows, con token non elevato: le prove di unità `admin::windows::tests` (nome, SID malformati, SDDL, prima istanza reale con DACL e proprietario interrogati, seconda prima istanza rifiutata, seconda istanza ammessa, server con eseguibile diverso respinto come `UnverifiedServer`, server corrispondente accettato; dal 5 dicembre 2026 anche il servizio vero su un nome di prova: la risposta resta nella pipe finché il client non la legge e chiude, l'istanza è liberata alla chiusura e non prima, alla scadenza per un client che non chiude) e l'integrazione `crates/totum-daemon/tests/admin_windows.rs` (binario reale accanto al test, prontezza con nome e limite, `totum-daemon` reale interrogato, frame ostili, client lento, seconda istanza rifiutata senza rimuovere la prima; dal D15 arresto ordinato con `shutdown`, uscita 0 e pipe non più raggiungibile); `tests/startup.rs` verifica la pipe nella prontezza e il riavvio; `crates/totum-cli/tests/status_windows.rs` esegue `totum status` reale due volte, con radice invariata e uscita 1 dopo la terminazione.
- dal D15 ([AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15)), su macOS e Linux con radici sotto `/tmp`:
  - 7 prove di contratto in [`d15_acceptance.rs`](../crates/totum-contract/tests/d15_acceptance.rs): le due fixture sono messaggi amministrativi ben formati, nomi e tipi wire, correlazione vietata nella richiesta e obbligatoria nella risposta, campi sconosciuti rifiutati, lo stesso nome `shutdown` che resta l'arresto dell'adapter sulla superficie C, un envelope che non può rinominare un corpo con l'altro `shutdown`, versioni e regole di correlazione;
  - 10 prove di processo in [`d15_shutdown.rs`](../crates/totum-daemon/tests/d15_shutdown.rs): `shutdown` dal canale con `shutdownAccepted` correlato, uscita 0, righe di inizio e di fine, endpoint ed evidenza assenti e secondo daemon pronto senza recupero del residuo (s01, con una richiesta fuori contratto non servita e un secondo `shutdown` durante l'arresto ancora accettato); SIGTERM (s02), SIGINT (s03) e SIGHUP (s03b) con la sorgente corretta; l'adapter figlio che non eredita la maschera bloccata e che dopo l'arresto non lascia processi vivi (s04); il journal riaperto senza ripristino dopo l'arresto ordinato e con ripristino dopo `SIGKILL` (s05); un `shutdown` durante una connessione del canale TLS che la chiude (s06); un secondo segnale durante l'arresto che esce subito con 1 (s07); un SIGTERM durante l'avvio che esce con 0 senza prontezza (s08); una voce estranea al posto di `admin.sock` che resta intatta ed è una diagnosi (s09);
  - 16 prove di libreria in `shutdown`: la prima richiesta e le successive, i clone che condividono lo stato, le attese con e senza scadenza, gli errori dei passi, la scadenza dalla prima richiesta; la guardia che allo scadere fa uscire il processo con 1 — provata in un figlio con una scadenza iniettabile soltanto nelle prove — e che un arresto concluso in tempo disarma; le primitive dei segnali, con le costanti di `pthread_sigmask` di macOS e di Linux verificate contro la libreria C, e il figlio che riceve la maschera predefinita — con il controllo negativo che senza l'azzeramento esplicito la erediterebbe.

Tutte le prove usano radici temporanee e `HOME` (macOS) o `XDG_STATE_HOME` (Linux) reindirizzata; nessun profilo o servizio reale è stato usato.

## Prove non eseguite e limiti

- **Stesso account.** Un altro processo dello stesso account può leggere la versione e lo stato, può sostituire il socket e può leggere o riscrivere l'evidenza; la verifica UID non lo distingue. La radice 0700 e il lock consultivo non coprono software dello stesso account che li ignora. L'identità dell'evidenza è dispositivo e inode: un riuso dell'inode da parte dello stesso account non è escluso, ed è parte dello stesso limite.
- **Finestra fra `bind` ed evidenza.** Se il processo muore dopo `bind` e prima che l'evidenza sia persistita, resta un socket di provenienza incerta: il riavvio lo preserva e fallisce, e la rimozione richiede un intervento esplicito del proprietario. Lo stesso vale per un residuo creato da una versione precedente a questo criterio. È il prezzo dichiarato del rifiuto conservativo.
- **Controllo e rimozione non atomici.** L'identità viene riletta immediatamente prima dell'`unlink`, per il socket e per l'evidenza, ma le due operazioni non sono atomiche: una sostituzione della voce fra il controllo e la rimozione resta teoricamente possibile per software dello stesso account, fuori perimetro.
- **Evidenza orfana estranea.** Un'evidenza senza socket con contenuto illeggibile o non riconosciuto non viene rimossa e richiede un intervento del proprietario, come un socket di provenienza incerta; la prova copre il contenuto estraneo, non un file reso illeggibile dopo la classificazione.
- **Due account reali.** I rifiuti per UID diverso o credenziali non leggibili sono provati con fixture che sostituiscono la sola lettura nativa; la verifica nativa è esercitata dallo stesso account, mentre il rifiuto fra account reali richiede un secondo utente e non è stato eseguito per questo canale.
- **Saturazione degli 8 slot.** Il comportamento delle connessioni eccedenti è definito nel codice ma non è coperto da una prova dedicata.
- **Backlog pieno.** Una sonda su un socket con coda di ascolto piena può non concludersi: diventa `AmbiguousEndpoint`, l'avvio è rifiutato senza rimozione e richiede un intervento manuale. La scelta è deliberata: meglio un rifiuto che una cancellazione incerta.
- **Uscita del ciclo di servizio.** Un errore di `accept` termina il processo con codice 1, ma nessuna prova forza nativamente quell'errore.
- **Scadenza dell'arresto ordinato.** L'uscita con 1 oltre i 10 secondi e l'errore di un passo non sono forzati nativamente: nessun thread dell'hub resta appeso in una prova. Sono provati i rami che si raggiungono senza modificare il codice di produzione — il secondo segnale, la voce estranea al posto del socket — e l'uscita ordinata entro la scadenza.
- **Windows.** L'uscita dal ciclo di accettazione con l'evento di risveglio dell'arresto ordinato non è stata compilata né eseguita in questa modifica: il target `x86_64-pc-windows-msvc` non è installato sulla macchina di sviluppo e il controllo per `x86_64-pc-windows-gnu`, installato, si ferma in `ring`, il cui script di compilazione richiede un compilatore C per Windows che non c'è ([windows-pipe.md](windows-pipe.md)). La prova `tests/admin_windows.rs` con `shutdown` resta da eseguire nella CI Windows.
- **Limite di percorso.** `sun_path` è 103 byte su macOS e 107 su Linux: radici più profonde non possono ospitare l'endpoint. Su Windows il nome della pipe ha un limite di 256 caratteri e non dipende dalla radice.
- **Windows: due account reali.** La DACL e il fallimento dell'impersonazione del client di un altro account non sono automatizzati: richiedono un secondo contesto di autenticazione, come TB-08 su Linux. La verifica della firma dell'eseguibile del server non è inclusa; il confronto di SID e percorso immagine è il confine dichiarato, con la finestra di riassegnazione del PID fra `GetNamedPipeServerProcessId` e `OpenProcess`.
- **Protezione su Linux senza `AT_SYMLINK_NOFOLLOW`.** `fchmodat` su Linux non implementa il flag: la modifica avviene dopo una classificazione della voce, che deve essere il socket dell'utente, e una rilettura di dispositivo e inode. Fra classificazione e modifica resta una finestra teorica per un processo dello stesso account, già fuori perimetro.
- **Durabilità e riavvio del sistema.** Il recupero del residuo è provato dopo `SIGKILL`, non dopo un riavvio o una perdita di alimentazione.
- **Esecuzione in CI.** La suite D5.1 è eseguita dal job macOS della matrice `rust` nel [run 46297097304](https://github.com/homun-app/totum-daemon/actions/runs/46297097304); con D5.2 le stesse suite girano anche sul job Ubuntu della matrice, con `sun_path` di 107 byte, nel [run 47086270128](https://github.com/homun-app/totum-daemon/actions/runs/47086270128). Windows esegue le suite del canale e della CLI nel job `windows-non-elevated`, con un account effimero standard. Restano non coperti gli altri limiti elencati sopra, in particolare il rifiuto fra due account reali per questo canale e la durabilità alla perdita di alimentazione.

## Cosa questo canale non fa

- Non espone sessioni, comandi remoti, pairing, biometria o autorizzazione operativa. Dal M2.3 il rapporto porta il riepilogo dell'hub — stati e conteggi, mai identificativi o contenuto di sessioni — letto da una cella in memoria. Dal D15 chiede l'arresto ordinato del processo con `shutdown`, servito a qualunque processo dello stesso account. Dal D16 legge i log redatti del daemon con `readLog`: codici e identificativi opachi, mai contenuto.
- Non legge il journal: la CLI non apre mai `journal.redb` e il daemon risponde con lo stato già in memoria.
- Non introduce un protocollo di rete, TCP, TLS o relay; `admin.sock` è raggiungibile solo dal filesystem dell'account e la named pipe solo dal namespace locale del sistema.
- Non crea identità, chiavi, impronte o token e non modifica lo stato persistito durante un'interrogazione.
- Su Windows non crea, sposta o rimuove oggetti del namespace delle pipe: un nome già occupato è un rifiuto e il canale non ha residui da recuperare.