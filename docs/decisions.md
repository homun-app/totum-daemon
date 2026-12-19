# Decisioni tecniche del daemon

Le sezioni registrano il contesto delle singole decisioni; per le evidenze di esecuzione correnti, inclusi i limiti superati dalle CI successive, vedere [ci-verification.md](ci-verification.md).


Registro pubblico delle decisioni che riguardano questo repository. Le decisioni valgono per gli incrementi D1 e D2, per i passi da P1 a P9 di D3, per P10-A, per D4, per D5.1 e D5.2, per D5.3 e per D6–D10 secondo la deroga AD-017; non fissano il futuro protocollo del prodotto.

## AD-001 — Codifica JSON UTF-8 per i contratti di lavoro A/C

**Data:** 26 novembre 2026. **Stato:** accettata per D2. **Ambito:** superfici A e C del crate `totum-contract`.

**Contesto.** Serviva una codifica semplice e motivata per envelope, payload, fixture e test, senza introdurre un protocollo stabile né vincolare l'app mobile o il relay. La specifica D2 richiede fixture leggibili e rivedibili, errori di decodifica distinti dagli errori applicativi e nessuna dipendenza non necessaria.

**Alternative valutate.**

- **CBOR** — binario compatto e standardizzato, ma fixture illeggibili senza strumenti e maggiore superficie di decodifica da verificare.
- **MessagePack** — compatto, ma stessa difficoltà di revisione e nessun vantaggio richiesto dagli obiettivi di D2.
- **Schema-first (Protobuf o simile)** — generazione di codice e toolchain aggiuntiva, contraria al perimetro di lavoro minimo e alla scelta di non fissare schemi stabili.
- **Formato binario artigianale** — massimo controllo, ma errori di parsing e manutenzione senza alcun beneficio dimostrato in questa fase.
- **JSON UTF-8, un documento per messaggio** — scelto: testuale, ispezionabile, verificabile con fixture statiche, senza generazione di codice.

**Decisione.** I messaggi A/C sono oggetti JSON UTF-8, uno per messaggio, con campi dell'envelope e del payload allo stesso livello. `serde` e `serde_json` realizzano serializzazione e parsing; i limiti di lunghezza e le regole di validazione sono espliciti nel crate.

**Conseguenze.**

- Le fixture sono leggibili e i test verificano valori decodificati, non soltanto round-trip.
- La rappresentazione è più grande di un formato binario: dimensione e prestazioni non sono state misurate e non sono un obiettivo di D2.
- I campi sconosciuti sono ignorati per le aggiunte minori; i tipi sconosciuti sono rifiutati.
- La decisione **non** fissa la codifica del futuro protocollo mobile o del relay, né un formato stabile di schemi o client.

**Revisione.** Da rivedere quando esistono misurazioni reali o requisiti di trasporto che giustifichino un formato binario.

## AD-002 — Ammissione di `serde` e `serde_json`

**Data:** 26 novembre 2026. **Stato:** accettata per D2. **Ambito:** dipendenze del workspace.

**Contesto.** La regola del repository preferisce la libreria standard e ammette dipendenze esterne soltanto se motivate, registrate e provenienti da fonti pubbliche. La codifica JSON richiede parsing e serializzazione robusti; scriverli a mano sarebbe una superficie di errore non giustificata.

**Decisione.** Sono ammesse `serde` (con la feature `derive`) e `serde_json`, dal registro pubblico di crates.io, insieme al loro albero:

`itoa`, `memchr`, `proc-macro2`, `quote`, `serde_core`, `serde_derive`, `syn`, `unicode-ident`, `zmij`.

Nessuna feature `preserve_order`: senza di essa le mappe JSON usano un ordine stabile per chiave. Non sono ammesse dipendenze di rete, crittografia o runtime asincrono. Lo stesso albero è ammesso come dipendenza di sviluppo di `totum-daemon`, dove serve soltanto al test di perimetro per leggere l'output di `cargo metadata`: non entra nei binari.

**Controlli.**

- `Cargo.lock` è incluso e build e test usano `--locked`.
- Il test `dependency_perimeter` interroga `cargo metadata` e accetta soltanto i pacchetti del workspace e i pacchetti approvati provenienti dal registro pubblico di crates.io. Verifica l'appartenenza al workspace, la posizione canonica dei pacchetti locali, i tipi di dipendenza normale, di sviluppo e di build e le sostituzioni di sorgente pertinenti; una crate locale fuori dal checkout fallisce anche se il nome è ammesso, e sorgenti Git, registri autenticati o privati falliscono. Il lockfile è controllato anche separatamente, perché da solo non distingue una crate del workspace da una copia esterna con lo stesso nome.
- Il workspace compila da un clone autonomo, senza credenziali.

**Alternative scartate.** Un parser JSON scritto a mano o una crate minima alternativa: più codice da verificare, stessa superficie di parsing e nessun vantaggio per il perimetro D2.

## AD-003 — Nome provvisorio del crate dei contratti

**Data:** 26 novembre 2026. **Stato:** accettata per D2. **Ambito:** struttura del workspace.

**Contesto.** Il crate pubblico dei contratti minimi ha bisogno di un nome coerente con la struttura proposta, senza impegnarlo come nome definitivo del protocollo.

**Decisione.** Il crate si chiama `totum-contract` ed è membro del workspace, con `publish = false`. Il nome e la forma dei tipi sono provvisori: i contratti sono strumenti di lavoro, non un protocollo stabile.

**Conseguenze.** Un'eventuale rinomina o ristrutturazione è una modifica coordinata di workspace, documentazione pubblica e riferimenti interni, e non richiede compatibilità con client esistenti, perché non ne esistono.

**Revisione.** Prima di qualunque pubblicazione di pacchetti o di un protocollo stabile.

## AD-004 — Dipendenze di piattaforma per D3 P1/P2 e lettura degli ACL

**Data:** 26 novembre 2026. **Stato:** accettata per D3 P1/P2; estesa il 27 novembre 2026 alle primitive di scrittura di P4, senza nuove dipendenze. **Ambito:** dipendenze del crate `totum-daemon` e lettura degli ACL effettivi.

**Contesto.** Il modulo `platform` deve verificare proprietario, tipo e protezioni di radice e antenati, creare directory con permessi imposti alla creazione, rifiutare collegamenti e reparse point e ancorare le operazioni. La libreria standard non offre né l'identificativo effettivo con le varianti `*at` in forma portabile, né il rilevamento del token elevato, né la creazione di directory con un descrittore di sicurezza esplicito. Gli ACL estesi di macOS non sono coperti da `rustix`.

**Decisione.** Sono ammesse, dal solo registro pubblico di crates.io, con feature ristrette e `publish = false`:

- `rustix` 1.1.6, feature `std`, `fs`, `process`, come dipendenza normale su Unix e come dipendenza di sviluppo su Unix: fornisce `openat`, `mkdirat`, `fstatat`, `fchmod`, `fgetxattr` e l'identificativo effettivo;
- `windows-sys` 0.61.2, feature `Win32_Foundation`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_Storage_FileSystem`, `Win32_System_Threading`, come dipendenza normale su Windows: fornisce token, descrittori di sicurezza, DACL, `CreateDirectoryW`, `CreateFileW` e le informazioni sull'handle;
- l'albero transitivo risolto dal lockfile: `bitflags`, `errno`, `libc`, `linux-raw-sys` dietro `rustix`, e `windows-link` dietro `windows-sys`;
- `serde` e `serde_json` restano dipendenze di sviluppo di `totum-daemon`, come in D2.

Gli ACL estesi di macOS sono letti con dichiarazioni `extern "C"` verso libSystem (`acl_get_fd_np`, `acl_get_entry`, `acl_get_permset_mask_np`, `acl_get_qualifier`, `mbr_uuid_to_id`, `acl_free`): nessuna crate aggiuntiva. Gli ACL POSIX di Linux sono analizzati direttamente dall'attributo `system.posix_acl_access`, con un parser puro provato su byte sintetici anche su macOS.

**Alternative scartate.**

- `exacl` e `posix-acl`: aggiungono una dipendenza e una superficie da verificare per codice comunque specifico di piattaforma; il parser richiesto è breve e verificabile.
- La crate `windows` completa: superficie e tempi di compilazione maggiori delle sole funzioni necessarie.
- Un parser JSON o un wrapper ACL scritto a mano senza dipendenze: perderebbe `openat`, l'identificativo effettivo e il token elevato, oppure richiederebbe FFI non verificate su ogni sistema.
- `tempfile`, `dirs`, `fs4`: non necessari in P1/P2; le directory di prova sono gestite dai test.

**Controlli.**

- `Cargo.lock` è incluso; build, test e `clippy` usano `--locked --offline`.
- Il test `dependency_perimeter` ammette i 18 pacchetti esterni approvati e verifica, per ogni dipendenza diretta dei pacchetti del workspace, la coppia e i tipi effettivi (normale, sviluppo, build); per le dipendenze fra pacchetti esterni verifica la coppia. Una crate non elencata, una coppia nuova o un tipo di dipendenza diverso falliscono il controllo. Il lockfile è verificato separatamente per sorgenti Git, percorsi e registri diversi da crates.io.
- `rustix` e `windows-sys` non entrano nei binari: sono usati soltanto dai moduli `platform` e `config`, che nessun percorso operativo chiama in P1/P2. Dal passo P4 il modulo `platform` usa le stesse feature per pubblicare un temporaneo senza sostituzione, sostituire una voce, rimuoverla, elencare la radice e sincronizzare file e directory (`renameat_with`, `renameat`, `unlinkat`, `readdir`, `fsync`, `fcntl_fullfsync` su Unix; `MoveFileExW`, `DeleteFileW`, `FindFirstFileW`, `FlushFileBuffers` su Windows).
- La toolchain resta 1.95.0; nessun MSRV è dichiarato.

**Limiti.** Il codice Windows è compilato per `x86_64-pc-windows-gnu` ma non eseguito. Il parser POSIX non è stato eseguito su Linux. Le chiamate libSystem usate sono quelle documentate per gli ACL estesi con maschera di permessi; un errore di lettura o un formato sconosciuto producono `UnverifiableProtection`, mai un permesso implicito.

**Revisione.** La radice è collegata all'avvio da P8 (AD-010). Da rivedere quando una prova reale su Windows o Linux richiederà API diverse.

## AD-005 — `serde` e `serde_json` come dipendenze normali per la configurazione

**Data:** 26 novembre 2026. **Stato:** accettata per D3 P3. **Ambito:** dipendenze del crate `totum-daemon`.

**Contesto.** Il passo P3 introduce il modulo `config` come libreria testabile: schema JSON v1, validazione rigorosa, riconoscimento dello schema futuro e classificazione in sola lettura di `config.json` e `config.json.prev`. La regola del repository preferisce la libreria standard e ammette dipendenze esterne soltanto se motivate, registrate e provenienti da fonti pubbliche. Fino a P1/P2 `serde` e `serde_json` erano dipendenze soltanto di sviluppo di `totum-daemon`, usate dal test di perimetro.

**Decisione.** `serde` con la feature `derive` e `serde_json`, dal registro pubblico di crates.io e con l'albero già ammesso da AD-002, diventano dipendenze normali di `totum-daemon`. Realizzano parsing e validazione della configurazione versionata: campi sconosciuti e duplicati rifiutati, tipi controllati, distinzione fra documento corrotto e schema futuro. Dal passo P8 entrano nel binario `totum-daemon` attraverso il percorso operativo, che apre lo `Store` sotto il lock; `totum` non li usa.

**Alternative scartate.**

- Un parser JSON scritto a mano: stessa superficie di parsing da verificare, senza alcun vantaggio e con errori più probabili.
- Un formato binario o TOML con una nuova dipendenza: fixture illeggibili o dipendenza aggiuntiva senza un requisito che le giustifichi.
- Validare i campi con `serde_json::Value` dopo il parsing: perderebbe il rifiuto dei campi duplicati e dei tipi, che è richiesto da P3.

**Conseguenze.**

- `Cargo.lock` non cambia contenuto: le due crate erano già risolte; cambia soltanto il tipo di dipendenza dichiarato per `totum-daemon`.
- Il test `dependency_perimeter` ammette per `totum-daemon` le coppie `serde` e `serde_json` come normali; `rustix` resta normale e di sviluppo su Unix, `windows-sys` normale su Windows. Ogni altra coppia o tipo fallisce.
- Restano valide le regole di AD-002: nessuna feature `preserve_order`, nessuna dipendenza di rete, crittografia o runtime asincrono, nessun albero fuori dal registro pubblico.
- La toolchain resta 1.95.0 e `publish = false` non cambia.

**Limiti.** Il codice di configurazione è eseguito soltanto su macOS; Windows e Linux non sono stati provati. La decisione non ammette altre dipendenze per il daemon.

**Revisione.** Aggiornata: il modulo `config` è collegato all'avvio da P8 (AD-010). Da rivedere quando i campi di dominio richiederanno un formato diverso da JSON.

## AD-006 — Scrittura, backup e durabilità della configurazione

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P4. **Ambito:** persistenza del modulo `config` e primitive di `platform` che la sostengono.

**Contesto.** P4 deve creare la configurazione a revisione 0, salvare le generazioni successive con un backup, sostituire il principale in modo atomico, recuperare dal backup e conservare il principale corrotto. Il piano D3 richiede che dopo la prima creazione `config.json` non sia mai assente, che un lettore veda sempre una generazione completa, che un errore prima del commit non modifichi il principale e che un errore dopo il commit non venga presentato come salvataggio fallito. Le API della libreria standard non offrono la pubblicazione senza sostituzione né la sincronizzazione di una voce di directory; `rustix` e `windows-sys` sono già ammessi con le feature necessarie (AD-004).

**Decisione.**

- Ogni generazione viene scritta in `.config.<pid>.<contatore>.tmp`, creato in modo esclusivo con modalità 0600, sincronizzato e poi rinominato. Il nome è l'unico riconosciuto dalla pulizia.
- Prima creazione: il temporaneo viene pubblicato su `config.json` soltanto se la destinazione non esiste (`renameat2`/`renameatx_np` con `RENAME_NOREPLACE`/`RENAME_EXCL`, `MoveFileExW` senza `MOVEFILE_REPLACE_EXISTING`). Una destinazione comparsa produce `AppearedDuringFirstRun` e nessuna sovrascrittura.
- Salvataggio: il backup viene **preparato per copia** in un secondo temporaneo e rinominato su `config.json.prev`; il principale non viene mai spostato. La sostituzione del principale con il temporaneo nuovo è il punto di commit.
- Recupero: il principale corrotto viene copiato in `config.corrupt.<epoch>.<contatore>` e lasciato al suo posto; i byte del backup vengono scritti in un temporaneo e sostituiscono il principale. `config.json.prev` resta la generazione recuperata e la revisione è quella del backup.
- Durabilità: `F_FULLFSYNC` su macOS, `fsync` su Linux, `FlushFileBuffers` su Windows; la directory viene sincronizzata solo su Unix. Su Windows `sync_directory` dichiara `Unsupported` e il commit è `CommittedNotDurable`.
- Un errore prima del commit è `Err` e garantisce che il principale è la generazione precedente. Un errore dopo il commit è `CommittedNotDurable`: il salvataggio è riuscito, la revisione avanza e non esiste un nuovo tentativo automatico.
- La pulizia rimuove soltanto i nomi `.config.<pid>.<contatore>.tmp`; ogni altro oggetto resta intatto.

**Alternative scartate.**

- Scrivere direttamente il principale: un arresto o un errore lascerebbe un file troncato e distruggerebbe l'unica generazione.
- Spostare il principale su `.prev` e pubblicare il nuovo: fra i due passi il principale sarebbe assente, contro il requisito di T18.
- Usare `fsync` da solo su macOS: non è sufficiente per la durabilità dichiarata; `F_FULLFSYNC` è la primitiva documentata.
- Affidarsi alla sincronizzazione della directory su Windows: nessuna API nella libreria standard o in `windows-sys` con le feature ammesse; la durabilità non viene dichiarata invece di essere simulata.
- Rimuovere o riparare il principale corrotto: la copia `config.corrupt.*` conserva l'evidenza e il principale non scompare in nessun momento.

**Conseguenze.**

- Il commit è osservabile: `Commit::Committed` con durabilità confermata, `Commit::CommittedNotDurable` senza. La revisione in memoria segue il commit.
- Dopo un errore nella sostituzione del principale, `.prev` può essere già stato aggiornato alla stessa generazione del principale: la coppia resta valida e il tentativo successivo la ricalcola.
- Nessuna nuova dipendenza: le funzioni usate appartengono alle feature già ammesse da AD-002 e AD-004.
- Identità e registro sono stati aggiunti da P7 (AD-009) e il collegamento all'avvio da P8 (AD-010). Il lock fra processi è stato introdotto da P5 (AD-007) e le migrazioni in avanti da P6 (AD-008).

**Limiti.** La durabilità non è stata provata con una perdita di alimentazione. Le API Windows sono compilate per `x86_64-pc-windows-gnu` ma non eseguite. `Store` serializza le operazioni della stessa istanza; l'esclusione fra processi cooperanti è aggiunta dal lock di P5 (AD-007), che non protegge da software che ignora il protocollo.

**Revisione.** Aggiornata da AD-007 per il lock di P5, da AD-008 per le migrazioni di P6 e da AD-010 per il collegamento all'avvio; da rivedere quando una prova reale su Windows o Linux richiederà API diverse.

## AD-007 — Lock esclusivo consultivo per radice di stato

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P5. **Ambito:** lock di istanza unica del modulo `platform` e costruzione di `config::Store`.

**Contesto.** P5 deve garantire che due istanze di Totum sulla stessa radice non leggano, classifichino o scrivano contemporaneamente lo stato. Il lock deve essere rilasciato anche alla morte del processo, non deve dipendere dal contenuto di un file o da un PID e non deve cancellare o sostituire il file al rilascio. La libreria standard di Rust 1.95 offre `File::try_lock` (stabile dalla 1.89): su Unix `flock` con `LOCK_EX | LOCK_NB`, su Windows `LockFileEx` con `LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY`. Il rilascio avviene alla chiusura del descrittore o alla terminazione del processo. Non serve alcuna nuova dipendenza.

**Decisione.**

- Il lock è il `flock`/`LockFileEx` esclusivo di `state.lock` nella radice verificata, acquisito con `platform::lock(VerifiedRoot)` senza attesa. `lock` consuma la radice e restituisce `LockedRoot`; un secondo detentore produce `PlatformError::AlreadyRunning`; nessun timeout, nessuna rimozione e nessuna interpretazione del contenuto o di un PID.
- `platform::LockedRoot` possiede insieme la directory ancorata e il descrittore del lock: il lock resta esclusivo finché l'oggetto è vivo e viene rilasciato alla chiusura dell'ultima open file description o alla morte del processo. L'identità è la directory ancorata (descrittore e inode su Unix, volume e indice del file su Windows), non il percorso nominale. Il rilascio non cancella né sostituisce `state.lock`; una nuova acquisizione riapre lo stesso file.
- Creazione e apertura del file usano le primitive verificate: su Unix `O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW` con modalità 0600 imposta, oppure apertura di un file esistente con `O_NOFOLLOW`, verifica di tipo regolare, proprietario, modalità e ACL, senza riparazione; su Windows `CreateFileW` con `CREATE_NEW`, condivisione completa per consentire alla seconda istanza di raggiungere `LockFileEx`, riapertura con `FILE_FLAG_OPEN_REPARSE_POINT` e verifica della DACL protetta. Un oggetto preesistente non sicuro è un rifiuto.
- `config::Store::open` richiede `LockedRoot` e lo trattiene per tutta la vita dello `Store`: classificazione operativa, pulizia dei temporanei e scritture avvengono soltanto sulla radice posseduta insieme al lock, e non esiste un percorso che separi il guard dalla radice o lo rilasci mentre lo `Store` resta utilizzabile. La classificazione in sola lettura di P3 resta separata e non scrive.
- La rivalidazione prima dei salvataggi resta: il lock coordina le istanze cooperanti, la rivalidazione rileva uno stato modificato da altri mezzi.

**Alternative scartate.**

- **File di lock per sola esistenza** (`O_CREAT | O_EXCL` come lock): un arresto lascerebbe il file e richiederebbe di interpretare PID o contenuto per distinguere un residuo da un detentore, esattamente ciò che il piano vieta.
- **File di PID con controllo `kill(pid, 0)`**: richiede di interpretare il contenuto, ha ambiguità di riuso del PID e non è portabile su Windows.
- **Timeout e rimozione dei presunti lock scaduti**: distruggerebbe il lock di un processo vivo lento o sospeso.
- **Solo rivalidazione senza lock**: lascia aperta la finestra fra rivalidazione e sostituzione del principale, già dichiarata in AD-006.
- **Crate `fs4`, `fd-lock` o simili**: superficie aggiuntiva per una funzionalità già offerta dalla libreria standard.

**Conseguenze.**

- Nessuna nuova dipendenza e nessuna modifica a `Cargo.lock`; il lock usa la libreria standard.
- `LockedRoot` e `Store` hanno ownership accoppiata: la radice e il lock sono lo stesso oggetto, quindi non si può classificare, pulire o scrivere su una radice diversa da quella bloccata, nemmeno con lo stesso percorso nominale, e il lock non può essere rilasciato mentre lo `Store` scrive, perché è un suo campo.
- Una seconda istanza può preparare e verificare il contenitore, ma prima dell'acquisizione non legge né modifica configurazione, backup o temporanei; l'esito è `AlreadyRunning`.
- `state.lock` resta nella radice dopo il rilascio: è un file vuoto o con contenuto arbitrario mai letto, creato 0600 o con DACL protetta e verificato a ogni acquisizione.
- Il rilascio segue la open file description, non il singolo `File`: duplicati con `try_clone` e descrittori ereditati da un processo figlio prima di `exec` trattengono il lock finché l'ultima copia non viene chiusa. Nei test il processo figlio forchettato crea una finestra transitoria; le prove coordinano l'avvio dei figli e le riacquisizioni con un mutex dedicato, senza serializzare l'intera suite, e la semantica è fissata dalla prova di libreria `the_lock_is_released_only_when_the_last_reference_is_closed`. Il daemon non crea processi, quindi la finestra non esiste nel percorso operativo.

**Limiti.** Il lock è consultivo, non obbligatorio: coordina le istanze di Totum che rispettano il protocollo, non software dello stesso account che lo ignora o che opera direttamente sui file. Il comportamento è eseguito su macOS; su Windows e Linux le prove del lock sono compilate ma non eseguite. Il caso di un `state.lock` posseduto da un altro utente è provato soltanto dove il cambio di proprietario è consentito (richiede privilegi) e non è stato eseguito su questa macchina. L'isolamento fra account reali è stato osservato soltanto dalla CI Linux (TB-08).

**Revisione.** Il lock è collegato all'avvio del processo da P8 (AD-010). Da rivedere quando una prova reale su Windows o Linux richiederà API diverse.

## AD-008 — Migrazioni della configurazione soltanto in avanti con schema v0 sintetico

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P6. **Ambito:** riconoscimento di una generazione con schema precedente, trasformazione verso lo schema v1 e persistenza sotto `LockedRoot`.

**Contesto.** P6 deve migrare una configurazione con schema precedente verso lo schema v1, conservando la generazione precedente nel backup e applicando la stessa semantica di commit di P4. Nessuna versione distribuita di Totum ha mai scritto uno schema precedente: senza un formato di prova il meccanismo non sarebbe verificabile, e un formato inventato non deve diventare una compatibilità storica implicita. La migrazione deve essere soltanto in avanti, mai un downgrade, e non può rendere ambigua la provenienza quando principale e backup hanno schemi diversi.

**Decisione.**

- Lo schema **v0 è esclusivamente sintetico** e non rappresenta un formato storico: è il documento esatto `{"schemaVersion":0}`, senza `revision` e senza altri campi. Qualsiasi altro contenuto con `schemaVersion` inferiore a 1 è corrotto e non viene mai migrato.
- Un documento di configurazione è sempre un **oggetto JSON**: array, scalari e `null` sono corrotti, mai una v1 né una sorgente migrabile. La forma è imposta prima di interpretare lo schema leggendo il primo carattere dopo lo spazio JSON bianco, senza un valore intermedio, quindi i campi duplicati restano visibili alla deserializzazione e vengono rifiutati.
- La revisione di uno schema v0 è implicitamente 0. La trasformazione pura `migrate_v0_to_v1` produce `{"schemaVersion":1,"revision":1}\n` con un incremento controllato: un overflow produce `MigrationRevisionOverflow` prima di ogni scrittura. Senza `revision` la revisione migrata non può collidere con o superare un backup v1 valido.
- La classificazione distingue la provenienza della generazione da migrare. Un principale v0 produce `MigrationRequired { source: Main }` quando il backup è assente, corrotto o v0; un backup v0 produce `MigrationRequired { source: Backup }` soltanto quando il principale è assente o corrotto. Un backup v0 accanto a un principale v1 valido resta riservato (`OlderSchema`) e non viene migrato. Un principale v0 accanto a un backup v1 valido produce `SchemaRegression`: migrare il principale scarterebbe una generazione più nuova.
- La persistenza riusa l'ordine di P4 sotto lo stesso `LockedRoot`: temporaneo della nuova generazione v1 creato, scritto e sincronizzato; secondo temporaneo con i **byte originali** della sorgente, sincronizzato e rinominato su `config.json.prev`; sostituzione atomica del principale come punto di commit; sincronizzazione della directory. Se la sorgente è il backup con un principale corrotto, il principale viene prima copiato in `config.corrupt.<epoch>.<contatore>` senza essere spostato. La sorgente non viene mai sovrascritta prima che la nuova generazione sia scritta e sincronizzata.
- Un errore prima del commit è un'operazione non commessa: la generazione sorgente e i file necessari al recupero restano intatti e i temporanei vengono rimossi. Un errore dopo il commit è `CommittedNotDurable`, non un errore di migrazione, e non esiste un nuovo tentativo automatico.
- `Store::save` non applica mai una migrazione: se la rivalidazione trova una generazione con schema precedente restituisce `MigrationRequired`. Una migrazione parte soltanto da `Store::open` dopo una decisione che la ammette. `MigrationSourceChanged` resta un rifiuto esplicito se la sorgente non è più quella classificata, anche se sotto un unico lock il caso non è raggiungibile.
- La pulizia dei temporanei del namespace riservato avviene prima della migrazione, come per prima creazione, stato normale e recupero.

**Alternative scartate.**

- **Schema v0 con una `revision`:** la revisione migrata (v0 + 1) potrebbe eguagliare o superare quella di un backup v1 valido, rendendo la regressione di schema non rilevabile o la migrazione non additiva. Un v0 senza revisione evita l'ambiguità e basta a provare il meccanismo.
- **Parsare prima in `serde_json::Value` e poi validare:** un valore intermedio perderebbe i campi duplicati e indebolirebbe il rifiuto. La forma si controlla sui byte, prima della deserializzazione, senza costruire valori.
- **Riconoscere qualunque `schemaVersion` inferiore e reinterpretarlo:** un documento sconosciuto verrebbe trasformato senza sapere cosa contiene. Solo il documento sintetico esatto è migrabile.
- **Migrare il backup anche quando il principale v1 è valido:** il backup rappresenta la generazione precedente e una migrazione al suo posto complicherebbe il recupero senza alcun beneficio.
- **Migrare dal principale accanto a un backup più nuovo:** scarterebbe una generazione più nuova; è un rifiuto.
- **Riscrivere la sorgente sul posto:** un errore o un arresto distruggerebbe l'unica copia prima del commit. Il backup riceve i byte originali prima della sostituzione.
- **Migrare durante un salvataggio:** mescolerebbe due decisioni e renderebbe più difficile distinguere un'operazione non commessa da un recupero o da una migrazione implicita.
- **Un comando diagnostico nel binario:** i punti di guasto restano interni alle prove; in P6 nessun percorso operativo era collegato e P8 collega soltanto l'apertura, non comandi di migrazione.

**Conseguenze.**

- Dopo la migrazione la riapertura trova il principale v1 e il backup v0 riservato: non esiste una seconda migrazione e la revisione è quella prodotta dalla trasformazione.
- Il backup conserva la generazione precedente con schema v0 in entrambe le provenienze; migrando dal backup, il principale corrotto resta anche in `config.corrupt.*`.
- Nessuna nuova dipendenza: la trasformazione e la persistenza usano solo `serde_json` già ammesso e le primitive di `platform`.
- Identità e registro sono stati aggiunti da P7 (AD-009) e il collegamento all'avvio da P8 (AD-010); restano fuori una catena di più schemi reali e qualunque migrazione all'indietro.

**Limiti.** Il formato v0 è sintetico e non potrà mai descrivere dati reali; il meccanismo ammette un solo salto. Le prove sono state eseguite su macOS; su Windows e Linux sono compilate ma non eseguite. La durabilità alla perdita di alimentazione non è provata: gli arresti simulati usano `abort` nei processi figli e non equivalgono a una perdita di alimentazione.

**Revisione.** Quando esisterà uno schema reale successivo al v1, quando la catena di migrazioni conterà più passi o quando una prova reale su Windows o Linux richiederà regole diverse.

## AD-009 — Formati minimi e prima inizializzazione di identità e registro

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P7. **Ambito:** formati persistiti di `identity.json` e `controllers.json`, classificazione e completamento della prima inizializzazione.

**Contesto.** P7 deve rappresentare lo stato persistito iniziale dell'identità e il contenitore vuoto del registro dei controller, fornire alla configurazione la coerenza dei due componenti e completare i soli file iniziali mancanti sotto il lock esclusivo. Non sono ammessi chiavi, impronte, token, pairing, autorizzazione, modifica dei grant, revoca, `resetIdentity` né uno schema delle future voci dei controller. Due file separati convivono con `config.json`, che già ha una generazione principale e un backup; il formato dei file di identità deve restare minimo, verificabile e incapace di confondere assenza, contenuto iniziale e contenuto futuro.

**Decisione.**

- **Due documenti separati e versionati.** `identity.json` contiene `{"schemaVersion":1,"state":"notInitialized"}` e `controllers.json` contiene `{"schemaVersion":1,"grantRevision":0,"controllers":[]}`, ciascuno con un solo a capo finale. `schemaVersion` è un intero e identifica il formato; ogni versione diversa da 1 è uno schema non compreso e viene rifiutata. In P7 non esistono migrazioni dei file di identità.
- **Nessuna revisione nei file di identità.** A differenza di `config.json`, non esistono generazioni, backup o recupero propri: la sola transizione ammessa in D3 è assente → iniziale, quindi una revisione non avrebbe un uso verificabile e introdurrebbe una compatibilità non necessaria. Il campo non esiste e non viene riservato.
- **Oggetti JSON con campi esatti.** Un documento deve essere un oggetto prima ancora di essere deserializzato: array, scalari e sequenze posizionali sono rifiutati. Campi sconosciuti, duplicati, mancanti, tipi errati e documenti troncati producono `InvalidDocument`. `controllers` è letto come array di valori JSON non interpretati perché il formato delle voci non esiste: un array non vuoto è un contenuto non iniziale, non un documento valido da correggere.
- **Contenuti non iniziali sono rifiuti.** Uno stato diverso da `notInitialized`, una `grantRevision` diversa da 0 o un registro non vuoto sono validi ma non ammessi in D3: `NonInitial`, nessun azzeramento, nessuna correzione, nessuna riscrittura. Un `controllers.json` corrotto o con schema futuro non diventa assenza e non viene rigenerato.
- **Stati tipizzati per la configurazione.** `identity::classify` produce per ciascun file `Absent`, `Initial`, `NonInitial` o `Unusable`; `Classification::coherence()` restituisce `config::CoherenceInput`. L'assenza resta distinta da un file iniziale presente e l'assenza è riconosciuta soltanto dall'esito dedicato `PlatformError::FileAbsent`. Le letture usano le primitive verificate, il limite di 64 KiB per file e il ricontrollo del percorso, senza seguire collegamenti o reparse point e senza riparare proprietario, modalità o ACL.
- **Prima inizializzazione soltanto sotto `LockedRoot`, con accesso esclusivo.** `identity::initialize` richiede `&mut LockedRoot`, l'oggetto che possiede insieme la radice ancorata e il lock esclusivo: la firma impedisce due chiamate concorrenti sulla stessa radice, quindi la pulizia dei temporanei non può rimuovere il temporaneo attivo di un'altra chiamata; radici diverse restano indipendenti e non esiste un lock globale. Dopo l'inizializzazione lo stesso `LockedRoot` può essere trasferito a `config::Store`. Classifica identità, registro, configurazione e backup prima di qualunque scrittura e completa soltanto i file mancanti: con configurazione e backup assenti e almeno un componente assente crea i file mancanti; con configurazione o backup presenti e un componente assente rifiuta lo stato incoerente; un contenuto non iniziale, inutilizzabile o una configurazione rifiutata bloccano ogni modifica. La configurazione non viene mai creata dal modulo.
- **Ordine e punti di commit per file.** Prima `identity.json`, poi `controllers.json`. Ogni file è scritto in un temporaneo esclusivo `.identity.<pid>.<contatore>.tmp` con modalità 0600, sincronizzato e pubblicato con una rinomina che non sostituisce la destinazione; la pubblicazione è il punto di commit di quel file, la sincronizzazione della directory ne conferma la durabilità e un suo fallimento produce `CommittedNotDurable` senza annullare il commit. La coppia non è atomica: un arresto fra i due file lascia uno stato parziale che il riavvio completa creando soltanto il file mancante, e nessun file iniziale già presente viene riscritto.
- **Nessuna sovrascrittura.** La pubblicazione senza sostituzione è essa stessa la garanzia: se la destinazione compare fra classificazione e rinomina, il file non viene toccato, la classificazione viene ripetuta entro un numero finito di cicli e un conflitto persistente produce `AppearedDuringInitialization`. `Startup::created` elenca i file effettivamente pubblicati e `InitError::created` quelli pubblicati prima di un guasto.
- **Namespace dei temporanei separato e pulizia limitata.** I temporanei di identità usano `.identity.<pid>.<contatore>.tmp` e la pulizia del modulo rimuove soltanto quel namespace: i temporanei `.config.*`, le copie di recupero, i file dell'utente e i nomi simili restano intatti. Il motore di persistenza della configurazione non viene duplicato: il modulo riusa le primitive verificate di `platform` e le stesse regole di pubblicazione e sincronizzazione già fissate per P4, non `Store` né i suoi file.
- **Nessuna dipendenza nuova.** I formati usano `serde` e `serde_json`, già ammessi per la configurazione; scrittura, rinomina, sincronizzazione e lock usano le primitive esistenti di `platform` e la libreria standard.

**Alternative scartate.**

- **Un solo file con identità e registro:** due componenti con cicli di vita diversi e una futura autorizzazione dei controller renderebbero ogni modifica del registro una riscrittura dell'identità, con un backup condiviso e una coerenza più difficile da esprimere.
- **Una revisione per file di identità:** non esiste una generazione precedente da distinguere e nessun consumatore della revisione; sarebbe un campo non verificabile.
- **Assenza e contenuto iniziale equivalenti:** nasconderebbe la differenza fra un profilo mai inizializzato e un profilo inizializzato, e renderebbe impossibile rifiutare una configurazione presente senza uno dei due file.
- **Scrivere la configurazione durante la prima inizializzazione:** mescolerebbe la decisione di P7 con la persistenza di P4 e creerebbe una configurazione senza passare dallo `Store` che la possiede.
- **Riparare o azzerare contenuti non iniziali:** in D3 non esiste un'identità reale né una migrazione; azzerare un contenuto futuro o sconosciuto distruggerebbe dati senza una regola.
- **Coppia atomica con due temporanei e due rinomine in sequenza:** la seconda rinomina può fallire dopo la prima, quindi l'atomicità non sarebbe reale e la promessa sarebbe falsa. L'ordine con ripresa idempotente è verificabile.
- **Temporanei condivisi con `.config.*`:** la pulizia di un modulo potrebbe rimuovere un temporaneo dell'altro, soprattutto durante un arresto; namespace separati rendono la pulizia locale e sicura.
- **Riusare `config::Store` per scrivere identità:** la configurazione ha revisioni, backup e recupero che i file di identità non hanno; riusarla imporrebbe un formato e una semantica non voluti.
- **Generare chiavi o impronte per «inizializzare davvero»:** fuori perimetro e senza una decisione su algoritmi, formati e protezione.

**Conseguenze.**

- `identity::classify` è in sola lettura e utilizzabile senza lock; `identity::initialize` è l'unico scrittore e richiede `&mut LockedRoot`, quindi l'esclusività è statica e non dipende da un mutex interno.
- La configurazione riceve stati tipizzati e resta l'unica proprietaria di `config.json`, del backup e delle migrazioni; l'identità non li modifica.
- Dopo la prima inizializzazione complete, una riapertura non scrive nulla e `Startup::created` è vuoto.
- Il collegamento all'avvio è stato aggiunto da P8 (AD-010); restano fuori pairing, autorizzazione dei controller, modifica dei grant, revoca, `resetIdentity`, migrazioni dei file di identità e lo schema delle voci future.

**Limiti.** Le prove sono eseguite su macOS; le prove d'integrazione compilano per `x86_64-pc-windows-gnu` ma non sono eseguite su Windows o Linux. I reparse point sono verificati soltanto in compilazione. Le ACL effettive e l'isolamento fra account sono stati osservati soltanto dalla CI (registro Windows e TB-08 Linux); un file posseduto da un altro account richiede privilegi e non è stato provato; un proprietario errato è un rifiuto per costruzione. La durabilità alla perdita di alimentazione non è provata: gli arresti simulati usano `abort` in processi figli, riconosciuto dal padre come `SIGABRT` su Unix e come il codice `fastfail` su Windows, mai come una qualunque uscita fallita. Il lock è consultivo e non protegge da processi che lo ignorano.

**Revisione.** Il modulo è collegato all'avvio da P8 (AD-010). Da rivedere quando esisterà un'identità reale da persistere, quando servirà una migrazione dei file di identità o quando una prova reale su Windows o Linux richiederà regole diverse.

## AD-010 — Avvio operativo del daemon e permanenza senza attesa attiva

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P8. **Ambito:** percorso operativo del binario `totum-daemon`, ordine di avvio, segnalazioni su standard error, permanenza del processo e terminazione.

**Contesto.** P8 collega per la prima volta i moduli `platform`, `identity` e `config` a un binario. Il processo deve preparare, bloccare e classificare la radice prima di qualunque lettura o scrittura dei documenti, completare la sola inizializzazione mancante, aprire lo `Store` e restare in esecuzione senza rete, canali, standard input o attesa attiva. Gli errori devono essere distinti dall'uso scorretto degli argomenti, un commit già avvenuto non deve essere presentato come un guasto, e la terminazione deve affidarsi al sistema operativo invece di installare gestori di segnale. Nessuna nuova funzionalità — listener, autostart, installer, servizio, adapter, pairing, crittografia o comandi diagnostici — è parte del passo. Il processo non deve essere avviato sul profilo reale durante le prove.

**Decisione.**

- **Argomenti prima dello stato.** `totum-daemon` valuta gli argomenti prima di qualunque accesso al file system. `--version` scrive `totum-daemon <versione>` su standard output ed esce con 0; qualunque altro argomento, compresi quelli in più dopo `--version`, produce un messaggio con l'argomento rifiutato e l'uso su standard error, esce con 2 e non tocca lo stato. Senza argomenti parte il percorso operativo.
- **Ordine unico e nessuna regola duplicata.** Il percorso operativo è `platform::state_root` → `platform::prepare_root` → `platform::lock` → `startup::open`. `prepare_root` verifica gli antenati, rifiuta l'esecuzione elevata, crea i soli componenti mancanti e ancora la radice; `lock` acquisisce il lock esclusivo senza attesa; `startup::open` chiama `identity::initialize(&mut LockedRoot)`, riclassifica identità e registro, ne richiede lo stato iniziale e apre `config::Store` con la coerenza aggiornata. Il binario non reimplementa classificatori, persistenza o controlli di sicurezza e distingue assenza, stato iniziale, contenuto non iniziale e stato incoerente tramite gli errori dei moduli.
- **Nessuna scrittura prima della classificazione completa.** Identità, registro, configurazione e backup vengono classificati prima di ogni modifica; solo i file iniziali mancanti vengono completati, prima `identity.json` e poi `controllers.json`, senza riscrivere quelli presenti e senza creare la configurazione. Lo `Store` è aperto soltanto dopo la riclassificazione, così prima esecuzione, caricamento normale, recupero dal backup e migrazione in avanti seguono le decisioni già fissate da P4 e P6, sotto lo stesso lock.
- **Segnalazioni senza confondere commit ed errore.** Prima esecuzione, recupero, migrazione, un backup inutilizzabile accanto a un principale valido e `CommittedNotDurable` sono riportati su standard error prima della riga di prontezza. Un commit effettuato senza durabilità confermata è descritto come operazione riuscita, non ritentata; un rifiuto è `avvio non riuscito: <causa>` con codice 1 e nessuna prontezza. Lo standard output del percorso operativo resta vuoto.
- **Proprietà per tutta la vita del processo.** Dopo la prontezza il binario sposta lo `Store` in una variabile viva fino alla terminazione, quindi la radice ancorata e il lock restano posseduti per tutta la durata del processo; non esistono comandi, richieste o percorsi che li rilascino.
- **Permanenza senza attesa attiva né canali.** Il processo attende con `std::thread::park()` in un ciclo che non termina, senza polling, timeout, socket, pipe, thread aggiuntivi o letture dello standard input. Un risveglio non richiesto riprende l'attesa.
- **Terminazione predefinita del sistema.** Non vengono installati gestori di segnale. Su Unix `SIGTERM`, `SIGINT` e gli altri segnali letali chiudono il processo con la semantica predefinita; su Windows la chiusura della console o del processo ha lo stesso effetto. In entrambi i casi il sistema operativo rilascia il lock e `state.lock` non viene cancellato né riscritto: un nuovo avvio riapre lo stesso file.
- **Prove con processi figli e radici temporanee.** Le prove d'integrazione avviano il binario reale con le variabili di profilo (`HOME` su macOS, `HOME` e `XDG_STATE_HOME` su Linux, `LOCALAPPDATA` su Windows) puntate a directory temporanee sotto `target/`, attendono la prontezza con un limite di tempo, raccolgono l'esito e terminano il figlio, con pulizia garantita. Le prove di P8 verificano prima esecuzione e riavvio senza riscritture, stati iniziali parziali, rifiuti, recupero, migrazione, esclusione della seconda istanza e riacquisizione del lock, assenza di stato per `--version` e per l'uso scorretto, prontezza solo dopo il successo e nessun socket di rete aperto dal processo residente. I test D1 che prevedevano l'uscita immediata sono stati rimossi, mantenendo coperti versione e uso scorretto.
- **`totum status` invariato.** La CLI `totum` conserva il comportamento D1: dichiara che il collegamento al daemon non è implementato e non esegue controlli.

**Alternative scartate.**

- **Valutare gli argomenti dopo l'apertura dello stato:** un `--version` o un errore d'uso creerebbe o modificherebbe file, contro il requisito che gli argomenti siano valutati prima di qualunque accesso.
- **Duplicare nel binario classificazione, recupero o migrazione:** due implementazioni delle stesse regole divergerebbero e renderebbero ambigua la provenienza di un commit.
- **Completare i file di identità dopo l'apertura dello `Store`:** la configurazione riceverebbe una coerenza non aggiornata e la prima esecuzione potrebbe essere rifiutata per uno stato che il passo stesso può completare.
- **Uscire dopo la prontezza o restare con un ciclo di attesa attiva:** un'uscita immediata non è un daemon; un ciclo con `sleep`, polling o timeout consuma risorse e introduce una semantica di arresto non richiesta.
- **Leggere lo standard input per restare vivi:** legherebbe la vita del processo a un canale che il perimetro esclude e impedirebbe l'avvio da un servizio senza terminale.
- **Installare gestori di segnale o un percorso di arresto ordinato:** aggiungerebbe una responsabilità di arresto, una stampa di chiusura e una garanzia sul rilascio che il sistema già fornisce alla morte del processo.
- **Aprire un socket locale per dimostrare che il processo è vivo:** introdurrebbe rete e un canale fuori perimetro; la liveness si verifica dal file system e dai descrittori del processo.
- **Un nuovo comando `totum-daemon run` o opzioni di avvio:** non aggiunge nulla al comportamento richiesto e simulerebbe funzionalità future.
- **Una dipendenza per il daemon o per l'attesa:** la libreria standard copre argomenti, thread e attesa; nessuna dipendenza nuova è ammessa.

**Conseguenze.**

- L'avvio è deterministico: gli stessi controlli e lo stesso ordine di P1–P7, un solo punto di prontezza e nessuna scrittura dopo un rifiuto.
- Il processo residente trattiene radice e lock: una seconda istanza fallisce con `AlreadyRunning` finché la prima è viva, e la riacquisizione riesce dopo la terminazione.
- Un commit riuscito con durabilità non confermata resta un successo segnalato; un errore prima del commit non produce prontezza.
- Nessuna nuova dipendenza e nessuna modifica a `Cargo.lock`; il binario usa la libreria standard, `platform`, `identity`, `config` e `startup`.
- Restano fuori: autostart, installer, servizio di sistema, hub operativo, listener, adapter, pairing, crittografia, protocollo mobile o relay e qualunque comando che simuli funzionalità future.

**Limiti.** Le prove sono eseguite su macOS. Il percorso operativo non è stato eseguito su Windows o Linux: la compilazione per `x86_64-pc-windows-gnu` è verificata, l'esecuzione no. La terminazione è provata con `SIGTERM` su macOS; la chiusura della console Windows non è stata eseguita. L'assenza di socket è verificata con `lsof` quando disponibile, non come garanzia del sistema. Le ACL effettive e l'isolamento fra account sono stati osservati soltanto dalla CI; un `state.lock` posseduto da un altro account non è stato provato. La durabilità alla perdita di alimentazione non è provata. La CI del repository è stata eseguita, ma non è ancora verde.

**Revisione.** Quando si aggiungerà un arresto ordinato, un servizio di sistema o un listener, o quando una prova reale su Windows o Linux richiederà una semantica di terminazione diversa.

## AD-011 — Avvio automatico per account come primitive di libreria

**Data:** 27 novembre 2026. **Stato:** accettata per D3 P9. **Ambito:** primitive di stato, registrazione e rimozione dell'avvio automatico per account, senza attivazione e senza comandi.

**Contesto.** P9 deve rendere registrabile l'avvio del daemon al prossimo accesso dell'utente con tre meccanismi per account, senza avviare il processo, senza caricare servizi, senza scrivere configurazioni di sistema e senza dipendere da strumenti esterni. Gli oggetti convivono con file che l'utente o altri programmi possono aver creato: la registrazione deve essere idempotente, lo stato in sola lettura, la rimozione limitata agli oggetti riconosciuti come propri e ogni collisione deve essere un rifiuto esplicito. La presenza di una registrazione non dimostra che il daemon sia attivo o che partirà: la prova di un accesso reale e l'attivazione appartengono a P10. Le prove non devono toccare il profilo reale.

**Decisione.**

- **Un meccanismo per piattaforma, tutti per account.** macOS usa un Launch Agent in `$HOME/Library/LaunchAgents/app.homun.totum.daemon.plist` con `Label` `app.homun.totum.daemon`, `ProgramArguments` di un solo elemento e `RunAtLoad` vero, senza `KeepAlive`, senza `StandardOutPath`, `StandardErrorPath`, `WorkingDirectory` o altri campi. Linux usa l'unità utente `$XDG_CONFIG_HOME/systemd/user/totum-daemon.service` (oppure `$HOME/.config/systemd/user/...`) con `WantedBy=default.target` e un collegamento relativo `default.target.wants/totum-daemon.service` → `../totum-daemon.service`. Windows usa il valore `app.homun.totum.daemon` di tipo `REG_SZ` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Il nome `app.homun.totum.daemon` è provvisorio come il resto dei contratti di lavoro.
- **Nessuna attivazione e nessuno strumento di sistema.** Il modulo non esegue `launchctl`, `systemctl`, `systemd-analyze`, `reg.exe` o processi esterni, non chiama `launchctl load`, non abilita l'unità, non esegue il daemon, non avvia la sessione utente e non modifica linger, logout o impostazioni di sistema. La registrazione è soltanto la scrittura dell'oggetto previsto; il caricamento al prossimo accesso è responsabilità del sistema e non è verificato qui. Su Linux la disponibilità di systemd è stimata con l'esistenza di `/run/systemd/system`, la stessa condizione di `sd_booted()`, registrata nel `Layout` al momento della costruzione.
- **Stato in sola lettura con quattro esiti.** `status()` restituisce `Registered { program }` quando l'oggetto è presente, riconosciuto come proprio e con un programma valido; `Absent` quando l'oggetto o la directory non esistono; `Incompatible { detail }` quando esiste un oggetto con nome previsto ma contenuto, tipo, proprietario, modalità o collegamento diversi da quelli attesi; `Unavailable { detail }` quando il meccanismo non è disponibile (Linux senza systemd, o `RunKey` su una piattaforma non Windows). `Registered` non significa attivo né caricato: descrive soltanto l'oggetto su disco o nel registro. Lo stato non crea directory, non ripara protezioni e non segue collegamenti arbitrari.
- **Formati minimi, riconoscimento rigoroso.** Il plist e l'unità sono generati da modelli fissi con il solo percorso del programma interpolato; la lettura accetta soltanto il documento identico alla codifica canonica del programma riconosciuto. Un plist con `Label` diversa, `RunAtLoad` falso, `KeepAlive`, argomenti aggiuntivi, campi extra o una resa non canonica del testo non è proprio. Un'unità con direttive aggiuntive, `ExecStart` diverso o un percorso non riconosciuto non è propria. Sul registro un valore `REG_SZ` è letto come testo letterale e rianalizzato con la stessa codifica; un tipo diverso, compreso `REG_EXPAND_SZ`, è incompatibile. Protezioni non ammesse della chiave `Run` o di un suo antenato rendono lo stato `Incompatible` senza modifiche; una chiave assente resta `Absent`. Non esiste una modalità «quasi proprio»: o il documento coincide con quello che il modulo scriverebbe per quel programma, o è estraneo.
- **Percorso assoluto, nessun argomento, nessun segreto.** Il programma è un percorso assoluto, non la radice, senza separatore finale, senza componenti `.` o `..`, in UTF-8 e senza caratteri di controllo. Non è ammesso alcun argomento, variabile, comando shell, segreto o token. Un percorso non rappresentabile in sicurezza per il formato scelto produce `NotRepresentable` prima di qualunque scrittura.
- **Codifica per formato.** Nel plist il percorso è il solo testo dell'elemento `ProgramArguments` e viene codificato con le entità XML per `&`, `<`, `>`, `"` e `'`. Nell'unità systemd `ExecStart` non passa da una shell: il primo argomento è racchiuso fra virgolette doppie, preceduto dal prefisso `:` documentato da `systemd.service(5)`, con escape di `\` e `"`. Il prefisso imposta `EXEC_COMMAND_NO_ENV_EXPAND` in `config_parse_exec` (`load-fragment.c`), e il percorso ufficiale di esecuzione salta `replace_env_argv` quando il flag è presente (`exec-invoke.c`): `$HOME`, `${HOME}` e `$$` restano letterali e non vengono espansi. I specificatori `%` vengono invece risolti lo stesso (`unit_path_printf`), quindi una percentuale letterale resta codificata come `%%`. Il parser interno riconosce soltanto la forma con il prefisso `:` e rifiuta quella senza. Nel registro il valore è `REG_SZ`, che Windows non espande: `%` e `$` restano letterali e non viene usato `REG_EXPAND_SZ`; il percorso è racchiuso fra virgolette solo se contiene spazi o tab, con la codifica degli argomenti di MS C, e la riga completa è limitata a 260 unità UTF-16. Un percorso con virgolette doppie non è rappresentabile nel registro e viene rifiutato invece di essere approssimato.
- **Registrazione idempotente con risultato esplicito.** `install(&Path)` classifica prima di scrivere e restituisce `InstallReport { program, entry, link, durability }`: `Created`, `Updated`, `Unchanged` o `NotAttempted` per l'oggetto principale, lo stesso per il collegamento systemd, e `Durability::{Unknown, Confirmed, NotConfirmed}`. Un secondo `install` con lo stesso programma non riscrive l'oggetto e riporta `Unchanged` con durabilità `Unknown`; un oggetto proprio con un programma diverso viene sostituito con `Updated`; un oggetto estraneo o incompatibile non viene toccato e produce `IncompatibleObject`.
- **Nessuna sovrascrittura e controllo fra classificazione e scrittura.** Le scritture riusano le primitive ancorate di `platform`: temporaneo esclusivo 0600, sincronizzazione del file, pubblicazione che non sostituisce per un oggetto assente e sostituzione atomica per un oggetto riconosciuto come proprio. Prima della sostituzione l'oggetto viene riclassificato e il contenuto precedente confrontato con quello appena letto: se cambia, l'operazione si ferma con `ChangedDuringRegistration` e non sovrascrive il lavoro altrui. Un oggetto comparso fra assenza e pubblicazione produce lo stesso rifiuto.
- **Collegamento systemd riconosciuto senza seguirlo.** Il collegamento in `default.target.wants` è proprio se è un collegamento simbolico posseduto dall'utente corrente e il suo testo è esattamente `../totum-daemon.service` oppure il percorso assoluto dell'unità. Il testo viene letto con `readlinkat` e non viene mai seguito per leggere o modificare la destinazione. Non esistendo una sostituzione atomica di collegamento nelle primitive disponibili, un collegamento proprio con testo diverso non viene sostituito: è `IncompatibleObject`. Un collegamento inatteso o posseduto da altri è un rifiuto.
- **Directory: creare solo ciò che manca, verificare il resto.** Le directory mancanti del percorso (per esempio `~/Library/LaunchAgents`, `systemd/user`, `default.target.wants`) vengono create con modalità 0700 e verifica delle ACL; le directory già presenti non vengono mai modificate, ma devono appartenere all'utente corrente e non essere scrivibili da gruppo o altri. Una directory con protezioni errate produce `UnsafeObject` e resta invariata. Su Windows il registro non richiede elevazione, ma l'appartenenza a `HKCU` non sostituisce la verifica delle protezioni descritta sotto; un processo elevato viene rifiutato come già avviene per la radice di stato.
- **Protezioni della chiave `Run` verificate sugli handle effettivi.** L'appartenenza a `HKCU` e il successo di `RegOpenKeyExW` non dimostrano che altri account standard non possano modificare la chiave. Prima di ogni scrittura o eliminazione il backend legge proprietario e DACL effettivi dell'handle scrivibile della chiave `Run` e degli antenati `Software`, `Software\Microsoft`, `Software\Microsoft\Windows` e `Software\Microsoft\Windows\CurrentVersion`, e li ricontrolla subito prima della modifica. Una DACL assente, un proprietario diverso dall'account corrente, SYSTEM o `BUILTIN\Administrators`, una voce consentita a un altro titolare con diritti di modifica o sostituzione, o una voce di tipo non interpretabile sono un rifiuto `UnsafeObject`; le voci inherit-only, Denied, Audit e Alarm non concedono diritti. La decisione è pura in `autostart::registry` e provata con dati sintetici e un backend di prova. Lo stato applica la stessa politica in sola lettura: una registrazione presente sotto un antenato non sicuro è `Incompatible`, con la diagnosi dell'antenato, mentre una chiave assente resta `Absent` senza valutare protezioni di oggetti inesistenti. La creazione usa un descrittore di sicurezza esplicito (proprietario corrente, DACL protetta con accesso completo al solo account corrente, SYSTEM e amministratori) e richiede `REG_CREATED_NEW_KEY`: una chiave comparsa o scomparsa fra classificazione e scrittura produce `ChangedDuringRegistration`. La chiave condivisa non viene riparata e gli altri valori non vengono toccati; il valore viene riconfrontato con lo snapshot prima di essere scritto o eliminato.
- **Rimozione esplicita e simmetrica.** `remove()` elimina soltanto oggetti riconosciuti come propri, prima il collegamento e poi l'unità, oppure il file o il valore; un secondo `remove()` riporta `AlreadyAbsent` e non è un errore. Un oggetto estraneo o incompatibile non viene mai cancellato. La directory condivisa `default.target.wants` non viene rimossa; le directory create dal modulo non vengono rimosse da `remove()`, che si limita agli oggetti di Totum.
- **Risultati parziali senza falsi successi.** Su systemd l'unità viene scritta prima del collegamento. Se il collegamento non può essere creato, `install` restituisce `InstallFailure` con `entry: Created` o `Updated`, `link: NotAttempted` e l'errore; lo stato successivo è `Incompatible` perché l'unità esiste senza collegamento, e un `install` ripetuto completa il solo collegamento. Un commit con sincronizzazione della directory non riuscita è riportato come `NotConfirmed` senza annullare l'oggetto.
- **Nessuna dipendenza nuova oltre una feature.** Il modulo usa la libreria standard, `platform`, `serde`/`serde_json` solo dove già presenti e `windows-sys` per il registro; la feature `Win32_System_Registry` viene aggiunta all'elenco già ammesso. Non vengono introdotti comandi CLI, collegamenti all'avvio del binario, installer, servizi o modifiche alla CI.
- **Prove isolate.** Le prove usano `Layout` espliciti con directory temporanee sotto la directory temporanea di sistema e non scrivono mai `~/Library/LaunchAgents`, `~/.config/systemd/user` o il registro del profilo reale. La disponibilità di systemd è iniettata per provare anche il caso non disponibile su macOS. Il backend del registro Windows è compilato per `x86_64-pc-windows-gnu` ma non eseguito; nessun login reale è stato verificato.

**Alternative scartate.**

- **Invocare `launchctl` o `systemctl` per caricare e abilitare:** attiverebbe la sessione corrente e renderebbe la registrazione dipendente da strumenti e da uno stato esterno, contro il requisito di non attivare nulla.
- **Un servizio di sistema o un'installazione con privilegi:** fuori perimetro, richiederebbe elevazione e cambierebbe il modello per account.
- **`KeepAlive` o riavvio automatico nel plist:** il piano richiede `RunAtLoad` senza `KeepAlive`; un riavvio automatico introdurrebbe una politica di supervisione non decisa.
- **`REG_EXPAND_SZ` per il valore di avvio:** espanderebbe `%` e `$` e cambierebbe il significato di un percorso legittimo; il valore deve restare il percorso letterale.
- **Considerare sufficiente l'appartenenza a `HKCU` o il successo di `RegOpenKeyExW`:** una DACL permissiva o un proprietario diverso possono permettere a un altro account di sostituire il valore; la verifica deve riguardare le protezioni effettive e i diritti che consentono di modificare o sostituire la chiave.
- **Riparare la DACL della chiave `Run`:** è una chiave condivisa con altri valori e una riscrittura cambierebbe oggetti non creati dal modulo, nascondendo una manomissione; una protezione non conforme è un rifiuto.
- **Raddoppiare `$` in `ExecStart`:** senza il prefisso `:` un dollaro letterale si scrive `$$`, ma con `EXEC_COMMAND_NO_ENV_EXPAND` la sostituzione non avviene e `$$` arriverebbe al processo come due dollari, cambiando il percorso richiesto. Il prefisso documentato e il testo letterale sono la forma corretta.
- **Scrivere un comando con argomenti o una riga di shell:** il daemon non ha argomenti in P9 e una shell introdurrebbe quoting, injection e dipendenze non volute.
- **Seguire il collegamento `default.target.wants` per verificare l'unità:** permetterebbe a un collegamento estraneo di far leggere o modificare un percorso arbitrario; il testo del collegamento è sufficiente a riconoscere quello previsto.
- **Sostituire un collegamento proprio con testo diverso:** non esiste una primitiva atomica di sostituzione del collegamento e una sequenza rimuovi-crea lascerebbe una finestra senza collegamento; il caso è un rifiuto esplicito.
- **Riparare modalità o proprietario di oggetti e directory esistenti:** nasconderebbe una manomissione e cambierebbe oggetti non creati dal modulo.
- **Rimuovere le directory create dal modulo:** una directory condivisa può contenere altri oggetti e la rimozione non è necessaria per annullare la registrazione.
- **Riconoscere come proprio qualunque documento con il `Label` o il nome del valore:** il contenuto potrebbe essere stato modificato da altri; il confronto canonico evita di sovrascrivere configurazioni estranee.
- **Dichiarare `Registered` come «daemon attivo»:** la presenza di un oggetto non dimostra che il sistema lo abbia caricato o che il daemon sia in esecuzione.

**Conseguenze.**

- `autostart::{install, status, remove}` sono API di libreria pure rispetto al processo: non avviano il daemon e non sono collegate all'avvio del binario né a un comando CLI.
- La registrazione è ripetibile senza duplicati e la rimozione è ripetibile senza errori; ogni collisione è un rifiuto che lascia intatto l'oggetto esistente.
- Su Windows la chiave `Run` viene creata soltanto con protezioni imposte e verificate, e una chiave preesistente non conforme è un rifiuto; su systemd l'unità conserva il percorso letterale e il prefisso `:` è parte della forma riconosciuta.
- I risultati parziali di systemd sono espliciti e una registrazione interrotta può essere completata da una chiamata successiva.
- Restano fuori: attivazione della sessione, caricamento, verifica di un login reale, installer, servizio di sistema, comandi CLI, rete, adapter, pairing e qualunque modifica alla CI.
- Il perimetro delle dipendenze cambia solo per la feature `Win32_System_Registry` di `windows-sys`; il test del perimetro continua a passare senza nuove crate.

**Limiti.** Le prove sono eseguite su macOS con directory temporanee. Il backend del registro Windows è stato eseguito nella CI del 27 novembre 2026 (`registry-windows`, run 46010768568): le prove hanno letto le DACL, creato una chiave con descrittore protetto e scritto in `HKCU` di una sottochiave isolata. La politica delle protezioni resta provata anche con dati sintetici e un backend di prova. Il backend systemd è lo stesso codice Unix usato per il Launch Agent ed è provato con disponibilità iniettata, e `systemd-analyze` ha verificato il documento nella CI Linux; non è stato eseguito oltre l'analisi, quindi non sono verificati `sd_booted()`, il caricamento dell'unità né l'avvio al login. La semantica del prefisso `:` e il salto di `replace_env_argv` sono verificati sul sorgente ufficiale di systemd (`config_parse_exec` e `exec-invoke.c`), non con un'esecuzione del servizio su Linux. Nessun accesso reale è stato provato: appartiene a P10. Le prove non scrivono mai il profilo reale e non dichiarano che il daemon parta al login. Le ACL effettive e l'isolamento fra account sono stati osservati soltanto dalla CI (registro Windows e TB-08 Linux); l'isolamento su macOS e Windows non è provato. La CI del repository è stata eseguita, ma non è ancora verde: la matrice Rust è fallita per tre cause corrette ma non rieseguite e il job `windows-non-elevated` si è fermato prima delle prove.

**Revisione.** Da rivedere quando P10 collegherà la registrazione all'avvio del binario o a un comando, quando si vorrà attivare o verificare il caricamento, quando cambieranno i formati di launchd o systemd, o quando una prova reale su Windows o Linux richiederà una regola diversa. Il nome `app.homun.totum.daemon` è provvisorio e va rivisto con l'identificativo definitivo del prodotto.

## AD-012 — Verifiche eseguibili di P1–P9 e attrezzatura di prova (P10-A)

**Data:** 27 novembre 2026. **Stato:** accettata per P10-A. **Ambito:** test, harness e job di verifica della CI. Modifica il limite di AD-011 «nessuna modifica alla CI» soltanto per i job di verifica introdotti qui.

**Contesto.** Il passo P10 richiede prove che P1–P9 non potevano eseguire: TB-08 con due account sulla CI Linux, il backend reale del registro su Windows e il formato systemd confrontato con il consumatore reale. L'autorizzazione di P10-A vieta funzionalità applicative nuove, account sul computer locale, modifiche alla chiave `Run` reale e attivazione di servizi. Serviva quindi una strategia di prova che non cambiasse il codice di produzione e che non dichiarasse eseguibile ciò che l'ambiente non consente. La revisione di questo passo ha inoltre imposto che l'harness non possa eliminare account preesistenti, che i verdetti non accettino un errore qualunque come un diniego e che la prova Windows misuri una creazione reale e non una rigenerazione.

**Decisione.**

- **Registro Windows: sottochiave isolata, percorso non iniettabile in produzione.** Le prove di libreria preparano `HKCU\Software\Homun\Totum\P10ATests\<pid>-<contatore>` creando **soltanto gli antenati** e pretendendo che la chiave manchi: è il backend a crearla, quindi `InstallChange::Created` corrisponde a `REG_CREATED_NEW_KEY` e la prova controlla la chiave realmente prodotta (proprietario, DACL presente, bandiera `SE_DACL_PROTECTED` esposta come `RegistrySecurity::protected`, soli titolari di policy, nessuna voce ereditata). Esercita poi stato, idempotenza, rifiuto di un valore estraneo e rimozione, e rimuove la sottochiave al termine. La prova del rifiuto è un caso separato che parte da una chiave già creata con la DACL di policy, così il backend la incontra preesistente: concede a `BUILTIN\Users` `KEY_SET_VALUE` sulla sola chiave di prova, confronta le protezioni lette prima e dopo l'alterazione e, se l'alterazione non è applicabile, dichiara l'ambiente su standard error e salta i verdetti invece di ripristinare ciò che non ha cambiato; se il ripristino fallisce, la sottochiave con l'ACE estraneo viene rimossa dall'impl Drop della prova. Il backend di produzione resta vincolato a `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` e non ha opzioni, variabili o bypass per cambiare percorso; il valore `Run` reale viene soltanto confrontato prima e dopo, mai scritto. La sottochiave è stata preferita a `HKLM` perché il token di prova non ha `WRITE_DAC` sulle chiavi di sistema e la prova del rifiuto non sarebbe eseguibile senza elevazione.
- **systemd: consumatore reale, sola analisi.** Due prove d'integrazione installano l'unità in una directory temporanea e la verificano con `systemd-analyze --man=no verify` quando lo strumento esiste: la prima con un percorso contenente spazi, `$HOME` e `100%` il cui eseguibile esiste, la seconda con l'esecuzione mancante, che deve essere rifiutata perché un'unità che punta a un binario inesistente non verrebbe mai usata. Le due prove condividono la stessa codifica, prodotta esclusivamente dal modulo. Non viene caricato, abilitato o avviato alcun servizio e il modulo applicativo continua a non invocare strumenti di sistema. Su macOS la prova si salta con un messaggio esplicito; in CI `TOTUM_REQUIRE_SYSTEMD_ANALYZE=1` rende l'assenza dello strumento un fallimento, così la verifica non può passare per omissione.
- **TB-08: solo ambiente dichiarata, account registrati.** L'harness `.github/scripts/tb08-linux.sh` applica i controlli d'ambiente prima di qualunque modifica, in quest'ordine: Linux, `TOTUM_TB08_CI=1`, `GITHUB_ACTIONS=true` o `CI=true`, `RUNNER_ENVIRONMENT=github-hosted`, poi root — il solo root non basta, e il job li trasmette attraverso `sudo env`. I nomi derivano dal commit; un account già esistente ferma la prova e **non viene mai terminato né rimosso**: solo gli account effettivamente creati, registrati come `nome:uid`, sono puliti, in modo idempotente e anche per `INT`/`TERM`/`HUP`. Home e antenati sono attraversabili per isolare la causa del rifiuto, lo stato vive nella home del primo account, e il secondo account tenta dodici operazioni fra lettura, elenco, scrittura, creazione, collegamento, rinomina, sostituzione, scambio di directory e modifica delle protezioni. Un diniego è accettato solo con il codice che lo strumento usa per un accesso negato — GNU `ls` esce 2 quando non riesce ad aprire una directory o un argomento, mentre `cat`, `touch`, `ln`, `mv`, `chmod` e la redirezione di bash escono 1 e usano 2 per l'uso scorretto — rifiutando timeout (124/125), mancata esecuzione (126/127) e segnali (≥128), **e** con il testo del kernel (`Permission denied`/`Operation not permitted`), preceduto da un controllo positivo sugli stessi oggetti di proprietà dell'esecutore: un errore dell'harness non è un diniego. Il secondo daemon è accettato solo con uscita 1, «avvio non riuscito», diagnosi di proprietario o protezioni, radice estranea nominata e nessuna prontezza. Il manifesto è confrontato con differenza unificata e una tabella a schermo elenca esito e motivazione di ogni caso. Un `--self-test` non privilegiato, invocato anche da `cargo test` con `tests/tb08_harness.rs`, ripete i verdetti con comandi simulati, comprese le regressioni per singolo strumento (GNU `ls` con uscita 2 e diagnosi del kernel valida; argomenti errati, percorso inesistente, timeout e crash non conclusivi) e prove di onestà (bersaglio leggibile e percorso inesistente), senza toccare account reali. `INT`, `TERM` e `HUP` sono provati in sottoprocessi dedicati con gli stessi comandi simulati: terminano con 130, 143 e 129, eseguono una sola pulizia e non lasciano proseguire alcuna operazione privilegiata, sia prima di qualunque creazione sia dopo una creazione parziale, dove viene rimosso solo l'account registrato.
- **CI: job aggiunti, matrice Windows ristretta alle prove senza stato.** `registry-windows` esegue le prove del registro, `systemd-linux` le due prove con `systemd-analyze`, `tb08-selftest` il self-test non privilegiato su macOS e Ubuntu, `tb08-linux` l'harness con due account effimeri tramite `sudo env` che propaga il contesto, `windows-non-elevated` le prove di stato con un account non elevato. Il job di spazi resta invariato; formato, `clippy` e build restano su tutti i sistemi. Su Windows però la matrice non esegue più le prove di stato, perché il runner è amministratore con UAC disabilitato e `platform::prepare_root` rifiuta correttamente un token elevato: esegue soltanto contratti, CLI e punti d'ingresso del daemon.
- **Windows non elevato: account effimero, token verificato, fasi separate.** Il job `windows-non-elevated` crea un account locale effimero non amministratore soltanto quando i controlli dichiarano un runner GitHub-hosted (`GITHUB_ACTIONS=true`, `RUNNER_ENVIRONMENT=github-hosted`, `GITHUB_RUN_ID` presente), con timeout e pulizia che rimuove account, profilo e albero di lavoro anche in caso di errore. Compilazione ed esecuzione restano fasi distinte: con l'account del runner `cargo test --no-run` compila la libreria e i cinque target di stato, `cargo build --bin totum-daemon` produce il binario reale e tutto avviene in un albero copiato su volume di sistema e protetto con `icacls`. Dopo la prova di rifiuto dell'elevazione, che deve precedere il cambio di proprietario perché la camminata degli antenati del runner vedrebbe altrimenti un proprietario estraneo, l'albero viene ceduto all'account di prova con `icacls /setowner`: `platform::prepare_root` esige che ogni antenato esistente appartenga all'utente corrente o a un principale di sistema, e le directory di prova sotto `target/` sono state create dal runner. I binari già compilati girano poi con l'account di prova tramite `Start-Process -Credential -LoadUserProfile`. Prima delle prove di stato uno script separato legge `GetTokenInformation(TOKEN_ELEVATION)` e confronta il SID dell'account con quello atteso: un token elevato, un'identità diversa o il ruolo di amministratore fermano il job, perché il nome del processo e la modalità di lancio non dimostrano nulla. Le prove di stato (`config`, `identity`, `lock`, `platform_windows`, `startup`, `totum_daemon`) girano con `--skip real_backend`, così le prove del registro restano nel solo job `registry-windows` sulla sottochiave isolata. La verifica che il daemon rifiuti l'esecuzione elevata resta separata e avviene prima, con il token elevato del runner: uscita 1, diagnosi esplicita e nessuna directory di stato creata.

**Alternative scartate.**

- **Provare la registrazione sul valore `Run` reale e poi ripristinarlo:** il ripristino non è garantito in caso di interruzione e un valore reale non è un oggetto di prova; la verifica del solo confronto lascia la chiave intatta.
- **Provare in `HKLM`:** richiede privilegi e non permette di costruire il caso di DACL modificabile da un altro gruppo senza elevazione.
- **Aggiungere al backend di produzione un percorso configurabile per le prove:** sarebbe un bypass disponibile anche in produzione; la sottochiave isolata si costruisce con le primitive esistenti e resta interna al test.
- **Invocare `systemctl --user start` o `enable` per verificare l'unità:** attiverebbe la sessione e violerebbe il divieto di attivazione; `systemd-analyze verify` analizza il documento senza caricarlo.
- **Saltare la prova systemd quando lo strumento manca, anche in CI:** renderebbe la verifica invisibile; la variabile di CI distingue il caso locale dal requisito.
- **Creare account effimeri su macOS o Windows per una prova locale:** vietato dall'autorizzazione e non necessario; l'account Windows esiste soltanto nella predisposizione del job su un runner GitHub-hosted isolato, e le prove manuali restano documentate come non eseguite.
- **Eseguire le prove di stato come amministratore e disattivare il controllo di elevazione nei test:** avrebbe nascosto il comportamento reale del prodotto e introdotto un bypass; la matrice esegue soltanto le prove che non toccano lo stato e il job dedicato usa un token non elevato verificato.
- **Presumere non elevato un processo lanciato in modo diverso:** `Start-Process`, un profilo ridotto o un nome diverso non cambiano il token; la prova legge `TOKEN_ELEVATION` e confronta il SID prima di eseguire.
- **Creare e rimuovere due nomi fissi nell'harness:** una collisione con un account preesistente avrebbe terminato processi e cancellato un account non creato dalla prova; il registro degli account realmente creati, con il loro uid, rende la pulizia limitata a questa esecuzione e ripetibile.
- **Accettare qualunque uscita non nulla come diniego o come rifiuto del daemon:** avrebbe contato come prove gli errori dell'harness (uso scorretto, comando mancante, crash, timeout); i verdetti richiedono invece un'uscita ammessa, il testo del kernel e, per il daemon, il codice operativo con la diagnosi pertinente.
- **Creare anche la chiave di prova prima di invocare il backend:** la prova avrebbe misurato una rigenerazione e non avrebbe potuto affermare `REG_CREATED_NEW_KEY` né le protezioni di una chiave nata dal descrittore di creazione.
- **Verificare solo che il nostro encoder si inverta:** non dimostrerebbe che il consumatore reale accetti il documento; la prova usa lo strumento ufficiale e confronta anche la forma canonica scritta a mano.

**Conseguenze.**

- Nessuna modifica al comportamento del binario, alle decisioni del modulo `autostart` o ai formati. Il codice condiviso cambia in un solo punto: `platform::RegistrySecurity` espone anche `protected`, valore già letto dal descrittore e prima scartato, usato dalle prove e da nessuna regola di sicurezza.
- Nessuna dipendenza nuova: le prove usano la libreria standard, `windows-sys` già ammesso e strumenti di sistema esclusivamente nell'harness.
- La seconda CI sul commit `70e064c` ([run 46020171656](https://github.com/homun-app/totum-daemon/actions/runs/46020171656)) ha superato 8 job su 10: la matrice Rust Windows e Linux è verde; macOS fallisce per un conflitto intermittente di lock nei test di migrazione; Windows non elevato verifica account, SID e token, ma va in timeout nella suite `config` e fallisce la rimozione dell’albero. La causa del timeout Windows resta da accertare. Le correzioni successive sono verificate soltanto in locale; dettagli e limiti in [ci-verification.md](ci-verification.md).
- L'isolamento fra account su macOS e Windows e il login reale sui tre sistemi restano procedure manuali e non sono dichiarati verificati.

**Limiti.** Le prove Windows dipendono dalle protezioni effettive di `HKCU\Software` sul runner e dalla disponibilità di `WRITE_DAC` sulla sola sottochiave di prova; se l'ambiente negasse l'alterazione, la prova dichiara l'ambiente e salta i verdetti; nella CI del 27 novembre 2026 l'alterazione era applicabile e il rifiuto basato sulla DACL è stato osservato dalla prova superata. TB-08 richiede `useradd`, `setpriv`, `runuser` e un filesystem che rispetti i bit Unix; non copre canali, login, ACL estese né processi dello stesso account, e i dinieghi derivati dalla proprietà non sono simulabili senza privilegi: il self-test copre la macchina dei verdetti, mentre l'isolamento reale è stato osservato dall'harness privilegiato nella CI Linux. Il target Linux non è installato nella toolchain locale, quindi i blocchi specifici di Linux sono compilati soltanto dalla CI. La prova che nega l'accesso a un secondo daemon su una radice altrui è, in locale, una prova di protezioni dello stesso account: il vero `WrongOwner` fra account è stato osservato dalla CI Linux. `systemd-analyze verify` controlla il documento e il percorso eseguibile, non il caricamento né l'avvio reale. Il job `windows-non-elevated` ha creato un account reale nel runner e osservato SID, token non elevato e scrittura nell’albero; la suite `config` è andata in timeout e la pulizia dell’albero è fallita, quindi né le suite di stato né la pulizia completa sono dichiarate verificate. La camminata degli antenati legge gli ACE senza risolvere l'ereditarietà: un profilo o una radice di fallback su Azure Files con un ACE `(M)` non ereditato per `Authenticated Users` farebbe fallire la preparazione con `AclViolation`; il job usa un albero su volume di sistema, ma il caso non è stato provato. La durabilità alla perdita di alimentazione resta non provata.

**Revisione.** Da rivedere quando la CI sarà completamente verde, quando una macchina Windows o macOS dedicata permetterà le prove manuali, o quando l'attivazione dell'avvio automatico e il login reale entreranno nel perimetro.

### Correzione dell’harness dopo la seconda CI

La coordinazione fra spawn e transizioni dei lock è condivisa fra i test di configurazione e identità nel solo modulo `cfg(test)` `test_support`. Si corregge il perimetro del mutex senza introdurre retry né modifiche al lock operativo. L’attesa dei processi Windows conserva i log anche al timeout e stampa avanzamento e metadati dei soli processi interessati; prima di cancellare l’account effimero, la sorgente viene rimossa con il suo token per rispettare le DACL del proprietario. Il self-test non privilegiato prova cattura, uscita e pulizia sintetica; cambio di account e ACL reali richiedono il prossimo run Windows. La causa del timeout resta da accertare. [Evidenze e limiti](ci-verification.md).

## AD-013 — Sostituzione Windows con lettori aperti

**Data:** 27 novembre 2026. **Stato:** accettata come correzione di D3 P4, autorizzata dall’utente. **Ambito:** `platform::replace_file` e prove di stato Windows.

**Evidenza.** La CI del commit `97b5d9d` ([run 46031117777](https://github.com/homun-app/totum-daemon/actions/runs/46031117777)) ha riprodotto errore 5 con un lettore tenuto aperto, anche se aperto con condivisione di eliminazione. È fallita anche la prova concorrente; grazie allo stop durante unwinding, la suite è terminata senza timeout. Le nuove regressioni di snapshot e stop sono passate su Windows.

**Decisione.** Usare `std::fs::rename` della toolchain già fissata a Rust 1.95.0, senza nuove dipendenze o feature. L’implementazione Windows prova `MoveFileExW` e, su accesso negato, apre la sorgente senza seguire reparse point e usa `SetFileInformationByHandle(FileRenameInfoEx)` con `REPLACE_IF_EXISTS | POSIX_SEMANTICS`. Non imposta il flag che ignora il solo attributo di lettura. Il cambio di API è nella libreria standard: non viene introdotto un ciclo di retry né una cancellazione preventiva. Validazione dei nomi, verifica della radice, mappatura degli errori, DACL e pubblicazione senza sostituzione restano invariate.

**Prove.** La regressione Windows mantiene un vecchio handle aperto durante la sostituzione: deve leggere la generazione precedente, mentre il nome pubblico deve aprire quella nuova e il temporaneo deve sparire. Si conserva anche la prova concorrente dei venti salvataggi. Le prove d’identità ora richiedono esplicitamente `CommittedNotDurable` su Windows e commit durevole su Unix, coerentemente con la sincronizzazione disponibile. Se Windows rifiuta la rinomina della directory con il lock vivo, la prova accetta soltanto gli errori 5/32, dimostra che il lock è ancora esclusivo e che la rinomina e la riacquisizione riescono dopo il rilascio; se la rinomina è consentita, resta il percorso della prova sull’ancoraggio. Nessun caso è ignorato.

**Limiti.** L’esito nativo Windows è confermato nel run 46033261562: sei suite passate, inclusa la regressione con lettore aperto; l’esito aggregato resta distinto dal successo di questo job. Non si dichiara un nuovo requisito minimo di Windows né supporto per filesystem non provati. Se il sistema non consente la sostituzione, l’errore resta esplicito e il principale non viene rimosso. Durabilità Windows, login reale e isolamento fra account su Windows/macOS restano non dimostrati.

**Fonti primarie:** [sorgente Rust 1.95.0, funzione rename](https://github.com/rust-lang/rust/blob/1.95.0/library/std/src/sys/fs/windows.rs#L1239), [Microsoft: FILE_RENAME_INFORMATION e semantica POSIX](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information).

## AD-014 — Primo modulo journal con redb

Il proprietario ha scelto redb per D4 il 28 novembre 2026. Il daemon ammette
`redb =5.0.0` dal registro pubblico, con le feature predefinite e il grafo
bloccato in Cargo.lock. redb gestisce le transazioni e il formato fisico.
Totum gestisce lo schema, i limiti e l'accesso al file. Il backend riceve
un file verificato da platform e possiede il LockedRoot fino alla chiusura.
Il grafo risolto aggiunge redb e riusa libc già presente.

Questo primo modulo offre append atomico a batch e lettura paginata per
sequenza. Il risultato di append conferma il commit redb. La durabilità
della pubblicazione iniziale del file è regolata dal contratto registrato in
AD-025. Un errore ritornato dal commit è classificato come esito
sconosciuto e richiede riapertura, senza ritentare automaticamente.

Restano da integrare epoch, snapshot e retention, aggiunti nel passo successivo descritto sotto. L'API del modulo è una base interna per questi passi.

### Integrazione con l'avvio e bootstrap recuperabile

**Data:** 28 novembre 2026. **Stato:** accettata come passo D4 successivo,
autorizzata dall'utente. **Ambito:** `platform::SharedRoot`, `journal`,
`config::Store::open_shared`, `startup` e il binario `totum-daemon`.

**Un solo lock, un solo consumatore per componente.** `LockedRoot::share`
produce `SharedRoot`, un `Arc<LockedRoot>` che trattiene insieme la directory
ancorata, il lock esclusivo e un registro interno degli occupanti.
`startup::open` consuma l'unico `&mut LockedRoot` per l'inizializzazione
dell'identità, poi lo converte in `SharedRoot` e lo cede per clonazione sia a
`Store::open_shared` sia a `Journal::open`: configurazione e journal hanno
accessi distinti alla stessa radice bloccata e il lock resta acquisito finché
l'ultimo `SharedRoot` è vivo. Il registro ha due slot, `Config` e `Journal`:
la seconda apertura dello stesso componente sulla stessa radice è
`ConfigError::AlreadyOpen` o `JournalError::AlreadyOpen` e avviene prima di
qualunque lettura o scrittura dei file, perché due istanze avrebbero mutex
indipendenti e non serializzerebbero le rispettive scritture. Lo slot viene
rilasciato dal `Drop` dell'occupazione (`RootClaim`), quindi una nuova apertura
riesce soltanto dopo la chiusura della precedente. Configurazione e journal
continuano a coesistere, ognuno nel proprio slot. Il backend del journal
trattiene il proprio `SharedRoot` per l'intera vita del database.
Il registro è per processo: fra processi resta decisivo il lock di
`state.lock`, provato con un secondo processo reale.

**Ordine del bootstrap** (`journal.redb` assente e nessun principale da
recuperare): elenco e rimozione dei soli residui del namespace riservato
`.journal.<pid>.<contatore>.tmp`; creazione del temporaneo con le primitive di
`platform` (0600, nessun collegamento, ACL verificate); apertura redb senza
controllo di integrità; transazione con `schema=1`, `last=0` e la tabella
`events` (nel primo passo; dal passo successivo il bootstrap scrive
`schema=2` con epoch, floor, tempi e snapshot, come descritto sotto); commit; chiusura del database; pubblicazione del temporaneo con
`publish_file`, che non sostituisce mai un oggetto esistente; conservazione del
nome; sincronizzazione della directory; riapertura del principale e validazione
dei metadati Totum. Il commit dello schema avviene sul temporaneo, quindi un
principale pubblicato è già valido e non esiste una finestra in cui
`journal.redb` è vuoto o parziale.

**Classificazione, schema futuro e corruzione.** Principale assente con
residui: bootstrap interrotto, i residui vengono scartati e il journal viene
ricreato (il commit del temporaneo non viene adottato). Principale assente senza
residui: prima esecuzione. Principale presente: la classificazione apre il
motore **in sola lettura**, che non ripara e non scrive; schema Totum successivo
a 1 produce `FutureSchema`, metadati mancanti o incoerenti e corruzione esterna
producono `Corrupt`. In entrambi i casi il file resta **identico byte per
byte** e la prova lo verifica confrontando i byte prima e dopo due tentativi. Un
principale vuoto è `Corrupt`: non autorizza alcun azzeramento. Un errore di
commit redb resta un esito sconosciuto e non viene ritentato. La rimozione dei
residui avviene soltanto con la radice bloccata e la pubblicazione non
sovrascrive mai un nome esistente: se `journal.redb` compare durante il bootstrap
l'esito è `AppearedDuringBootstrap`.

**Journal che richiede recovery.** Se l'ultimo commit non è leggibile senza che
redb ricostruisca il proprio stato, l'apertura in sola lettura restituisce
`RepairAborted` e il caso è distinto da schema futuro e corruzione. L'apertura
in scrittura esegue allora il ripristino di redb, poi la stessa convalida Totum
decide; `StartupKind::Existing { repaired: true }` e il binario riportano che
lo stato interno del motore è stato ricostruito. È l'unica mutazione prima della
convalida Totum e tocca soltanto struttura e allocatore redb: schema, posizione
ed eventi non vengono reinterpretati né riscritti. Se dopo il ripristino la
convalida Totum rifiuta lo schema o i metadati, il rifiuto segue quella
mutazione: è l'unico caso in cui un rifiuto non lascia il file byte-identico, e
riguarda un file che non era leggibile senza ripristino. Un journal chiuso in modo
ordinato non richiede ripristino; dopo una terminazione non ordinata il
ripristino è atteso e provato con un figlio reale che scrive un batch e si
interrompe senza chiudere.

**Durabilità.** Un commit confermato da redb è irreversibile una volta iniziato
il commit durevole. La pubblicazione è `Durable` solo se `platform` sincronizza
la voce di directory (`DirectorySync::Synced`). Su Windows `sync_directory`
restituisce `Unsupported`: la pubblicazione è `NotDurable`, il commit resta
avvenuto e l'esito non viene ritentato. Il binario riporta la distinzione senza
confonderla con un errore.

**Crash verificati.** Prima della creazione del temporaneo: nessun file oltre
`state.lock` e la riapertura è una prima esecuzione. Dopo la creazione e prima
del commit: un temporaneo nel namespace riservato, scartato alla riapertura.
Dopo il commit e prima della pubblicazione: temporaneo valido con schema, mai
adottato, scartato alla riapertura. Dopo la pubblicazione e prima della
sincronizzazione della directory: principale presente, riaperto come esistente;
la durabilità della voce resta quella dichiarata dalla piattaforma.

**Prove.** Modulo `journal::tests` con punti d'arresto deterministici attivi
solo in `cfg(test)` e un figlio reale interrotto per ciascuno; schema futuro
rifiutato due volte con byte identici; principale corrotto e vuoto rifiutati,
con byte identici nel caso corrotto; journal non chiuso riaperto con ripristino
segnalato e dati Totum intatti; residui fuori dal namespace non toccati;
collegamento fisico rifiutato. Nel repository delle prove, `tests/journal.rs`
verifica prima esecuzione e riavvio, residuo scartato, corruzione e schema
futuro senza sostituzione, la seconda apertura rifiutata prima di toccare il
file e una nuova apertura riuscita dopo la chiusura della prima con gli eventi
intatti, e un secondo processo che resta respinto finché uno dei due
utilizzatori (configurazione o journal) è vivo e riesce dopo l'ultima chiusura.
`tests/lock.rs` verifica che un secondo `Store` sulla stessa radice sia
rifiutato senza leggere i file, con byte e inode invariati, e che la riapertura
dopo la chiusura riesca. `tests/startup.rs` verifica il nuovo file di stato, il
riavvio senza inizializzazione, il report del bootstrap interrotto e l'inode del
journal stabile fra le riaperture.

**Mutazioni effettive.** Un `journal.redb` rifiutato per schema futuro o
corruzione non viene scritto: la classificazione usa redb in sola lettura e la
prova confronta i byte prima e dopo. Un journal accettato resta soggetto alla
manutenzione interna di redb: la chiusura registra lo stato dell'allocatore e
l'intestazione di arresto, quindi i byte possono cambiare fra un'apertura e
l'altra senza che schema, posizione ed eventi cambino. Un journal che richiede
ripristino viene ricostruito all'apertura con la mutazione segnalata. Nessuna
di queste mutazioni riscrive i dati Totum.

**Limiti.** Le prove sono eseguite su macOS; la compilazione Windows viene
verificata dal job `windows-non-elevated`, che esegue anche la suite `journal`
su un account non amministratore. Non viene eseguito un controllo d'integrità
globale a ogni apertura, perché riscriverebbe il file: una corruzione di pagina
non rilevata dalla lettura dell'intestazione e dell'allocatore emerge come
errore del motore durante la lettura, non all'apertura. La durabilità alla
perdita di alimentazione non è provata; su Windows la conferma della voce di
directory non è disponibile. Isolamento fra account, login reale e crash del
sistema restano aperti.

### Epoch, posizioni, snapshot e retention

**Data:** 28 novembre 2026. **Stato:** accettata come passo D4 successivo,
autorizzata dall'utente. **Ambito:** `journal`, `journal::snapshot`,
`journal::retention` e il report del binario.

**Schema 2 e migrazione in avanti.** Il bootstrap scrive in un'unica transazione
`schemaVersion = 2`, epoch iniziale, floor a zero, posizione vuota, tempo di
ingestione e le tabelle `events`, `times` e `snapshots`. La classificazione in
sola lettura distingue schema corrente, schema 1 migrabile, schema futuro e
corruzione; uno schema 2 privo di epoch o floor è corrotto. Lo schema 1 scritto
dalla baseline viene migrato in un'unica transazione: gli eventi e le loro
sequenze non vengono riscritti, viene introdotta l'epoch, il floor a zero, un
tempo di ingestione per ogni evento già conservato e la tabella degli snapshot.
Se il numero di eventi non coincide con la posizione dichiarata o le sequenze
non sono contigue da 1, la migrazione è impossibile e il file viene rifiutato
senza scritture, con byte identici. Non esistono downgrade né migrazioni
applicate da `append`, snapshot o retention.

**Posizioni ed epoch.** La posizione interna è la coppia `(epoch, seq)`.
`seq = 0` è la posizione vuota iniziale; il primo batch assegna da 1 e una
sequenza rimossa non viene mai riutilizzata. `read_from` legge epoch, floor,
high-water ed eventi nella stessa transazione e restituisce una pagina coerente
con quei valori. Una posizione di un'altra epoch produce `EpochChanged`, una
sotto il floor `RetentionExpired`, una oltre l'ultimo evento
`PositionBeyondEnd`: non esistono salti o letture parziali silenziose. L'epoch
non cambia a riapertura, recupero, snapshot o retention; soltanto `reset`, che
non è esposto dal binario e non ha una pianificazione, ne crea una nuova,
azzerando eventi, tempi e snapshot nella stessa transazione. `reset` verifica
l'overflow prima di mutare e un errore di commit resta un esito sconosciuto che
richiede la riapertura. L'epoch è un identificatore opaco generato da orologio,
processo e contatore: non è un'identità crittografica.

**Snapshot.** Il reducer è sintetico e deterministico (conteggio e checksum dei
payload) e tiene uno stato cumulativo dall'inizio dell'epoch; non è il registro
delle sessioni di prodotto. Uno snapshot dichiara epoch, schema del blob e
ultima sequenza effettivamente applicata, riprende lo snapshot più recente della
stessa epoch e applica soltanto il suffisso in un'unica transazione. Sono
conservati al massimo due snapshot, i più recenti. Uno snapshot con un prefisso
già rimosso e nessuno snapshot precedente è un rifiuto, non uno stato parziale.
A ogni apertura Totum convalida del blob la decodifica, lo schema, l'epoch, la
posizione coerente con la chiave e il range rispetto a floor e high-water.
L'uguaglianza fra snapshot più suffisso e replay completo del prefisso è
provata dai test, non ricalcolata a ogni apertura: dopo una retention il
prefisso completo non esiste più e un contenuto decodificabile ma incoerente
non è distinguibile dal solo journal.

**Retention.** `RetentionLimits` contiene le soglie di prova per byte logici ed
età; l'orologio è un parametro esplicito del chiamante. La retention calcola il
minimo prefisso che soddisfa entrambe le soglie e lo elimina soltanto se uno
snapshot valido lo copre; eventi, tempi, snapshot superati e floor vengono
aggiornati nella stessa transazione. Senza copertura l'esito è
`RetentionOutcome::Blocked` con `required_floor` e `snapshot_through`, senza alcuna
cancellazione; il floor non avanza mai oltre la copertura. Un cursore sotto il
floor riceve `RetentionExpired`, non una pagina vuota. L'età usa il tempo di
ingestione Totum; un orologio indietro o un tempo futuro non anticipa
cancellazioni. I byte logici sono la somma dei payload conservati e non la
dimensione fisica di `journal.redb`: non è promessa una riduzione immediata del
file e non esiste una pianificazione automatica della retention. La dimensione
fisica è letta dall'handle verificato e aperto dal backend, mai dal percorso
nominale, quindi una rinomina o una sostituzione del nome non cambia il file
misurato. La misura è diagnostica: se è indisponibile dopo il commit l'esito
riporta comunque l'avanzamento già applicato, con `physical_bytes` a `None`, e
non restituisce un errore che nasconderebbe un floor già avanzato. Il budget
fisico e il blocco delle nuove scritture sono descritti nella sottosezione
seguente.

**Crash e commit.** Esistono punti d'arresto deterministici, attivi solo nelle
prove, prima e dopo il commit di snapshot, retention e reset. Un arresto prima
del commit non lascia la mutazione; uno dopo il commit riapre uno stato coerente
e, se redb richiede il proprio ripristino, l'apertura lo segnala come già per
il batch. Un errore di commit continua a essere `CommitOutcomeUnknown`, con
riapertura necessaria e nessun ritentativo automatico.

**Prove.** Il modulo `journal::tests` copre epoch stabile a riapertura,
recupero, snapshot e retention; reset come unica origine di una nuova epoch;
rifiuto delle posizioni di un'altra epoch, sotto il floor e oltre l'ultimo
evento; overflow di sequenza ed epoch senza mutazioni; migrazione di un journal
schema 1 con eventi conservati e rifiuto con byte identici di una sorgente non
migrabile; reducer deterministico e sensibile all'ordine; snapshot più suffisso
uguale al replay completo; due generazioni al massimo; soglie per byte e per età
esatte, con orologio avanti e indietro; retention bloccata senza copertura;
floor e prefisso rimossi insieme; distinzione fra byte logici e dimensione
fisica, misurata sull'handle aperto anche quando il percorso nominale non
identifica più il file, e un errore di misura che non nasconde un commit
riuscito; pagine stabili rispetto agli append successivi; arresti reali di
processi figli prima e dopo il commit di snapshot, retention e reset. Nel
repository delle prove, `tests/journal.rs` verifica inoltre la sopravvivenza di
epoch, posizioni e floor alla riapertura e l'avanzamento del floor dopo una
terminazione non ordinata del processo. Le prove sintetiche non dimostrano una
riduzione fisica del file, la durabilità alla perdita di alimentazione né
l'isolamento fra account; il target Windows e le suite di stato restano da
rieseguire sui runner nativi.

### Budget fisico e rifiuto delle nuove scritture

**Data:** 28 novembre 2026. **Stato:** accettata come chiusura del perimetro D4,
autorizzata dall'utente. **Ambito:** `journal::JournalBudget`,
`Journal::with_budget`, `append`, `snapshot`, `retain`, `reset`, migrazione dello
schema 1.

**Tre misure distinte.** I byte logici sono la somma dei payload conservati e
restano la soglia della retention. La lunghezza effettiva del file `journal.redb`
è la misura limitata dal budget. Lo spazio allocato dal filesystem è una
proprietà del supporto, non misurata qui. La lunghezza è letta dall'handle
verificato e aperto dal backend, mai dal percorso nominale, e con la stessa
lettura si aggiorna la diagnostica `physical_bytes`.

**Contratto.** `JournalBudget { max_file_bytes, maintenance_reserve }` con
`0 < maintenance_reserve < max_file_bytes`. `max_file_bytes` è la lunghezza
massima che una scrittura può far raggiungere al file; `maintenance_reserve` è la
parte che gli append non possono consumare e resta disponibile a snapshot,
retention, reset, migrazione e recupero, quindi gli append si fermano a
`max_file_bytes - maintenance_reserve`. Il valore applicato da `Journal::open` è
`JournalBudget::FIXTURE`, 8 MiB con 4 MiB di riserva, la stessa soglia di prova
del piano: non è un default di prodotto né una scelta su Q23. `with_budget`
sostituisce il budget di un'istanza senza toccare il file e rifiuta un budget
incoerente con `InvalidBudget` prima di qualunque scrittura.

**Punto di applicazione.** Nel sorgente di `redb =5.0.0` l'estensione del file
avviene in `PageManager::allocate_helper` → `grow()` → `set_len`, durante le
operazioni sulle tabelle; il commit durabile può a sua volta allocare pagine di
sistema (`store_data_freed_pages`, `reserve_allocator_state`,
`flush_data_allocated_pages`), quindi non esiste un punto in cui la dimensione
sia garantita in anticipo. Il journal misura la lunghezza già raggiunta dalla transazione, prima del
checkpoint e del commit. Se la transazione ha esteso il file oltre il limite,
esegue l'annullamento esplicito con `WriteTransaction::abort`; `rollback_growth`
riporta il file al layout iniziale, quindi la crescita non pubblicata sparisce.
L'esito è `CapacityExhausted { limit, file_bytes }` soltanto se l'annullamento
riesce; se fallisce l'esito è `RollbackFailed { limit, file_bytes, detail }`,
l'istanza richiede la riapertura e non accetta altri batch. Lo stesso
annullamento vale per ogni operazione che controlla prima del commit: append,
snapshot, retention, reset e migrazione. Una scrittura che riusa spazio già
allocato non estende il file e resta ammessa anche quando la manutenzione lo ha
portato oltre la soglia degli append: il budget governa l'estensione, non la
dimensione iniziale di un file esistente. Il bootstrap non è limitato perché
crea il solo schema, senza eventi, nel temporaneo che diventa il principale; la
migrazione dello schema 1 usa il limite pieno perché aggiunge i tempi degli
eventi.

**Rifiuto ed errori.** Quando la soglia scatta la transazione è già partita: non
è mai stata confermata, e dopo un annullamento riuscito redb ha ripristinato le
allocazioni, quindi nessun nuovo evento, sequenza, metadato o epoch è visibile e
l'istanza resta utilizzabile. Un annullamento fallito non viene presentato come
capacità esaurita: è `RollbackFailed`, impone la riapertura e nessuna nuova
scrittura è accettata prima del recupero. Non esistono ritentativi automatici.
Un errore di commit resta `CommitOutcomeUnknown` con obbligo di riapertura. La
misura del controllo è richiesta e fallisce chiusa; la misura diagnostica
esposta dagli esiti resta `None` senza nascondere un commit riuscito.

**Recupero verificato.** Le prove coprono la soglia esatta (ammessa), un byte
sotto (rifiutata con la stessa crescita) e oltre (rifiutata), il rifiuto
ripetuto deterministico con stato identico, la retention bloccata per snapshot
assente, lo snapshot e la retention ammessi dentro la riserva, e la ripresa
degli append dopo la retention: le pagine allocate calano mentre il file non è
necessariamente più corto, quindi lo spazio riutilizzato dentro redb è distinto
dal troncamento; epoch, floor, high-water e sequenze restano coerenti. La
riapertura dopo un rifiuto è provata in un secondo processo reale, che trova lo
stato committato intatto, aggiunge un evento e lo lascia visibile al padre. Il
ramo di annullamento fallito, non producibile con redb reale, è esercitato con
un guasto simulato: l'esito è `RollbackFailed`, `append` e `statistics`
rispondono `RecoveryRequired` e la riapertura riparte dallo stato committato,
senza eventi del batch rifiutato.

**Limiti dichiarati.** La soglia è preventiva, non un tetto rigido. Le
estensioni di redb sono geometriche: una transazione può superare il limite nel
proprio passo, quindi il rifiuto arriva prima del byte esatto e la capacità
utile degli append è quella dello scalino precedente. Il commit durabile può
allocare pagine di sistema dopo la misura, quindi la lunghezza finale può
superare il picco misurato; la riserva di manutenzione è per scelta disponibile
oltre la soglia degli append e il ripristino eseguito da redb alla riapertura
non è governato dal budget. Non è dimostrabile un tetto fisico: `redb =5.0.0`
non espone un limite di dimensione, e rifiutare la crescita nel backend non è
un'alternativa, perché una `set_len` fallita blocca il backend (`io_failed`),
impedisce anche `rollback_growth` e rende il recupero inaffidabile. Il tetto
rigido non è promesso: AD-025 registra il contratto della soglia preventiva e
le sue esclusioni. redb può inoltre ridurre la coda libera al
commit, quindi una transazione rifiutata avrebbe potuto produrre un file più
corto della soglia. Il journal non chiama `compact()` e non tronca il file: lo
spazio riutilizzabile interno non riduce la lunghezza, e un file già oltre la
soglia resta scrivibile solo senza crescita. La durabilità alla perdita di
alimentazione non è provata. Le suite `journal` sono invece eseguite sui runner
nativi: la matrice `rust` le esegue su Linux e il job Windows con token non
elevato le esegue su Windows, entrambi verdi sul commit `cfadb6c` di `main`
(run [47075769282](https://github.com/homun-app/totum-daemon/actions/runs/47075769282));
restano fuori dalla copertura l'isolamento fra account e il caso di
`state.lock` o `identity.json` con proprietario estraneo.

## AD-015 — Canale amministrativo locale su socket Unix (D5.1, macOS)

**Data:** 28 novembre 2026. **Stato:** accettata per D5.1, autorizzata dall'utente. **Ambito:** modulo `admin`, primitive del socket in `platform`, `startup`, i binari `totum-daemon` e `totum`; soltanto macOS.

**Contesto.** `totum status` doveva riportare la versione e lo stato reale di un daemon già in esecuzione, senza un protocollo di rete e senza dare al comando la possibilità di leggere o modificare lo stato persistito. Serviva un trasporto locale, per account, coerente con la radice 0700 verificata e con il lock già esistenti, capace di distinguere un daemon assente da un endpoint occupato o residuo, e di non trasformare una connessione fallita in un successo presunto.

**Alternative valutate.**

- **TCP su loopback con token.** Richiede un segreto, una porta e una superficie di rete non necessaria; un altro processo dello stesso account può comunque leggere la porta e il token non aggiunge isolamento rispetto all'UID.
- **Named pipe o protocollo HTTP.** Windows non ha un equivalente del socket Unix nello stesso passo; HTTP aggiungerebbe superfici (headi, chunking, errori) senza vantaggio per un solo messaggio.
- **Stato ricavato dalla CLI leggendo i file.** Duplicherebbe la logica del daemon, leggerebbe il journal e confonderebbe «file presente» con «daemon in esecuzione».
- **Socket di dominio Unix nella radice, protetto 0600, con credenziali del peer.** Scelto: il filesystem dell'account è l'unico canale, la verifica UID è fornita dal sistema, il framing è minimo e non introduce campi nel contratto.

**Decisione.**

- **Un solo endpoint.** `admin.sock` nella radice di stato già verificata, creato dopo lock, identità, configurazione e journal; la prontezza arriva soltanto se il socket è in ascolto e protetto. Nessun TCP, nessuna directory condivisa, nessun fallback. Linux e Windows non hanno il canale e mantengono il comportamento precedente.
- **Framing di trasporto.** Quattro byte unsigned big-endian di lunghezza, poi un documento JSON del contratto (`totum-contract`). Zero e valori oltre `MAX_MESSAGE_BYTES` sono rifiutati **prima** dell'allocazione; lettura e scrittura condividono una scadenza assoluta di 5 secondi. Il prefisso non è envelope e non aggiunge campi.
- **Un solo scambio.** Superficie A, soltanto `getStatus`, versione di lavoro della superficie; risposta `statusReport` con `hubVersion` del daemon e `correlationId` uguale all'`id` della richiesta. Nessun handshake, nessun `getHubIdentity`, nessun nuovo messaggio.
- **Verifica dell'account in entrambe le direzioni.** `getpeereid` sull'endpoint accettato e sulla connessione del client; un UID diverso o non leggibile chiude soltanto quella connessione, con una riga su standard error, e non arresta il daemon. Due processi dello stesso account restano indistinguibili: l'identità è dell'account.
- **Scoperta in sola lettura.** `totum status` apre la radice con la variante non mutante di `platform`, non crea nulla, non apre `state.lock`, non repara protezioni e non legge il journal. Radice assente ed endpoint assente sono diagnosi distinte; l'uscita è 0 soltanto dopo una risposta valida, 1 per ogni altro esito, 2 per argomenti non validi.
- **Evidenza di provenienza persistita.** Il solo stato del socket (tipo, proprietario, modalità, rifiuto della connessione) non dimostra che Totum lo abbia creato. Subito dopo il `bind`, e prima della protezione, il daemon scrive e sincronizza `admin.sock.evidence` (formato `totum-admin-sock v1 <dispositivo> <inode>`, al massimo 128 byte, 0600, creato nuovo) e la rimuove insieme al socket. Senza evidenza, con evidenza invalida o con identità discordante il socket resta intatto e l'avvio fallisce; la stessa regola vale per la pulizia dopo un errore di `bind` o di protezione. Se il processo muore prima della persistenza, il socket di provenienza incerta viene preservato e richiede un intervento esplicito. Un'evidenza rimasta senza socket viene rimossa prima del nuovo `bind` soltanto dopo la stessa apertura protetta, lo stesso limite e la stessa convalida del formato usati nel recupero: un contenuto illeggibile o estraneo resta al suo posto e l'avvio fallisce. Ogni rimozione dell'evidenza ricontrolla l'identità del descrittore da cui i byte sono stati letti o che è stato scritto, e un'evidenza sostituita nel frattempo resta.
- **Recupero del residuo limitato.** Solo sotto il lock esclusivo, con voce socket dell'utente a 0600, sonda di connessione da 250 ms senza listener (`ConnectionRefused` o `NotFound`), evidenza valida con dispositivo e inode coincidenti e rimozione che ricontrolla tipo, proprietario, modalità, dispositivo e inode, sia del socket sia dell'evidenza letta. Un file, un collegamento, un proprietario o una modalità diversi, un'evidenza assente o invalida, un'identità discordante, una sonda riuscita (`ServerAlreadyListening`) o una sonda ambigua sono rifiuti senza cancellazione; una connessione fallita da sola non basta. Il controllo dell'identità e l'`unlink` sono due operazioni distinte: il codice non presume atomicità fra loro.
- **Risorse limitate.** Al massimo 8 connessioni servite contemporaneamente, ognuna con un thread e una richiesta; un frame non valido chiude la connessione senza risposta di successo e il listener resta attivo. Un client lento occupa un solo slot.
- **Percorso troppo lungo.** Su macOS `sun_path` è 103 byte e la libreria standard rifiuta il caso con un errore senza errno di sistema: il controllo esplicito prima di `bind` riporta byte e limite (`PlatformError::SocketPathTooLong` → `AdminError::PathTooLong`) e nessun nome viene accorciato.
- **Dipendenze.** Nessuna nuova crate. Il daemon dipende da `totum-contract` per il documento e la CLI, su macOS soltanto, dalla libreria del daemon per la scoperta e lo scambio: il perimetro delle dipendenze dirette ammette questi due archi interni e li verifica nei metadati di Cargo.

**Conseguenze.**

- La versione riportata è quella del processo, non della CLI, e la prima esecuzione è resa come «non inizializzata» senza impronte inventate.
- Un arresto non ordinato lascia un socket e la sua evidenza, che il riavvio recupera solo se l'identità coincide; un file, un collegamento o un socket senza evidenza al suo posto bloccano l'avvio prima della prontezza e restano intatti. Un residuo di una versione precedente al criterio, privo di evidenza, richiede un intervento esplicito.
- L'endpoint è un oggetto dello stesso account: chi può sostituire la voce o leggere il socket è coperto soltanto dal lock consultivo e dai permessi, non da una crittografia o da un'autenticazione dell'eseguibile.
- La prontezza su macOS nomina ora l'endpoint e il limite di connessioni; le prove e gli harness che la confrontano includono `admin.sock` fra i nomi persistenti.

**Prove.** Dieci test di unità sul framing e sulla classificazione; tredici prove d'integrazione che avviano il binario reale con radici sotto `/tmp` (versione e identità, richiesta frammentata, frame ostili con richiesta valida successiva, client lento, `SIGKILL` e recupero con evidenza riscritta, file e collegamento preesistenti intatti, socket senza evidenza, evidenza invalida, identità discordante ed evidenza orfana estranea preservati con avvio rifiutato, percorso oltre `sun_path`, seconda istanza, stato invariato dopo tre interrogazioni); cinque prove sulla CLI per output esatto, `SIGKILL` seguito da un nuovo processo `totum status` dopo il riavvio, evidenza orfana valida che consente il riavvio con `totum status` funzionante, correlazione o versione errate e scadenza. La suite `startup` verifica il socket fra i nomi persistenti su macOS.

**Limiti.** Processi dello stesso account sono indistinguibili e possono leggere o riscrivere l'evidenza; il rifiuto fra account reali è provato con fixture e non con un secondo utente; gli 8 slot non sono saturati da una prova; un errore di `accept` non è forzato; la sonda può risultare ambigua con il backlog pieno e richiede un intervento manuale; `sun_path` limita la profondità della radice; un processo interrotto fra `bind` ed evidenza lascia un socket di provenienza incerta che richiede un intervento esplicito; un'evidenza orfana illeggibile o estranea resta e richiede un intervento del proprietario; l'identità dell'evidenza è dispositivo e inode, quindi un riuso dell'inode da parte dello stesso account non è escluso; Linux e Windows non hanno il canale; il canale su macOS è stato eseguito e validato dalla CI nei run 46297097304 e 46423746578, mentre la durabilità dopo un riavvio o una perdita di alimentazione non è provata.

**Revisione.** Da rivedere quando esisterà un secondo account di prova nelle CI, quando il canale sarà esteso a Linux e Windows, o quando un'autenticazione dell'eseguibile e non solo dell'account diventerà un requisito.

**Fonti primarie:** [macOS `getpeereid(3)`](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man3/getpeereid.3.html), [POSIX `sun_path` e `sockaddr_un`](https://pubs.opengroup.org/onlinepubs/9699919799/basedefs/sys_un.h.html), [Rust 1.95.0, controllo di lunghezza di `SUN_LEN`](https://github.com/rust-lang/rust/blob/1.95.0/library/std/src/sys/net/connection/socket/unix.rs), [docs/protocol.md](protocol.md).

## AD-016 — Deroga circoscritta a P10 per l'integrazione di D4 e D5.1

**Data:** 2 dicembre 2026. **Stato:** accettata dal proprietario il 2 dicembre 2026. **Ambito:** revisione e integrazione di D4 e D5.1; nessun'altra parte di P10, D3 o del prodotto.

**Contesto.** D4 e D5.1 sono implementati nel ramo `fabio/d4-redb` con P10 aperto. Restano non eseguite: l'isolamento fra account su macOS e Windows, il rifiuto del proprietario errato di `state.lock` e `identity.json` con un secondo account reale, il login reale sui tre sistemi e la durabilità alla perdita di alimentazione. D4 e D5.1 non possono restare in attesa di prove che richiedono macchine o sessioni dedicate, ma l'integrazione senza una decisione registrata sarebbe una deroga implicita.

**Decisione.** È ammessa la revisione e, se positiva, l'integrazione di D4 e D5.1 con le prove P10 suddette ancora non eseguite. La deroga non chiude P10 né D3, non modifica codice, test o job CI, non estende D5 a Linux e Windows e non autorizza release, installer, pacchetti o attivazione dell'avvio automatico.

**Dipendenze di sicurezza già verificate.** Permessi e proprietà della radice, ACL protette del registro Windows, lock esclusivo, canale amministrativo locale su macOS e le prove automatiche documentate in [ci-verification.md](ci-verification.md) e [admin.md](admin.md): registro reale Windows su chiavi isolate, formato systemd verificato, TB-08 Linux con due account, account Windows non elevato con SID e `TOKEN_ELEVATION` controllati, ciclo di vita `SIGTERM`. L'isolamento fra account su macOS e Windows resta supposto e non verificato; processi dello stesso account restano indistinguibili.

**Conseguenze.** D4 e D5.1 possono uscire dalla bozza e `main` può riceverli. La documentazione continua a dichiarare P10 e D3 aperti e non presenta l'isolamento fra account come verificato. Release, installer e attivazione dell'avvio automatico restano bloccati finché P10 non è chiuso; le procedure manuali vanno eseguite su macchine o VM dedicate prima del primo uso distribuibile.

**Revisione.** Alla chiusura di P10, prima di qualunque release o installer, e quando l'avvio automatico verrà attivato. Una nuova decisione che richieda garanzie di isolamento fra account deve citare la verifica eseguita, non questa deroga.

## AD-017 — Autorizzazione D6–D10 e deroga circoscritta a P10

**Data:** 2 dicembre 2026. **Stato:** accettata dal proprietario il 2 dicembre 2026. **Ambito:** progetto e codice di D6–D10 nel repository pubblico; preparazione documentale delle decisioni di sicurezza per D11–D13. Nessun'altra parte del prodotto.

**Contesto.** Il proprietario ha autorizzato il programma «daemon, sicurezza, adapter» il 2 dicembre 2026. P10 e D3 restano aperti: isolamento fra account su macOS e Windows, rifiuto del proprietario errato di `state.lock` e `identity.json`, login reale e durabilità alla perdita di alimentazione. D6–D10 appartengono alla fase A del piano della fondazione e non richiedono crittografia, ma senza una decisione registrata l'integrazione con P10 aperto sarebbe una deroga implicita. D11–D13 richiedono invece l'uscita dello spike e le decisioni Q06, Q18 e Q19; il pairing richiede Q21 e Q31.

**Decisione.** Sono autorizzati progettazione e implementazione di D6, D7, D8, D9 e D10 secondo il piano della fondazione, con P10 ancora aperto, alle stesse condizioni di AD-016: la deroga non chiude P10/D3 e non autorizza release, installer, pacchetti o attivazione dell'avvio automatico. D11–D13 restano sospesi finché il proprietario non registra le decisioni Q06, Q18 e Q19 (e Q21/Q31 per il pairing); la preparazione documentale è ammessa, il codice no. D8, D9 e D10 restano soggetti alle rispettive decisioni richieste (Q33, Q32, Q23): dove una decisione manca, l'implementazione si ferma al punto precedente e propone l'opzione, senza anticiparla.

**Decisioni D6-P0 approvate.**

- **Trasporto.** Adapter figlio avviato direttamente dall'host del daemon; stdin/stdout riservati ai frame; stderr separato, limitato e redatto; nessun listener, socket o accesso di rete nel riferimento.
- **Framing.** Lo stesso codec di D5: prefisso di lunghezza unsigned a 32 bit big-endian più documento JSON del contratto, corpo limitato a `MAX_MESSAGE_BYTES` e validato prima dell'allocazione. Il codec condiviso vive in `totum-contract` (`frame`); l'amministrazione locale lo riusa e non esiste un secondo parser.
- **Eseguibile.** Binario Cargo dedicato `totum-reference-adapter`; l'host riceve il percorso assoluto dal chiamante e non cerca mai in `PATH` né accetta comandi dai client. L'abilitazione nel daemon residente non è inclusa in D6.
- **Stato dell'host e generazioni.** Stati interni dell'host distinti dallo stato di sessione; ogni avvio crea una generazione e i messaggi di una generazione precedente vengono rifiutati; il numero di generazione non entra nell'envelope pubblico.
- **Riavvio.** Backoff 100/200/400/800/1600 ms, massimo 5 tentativi nella campagna di prova, poi quarantena. Non sono default di prodotto.
- **Limiti di prova.** Hello entro 2 s, risposta health entro 2 s, shutdown cooperativo entro 2 s e terminazione entro altri 2 s; coda di invio 16 frame e 1 MiB. Non sono default di prodotto.
- **Ambiente.** `env_clear` più una allowlist minima verificata sui tre sistemi (su Windows `SystemRoot`); handle di lock, file di stato e segreti non vengono ereditati.
- **Manifest.** Nuovo membro `crates/totum-reference-adapter` con dipendenza normale da `totum-contract` e dipendenza di sviluppo da `totum-daemon` per le prove d'integrazione; il test di perimetro va aggiornato, mai disattivato.

**Conseguenze.** D6–D10 possono essere implementati e sottoposti a revisione; la documentazione continua a dichiarare P10 e D3 aperti. L'adapter di riferimento non dimostra supporto reale di alcun agente e non abilita comandi a sessioni reali. L'adapter di prodotto Claude Code resta privato e fuori da questo repository: la sua collocazione richiede una decisione separata. Merge e rilascio restano del proprietario.

**Esito implementativo (2 dicembre 2026).** La cornice è in `totum_contract::frame` e il canale amministrativo la riusa senza un secondo parser. L'host è `totum_daemon::adapter_host`; il riferimento è il membro `crates/totum-reference-adapter`. Le 13 prove d'integrazione C01–C12 sono eseguite localmente su macOS e il job `rust` della CI le esegue sui tre sistemi, con un passo esplicito per il pacchetto su Windows. C07 è provato come assenza di falsa capacità, non come rifiuto lessicale: il codec D2 ignora i campi non consumati e l'host non registra decisioni remote. C12 verifica l'assenza di processi residui solo su Unix. Gli esiti dei run CI e i limiti aperti sono in [adapter-host.md](adapter-host.md) e [ci-verification.md](ci-verification.md).

**Revisione.** Alla chiusura di P10, prima di qualunque release, e quando saranno registrate le decisioni Q06/Q18/Q19 per D11–D13.

## AD-018 — Capacità di runtime nel contratto C (D7)

**Data:** 2 dicembre 2026. **Stato:** accettata per il repository pubblico, con P10 aperto.

La fondazione chiede che le capacità efficaci siano l'intersezione dei tre livelli `adapterCaps`, `runtimeCaps` e `sessionCaps`, ma il contratto C rappresenta oggi solo il livello dell'adapter (hello) e quello della sessione (descrittore). D7 aggiunge quindi a `RuntimeInstance` il campo facoltativo `declaredCapabilities`, serializzato solo quando non vuoto. Un adapter che omette il campo dichiara per il runtime le stesse capacità dell'adapter, quindi un peer precedente resta compatibile; il decoder D2 ignora i campi non consumati e il campo è additivo, perciò la versione 1.0 del contratto di lavoro non cambia.

Le fixture `discovery-result.json` e `discovery-result-legacy.json` coprono rispettivamente il campo presente e assente, e la validazione rifiuta capability non riconosciute anche a livello di runtime. L'intersezione dei tre livelli, trasportata con la revisione della sessione, è responsabilità del registry di D7, non del contratto.

**Conseguenze.** Nessuna nuova dipendenza, nessun cambio di versione, nessun comando. Il contratto resta di lavoro e non stabile.

**Esito implementativo (2 dicembre 2026).** D7-P2 calcola l'intersezione nel `registry`, dove un runtime senza `declaredCapabilities` eredita le capacità dell'adapter; la revisione della sessione avanza una sola volta per evento applicato. D7-P3 journala discovery e differenze in documenti con schema 1, e D7-P4 collega host, catalogo e journal nel modulo `lifecycle`, con una prova sul riferimento sintetico. Nessun modulo è collegato al binario residente.

**Revisione.** Con D7 e quando un adapter di prodotto dichiarerà capacità di runtime reali.

## AD-019 — Classe di rischio effettiva e sospensione delle decisioni remote (Q33, D8)

**Data:** 2 dicembre 2026. **Stato:** accettata dal proprietario per il repository pubblico, con P10 aperto. **Ambito:** `authz` e `requests` di D8 e la documentazione del modello di fiducia.

La fondazione rinvia a Q33 la classe di rischio nell'hub, il trattamento di classi e provenienze non verificabili e la sospensione delle decisioni remote di un adapter in violazione. Il proprietario adotta il pacchetto prudente già proposto in `docs/architecture/api-surfaces.md` del monorepo, rendendolo vincolante.

**Decisione.**

- La classe effettiva di una richiesta è il più alto fra la classe riportata dall'adapter, la classe assegnata dalla policy all'azione strutturata e il minimo che la policy fissa per quel tipo di operazione. Un adapter può alzare il rischio, mai abbassarlo.
- Le classi sono `low`, `medium` e `high`. Una classe assente, sconosciuta o non interpretabile vale come `high`, con conferma esplicita del controller; `high` richiede sempre conferma, `low` e `medium` no.
- La richiesta porta la provenienza della classificazione, così che l'interfaccia non presenti come dichiarato dal runtime un rischio dedotto dall'hub. Una classe riportata inferiore a quella della policy produce la più alta e una voce nei log redatti.
- Senza provenienza verificata — mittente del canale locale non verificato, sessione o superficie ignote, ruolo inadatto — l'evento non apre una richiesta decidibile da remoto ed è segnalato all'amministrazione locale.
- Le decisioni remote di un adapter sono sospese alla prima violazione di provenienza e dopo tre discrepanze di classe in dieci minuti per lo stesso adapter. Le sessioni restano osservabili e marcate non verificate; la riattivazione avviene soltanto tramite l'amministrazione locale.

**Conseguenze.** D8 implementa la semantica e la soglia come sopra; il confine preciso delle azioni di policy e le voci di log redatte saranno completati con D10. Nessuna nuova dipendenza e nessun cambio di versione del contratto di lavoro. Nessuna crittografia, nessun canale remoto e nessun adapter di prodotto sono inclusi: D8 usa il riferimento sintetico e un controller simulato.

**Revisione.** Con D10, quando esisterà l'amministrazione locale che riattiva le decisioni, e con il primo adapter di prodotto.

## AD-020 — Cursori opachi globali con avanzamento esplicito (Q32, D9)

**Data:** 2 dicembre 2026. **Stato:** accettata dal proprietario per il repository pubblico, con P10 aperto. **Ambito:** `streaming` di D9 e la semantica del protocollo dei flussi.

La fondazione rinvia a Q32 la forma dei cursori prima dello schema stabile. Le alternative erano lo stream per controller e la posizione in chiaro nel journal; il proprietario adotta la proposta già scritta in `docs/architecture/protocol.md` del monorepo.

**Decisione.**

- Il cursore è un token opaco emesso dall'hub, specifico del controller, che lega una posizione del journal alla revisione dei grant in cui è nato. Il controller lo conserva e lo restituisce senza interpretarlo; posizione ed epoch restano interne.
- La visibilità è decisa alla consegna, con i grant correnti, e non soltanto quando l'evento è prodotto. Un evento non visibile non viene consegnato e non fa avanzare il cursore: l'avanzamento è esplicito e avviene soltanto su un evento consegnato e visibile.
- Il numero di consegna (`streamSeq`) cresce di uno in uno sulla connessione; la consegna è almeno una volta e un evento ripetuto si scarta per identificativo.
- `heartbeat` ripete l'ultimo cursore consegnato e dichiara che non esistono eventi visibili successivi; non rivela quanti eventi non visibili siano avvenuti.
- `resume` verifica token, epoch, revisione dei grant e retention: risponde `resumed` con gli eventi visibili successivi, oppure `resyncRequired` con motivo `retentionExpired`, `epochChanged`, `grantsChanged` o `invalidCursor`. Un cursore contraffatto, di un altro hub o di un'altra revisione è rifiutato senza consegnare nulla che i grant correnti non autorizzano.
- Un cambio dei grant incrementa la revisione, chiude gli stream di quel controller con `grantsChanged` e svuota code e sottoscrizioni; le connessioni nuove partono da uno snapshot. Con i grant ridotti nessun contenuto della destinazione rimossa viene più consegnato e letture, comandi e ripresa verso di essa sono respinti.
- Le perdite sono dichiarate (`timeline truncated`, `rateLimited`, `resyncRequired`); il silenzio è confermato dal heartbeat. Le posizioni in chiaro e gli stream per controller sono esclusi.

**Conseguenze.** D9 implementa la semantica sopra come libreria testabile, con un controller simulato e senza canale reale. Il token non è firmato e la sua tabella vive nel processo: dopo un riavvio dell'hub i cursori precedenti sono `invalidCursor`, e la protezione d'integrità arriva con D11. La retention di Q23 resta aperta: D9 implementa `retentionExpired` senza fissare durate. Nessuna nuova dipendenza.

**Revisione.** Con D11, quando esisteranno identità crittografica e token firmati, e con il trasporto reale che emette `rateLimited` e `timeline truncated`.

## AD-021 — Retention dei log tecnici (Q23, D10)

**Data:** 2 dicembre 2026. **Stato:** accettata dal proprietario per il repository pubblico, con P10 aperto. **Ambito:** `diagnostics` e `totum-cli` di D10.

Q23 rinvia la retention di log, journal e cache. D10 richiede soltanto la parte dei log; i valori di prodotto della retention del journal e la cache del telefono restano aperti.

**Decisione.**

- I log sono locali, per account, nella radice verificata e con protezione 0600; nessun invio in rete e nessuna telemetria. L'esportazione avviene soltanto su richiesta esplicita dell'utente e applica la stessa redazione.
- Contengono identificativi opachi, codici, livelli e dimensioni. Mai payload, prompt, transcript, percorsi assoluti, token o impronte. In D10 non esiste una modalità che catturi contenuti.
- Retention: tetto di 8 MiB complessivi per account e di 14 giorni, con rotazione a 1 MiB e al massimo otto file in totale; la cancellazione parte dal più vecchio ed è applicata all'apertura e a ogni rotazione.
- L'azzeramento dell'identità (D11) rimuove i log; `totum doctor` non cancella nulla; la rimozione manuale è documentata.

**Conseguenze.** D10 implementa i log strutturati redatti e il pacchetto diagnostico con questi limiti. I valori sono un tetto dichiarato, rivedibile con una nuova decisione dopo le misure; nessuna raccolta remota.

**Revisione.** Con D11 per la cancellazione legata all'identità e con il client mobile per la cache del telefono.

## AD-022 — Amministrazione locale e formati di D10 (D10)

**Data:** 3 dicembre 2026. **Stato:** accettata dal proprietario per il repository pubblico, con P10 aperto. **Ambito:** `controller_registry`, `administration`, `doctor` e `totum-cli` di D10.

D10 richiede di modificare grant e policy e di mostrare lo stato con una CLI, senza pairing, identità crittografica o canali. La decisione fissa i formati persistiti e le regole di conferma perché non vengano scelti implicitamente dal codice.

**Decisione.**

- `controllers.json` passa allo schema 2: `schemaVersion`, `grantRevision`, `controllers` con `id`, `name`, `state` (`active`/`revoked`), `revision` e `grants` (`maxClass`, `destinations`, `kinds`). Il contenitore v1 iniziale resta valido e vale un registro vuoto; un v1 con contenuto è rifiutato e non viene migrato. Identificativi opachi `[A-Za-z0-9._:-]` entro 128 caratteri, nomi stampabili entro 64, revisioni della voce non superiori a quella del documento. D10 non aggiunge voci: l'inserimento appartiene al pairing, fuori perimetro.
- `policy.json` schema 1 contiene soltanto azioni (impronta esadecimale → classe) e minimi per `approval` e `input`. Un'azione assente e una classe assente valgono `high`; la conferma esplicita resta fissata a `high` da AD-019.
- `adapters.json` schema 1 elenca soltanto l'adapter di riferimento sintetico `reference`, con percorso assoluto senza `..` e revisione.
- Conferma esplicita obbligatoria per ampliare i grant, allentare la policy e abilitare o cambiare il percorso dell'adapter; revoca, riduzione dei grant, rinomina, inasprimento della policy e percorso identico non la richiedono. La conferma è la bandiera `--confirm`; la CLI non legge input interattivo.
- Ogni modifica applicata è un punto di commit sul proprio file, con temporaneo protetto, sincronizzazione e sostituzione atomica, e pubblica nel journal condiviso, dominio `stream`, schema 1, destinazione hub, un evento redatto: `controllerChanged` (`controller`, `change`, `grantRevision`; senza `controller` per la policy) oppure `adapterChanged` (`adapter`, `revision`). Nessun percorso, prompt o impronta. Se la pubblicazione fallisce dopo il commit, la modifica resta applicata e l'errore lo dichiara.
- I comandi di lettura (`controllers [list]`, `policy`, `agents`, `doctor`) non acquisiscono il lock; le modifiche e `autostart install|remove` richiedono la radice libera sotto il lock esclusivo e sono rifiutate mentre il daemon è in esecuzione. `autostart` non attiva la sessione e non esegue strumenti di sistema.
- `doctor` è in sola lettura: non acquisisce il lock, non crea file, non applica retention e non cancella nulla; un controllo in errore produce uscita 1.

**Conseguenze.** La CLI è locale e per account; nessun comando apre canali, esegue agenti, aggiunge controller o abilita adapter di prodotto. Pairing, chiavi, identità crittografica dei controller e cancellazione legata all'identità (D11) restano fuori perimetro.

**Revisione.** Con il pairing (Q06/Q18/Q19) per l'inserimento delle voci e con D11 per la cancellazione legata all'identità.

## AD-023 — Estensione del canale amministrativo a Linux (D5.2)

**Data:** 3 dicembre 2026. **Stato:** accettata dal proprietario il 3 dicembre 2026 tramite l'autorizzazione all'estensione del canale a Linux e Windows. **Ambito:** modulo `admin`, primitive del socket in `platform`, `startup`, i binari `totum-daemon` e `totum`; soltanto Linux, in aggiunta a macOS.

**Contesto.** AD-015 ha lasciato il canale su macOS soltanto. Il proprietario ha autorizzato l'estensione a Linux e Windows; D5.3 (Windows) resta una proposta senza codice. Serviva una decisione registrata prima del codice, perché la semantica del socket a pathname, delle credenziali del peer e della protezione della voce cambia fra i due sistemi e le scelte non dovevano essere implicite nel porting.

**Alternative valutate.**

- **Socket nel namespace astratto Linux.** Non ha una voce nel filesystem: niente protezione 0600, niente evidenza dispositivo/inode, nessun recupero del residuo, e il nome è globale invece che per account. Rifiutato.
- **Directory condivisa dedicata o `/run/user/<uid>`.** Aggiunge un percorso fuori dalla radice già verificata e una seconda superficie da verificare; `/run/user` non esiste in ogni ambiente. Rifiutato.
- **Porting diretto con `chmodat` e `AT_SYMLINK_NOFOLLOW`.** Su Linux il flag non è implementato e la chiamata restituisce `OPNOTSUPP`: il porting diretto fallirebbe alla protezione del primo socket. Rifiutato.
- **Socket a pathname nella radice verificata, `SO_PEERCRED`, protezione con classificazione e rilettura.** Scelto: riusa l'evidenza, il recupero, il framing e i limiti di AD-015 e non aggiunge percorsi o canali.

**Decisione.**

- **Socket a pathname nella radice.** Lo stesso `admin.sock`, nella stessa radice già verificata (`$XDG_STATE_HOME/totum`, predefinito `~/.local/state/totum`), creato dopo lock, identità, configurazione e journal e prima della prontezza. Nessun namespace astratto, nessun percorso condiviso, nessun fallback.
- **Limite di `sun_path`.** 103 byte su macOS, 107 su Linux: il controllo esplicito prima di `bind` riporta byte e limite (`PathTooLong`) e nessun nome viene accorciato.
- **Credenziali del peer.** `SO_PEERCRED` su Linux, `getpeereid` su macOS, nei due sensi: il kernel fissa le credenziali al momento della connessione. Un UID diverso o non leggibile chiude soltanto quella connessione. Una dimensione inattesa della struttura è un errore esplicito, non un UID predefinito. Due processi dello stesso account restano indistinguibili, come su macOS.
- **Protezione 0600 senza `AT_SYMLINK_NOFOLLOW`.** Su Linux la voce viene classificata prima della modifica (solo socket dell'utente), la modalità viene impostata senza flag e dispositivo e inode vengono riletti dopo per escludere una sostituzione; il legame con il nome resta verificato con `getsockname` e la voce non viene mai seguita. Su macOS resta `fchmodat` con il flag. La finestra fra classificazione e modifica resta quella di un processo dello stesso account, fuori perimetro.
- **Tutto il resto invariato.** Stessa evidenza persistita `admin.sock.evidence`, stesso recupero del residuo solo sotto il lock, stesso framing di 4 byte più JSON, stesse scadenze, stessi messaggi serviti, stesso limite di 8 connessioni, stessa scoperta in sola lettura. `totum status` interroga il daemon su Linux come su macOS. Windows resta senza canale.
- **Dipendenze.** Nessuna nuova crate: `getsockopt` con `SO_PEERCRED` è una dichiarazione `extern "C"` verso il sistema, il resto usa le primitive esistenti. Il perimetro delle dipendenze dirette non cambia.

**Conseguenze.**

- `totum-daemon` e `totum` usano lo stesso codice di canale su macOS e Linux; Windows mantiene il comportamento precedente e deve continuare a compilare.
- La suite D5.1 diventa la suite del canale e gira anche sul job Linux della matrice `rust`, con radici temporanee sotto `/tmp`.
- I limiti dichiarati restano quelli di AD-015, più la finestra di protezione senza `AT_SYMLINK_NOFOLLOW`; l'isolamento fra account su Linux non è verificato e P10/D3 restano aperti. Nessuna release, distribuzione o attivazione dell'avvio automatico è autorizzata da questa decisione.

**Prove.** Le stesse suite di AD-015 — unità sul framing, integrazione del binario reale, prove della CLI e della suite `startup` — eseguite su macOS e sul job Linux della matrice.

**Revisione.** Con D5.3 per Windows, con un secondo account reale nelle CI e con la chiusura di P10.

## AD-024 — Canale amministrativo su Windows con named pipe e autenticazione dei due estremi (D5.3)

**Data:** 3 dicembre 2026. **Stato:** progetto accettato come estensione autorizzata dal proprietario il 3 dicembre 2026 e implementato nello stesso giorno dopo la registrazione della decisione. **Ambito:** backend Windows del modulo `admin`, primitive di `platform` per identità, descrittori e processi, `startup`, i binari `totum-daemon` e `totum`; soltanto Windows, in aggiunta a macOS e Linux. Il progetto completo è in [windows-pipe.md](windows-pipe.md).

**Contesto.** AD-015 e AD-023 lasciano il canale su macOS e Linux. Su Windows non esiste un socket di dominio Unix assimilabile: servono una named pipe, una DACL esplicita e una verifica degli estremi che il sistema non fornisce con le primitive degli altri due sistemi. AD-023 ha rinviato a D5.3 la scelta del trasporto, dell'unicità e dell'autenticazione del server; le scelte non dovevano essere implicite nel porting.

**Alternative valutate.**

- **Socket TCP su indirizzo di loopback.** È un listener di rete, escluso dal perimetro di D5 su tutti i sistemi, e non lega l'accesso all'account al livello del kernel. Rifiutato.
- **Named pipe senza descrittore di sicurezza.** Il default concede accesso a `Everyone` o `Users` secondo la policy del sistema: canale condiviso fra account. Rifiutato.
- **Nome globale fisso senza SID e senza prima istanza.** Un altro account può creare il nome per primo e intercettare i client; nessuna verifica impedisce al client di parlare con un processo estraneo. Rifiutato.
- **Verifica del client con `GetNamedPipeClientProcessId`.** Aggiunge una finestra di riassegnazione del PID e richiede l'apertura del processo, mentre l'impersonazione della pipe lega l'identità all'ultimo messaggio letto. Rifiutato come meccanismo principale.
- **`ImpersonateNamedPipeClient` come meccanismo principale.** Scelto: la documentazione Microsoft dichiara che l'impersonazione è consentita senza `SeImpersonatePrivilege` quando l'identità autenticata è la stessa del chiamante — il caso del client dello stesso account — e fallisce per un'identità diversa.
- **Named pipe per account con DACL esplicita, prima istanza esclusiva e verifica del processo server sul client.** Scelto.

**Decisione.**

- **Trasporto e nome.** Named pipe `\\.\pipe\totum-admin-<SID>` in modalità byte (`PIPE_TYPE_BYTE | PIPE_READMODE_BYTE`), con il SID letto dal token del processo; limite esplicito di 256 caratteri con diagnosi prima della creazione. Nessuna variabile d'ambiente o opzione può cambiare il nome. Framing, `MAX_MESSAGE_BYTES`, `EXCHANGE_TIMEOUT` di 5 secondi, limite di 8 connessioni e sola `getStatus` restano quelli di AD-015/AD-023.
- **DACL esplicita e protetta.** SDDL `O:<SID>D:P(A;;FA;;;<SID>)` passato a ogni creazione; un solo controllo consentito, completo, per il SID dell'utente; nessun percorso senza descrittore e nessuna riparazione. Amministratori e `SYSTEM` restano fuori dal confine, come `root` sugli altri sistemi.
- **Unicità e recupero.** `FILE_FLAG_FIRST_PIPE_INSTANCE` sulla prima istanza; fino a 8 istanze con la stessa DACL per servire le connessioni. Un nome già esistente produce un rifiuto esplicito senza rimuovere o terminare nulla. Non esistono residui, evidenze o sonde: l'oggetto sparisce con l'ultimo handle e il riavvio non riclassifica nulla.
- **Autenticazione del client.** Il worker legge soltanto il prefisso di lunghezza, chiama `ImpersonateNamedPipeClient`, legge `TokenUser` con `OpenThreadToken` e richiede il SID del daemon; una impersonazione fallita chiude la connessione senza eseguire nulla, `RevertToSelf` segue sempre, e solo dopo la verifica si legge il corpo con i limiti invariati. Il server non verifica l'eseguibile del client.
- **Autenticazione del server.** La CLI apre con `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, legge il PID del server con `GetNamedPipeServerProcessId`, apre il processo con `PROCESS_QUERY_LIMITED_INFORMATION` e il token con `TOKEN_QUERY`, richiede il SID corrente e il percorso immagine `totum-daemon.exe` accanto al binario `totum`; qualunque discrepanza produce `UnverifiedServer` senza risposta. La finestra di riassegnazione del PID e l'assenza di verifica della firma restano limiti dichiarati.
- **Scoperta e comandi.** `status_endpoint` su Windows deriva il nome dal SID in sola lettura, senza aprire la pipe e senza creare stato; `totum status` interroga davvero il daemon e il ramo scaffold sparisce; `doctor` mostra nome e derivazione; `startup` crea l'endpoint dopo lock, identità, configurazione e journal e prima della prontezza.
- **Dipendenze.** Nessuna nuova crate: `windows-sys` 0.61.2 con le sole feature aggiuntive `Win32_System_Pipes` e `Win32_System_IO`, con le altre già ammesse. Il controllo di perimetro va aggiornato nella stessa modifica che introduce il codice, mai disattivato.

**Conseguenze.**

- Il modulo `admin` esiste sui tre sistemi con la stessa superficie pubblica e lo stesso comportamento osservabile; su Windows non esistono `admin.sock`, l'evidenza o il recupero del residuo.
- Le suite del canale e della CLI si estendono a Windows, con un job CI a token non elevato; l'isolamento fra due account reali resta una prova manuale o da progettare come TB-08.
- P10/D3 restano aperti; nessuna release, distribuzione o attivazione dell'avvio automatico è autorizzata da questa decisione.

**Prove.** Eseguite: unità su nome, SDDL, confronto del percorso e pipe reale con prima istanza e DACL interrogata; integrazione del binario reale con ostilità del framing, client lento, seconda istanza rifiutata e endpoint assente; prontezza e riavvio in `tests/startup.rs`; `totum status` reale in `crates/totum-cli/tests/status_windows.rs`. L'isolamento fra due account reali resta una prova manuale o da progettare come TB-08. Dettaglio in [windows-pipe.md](windows-pipe.md).

**Revisione.** Dopo l'implementazione, con un secondo account reale nelle CI, con la verifica della firma dell'eseguibile e con la chiusura di P10.

## AD-025 — Contratto di capacità e durabilità del journal (Q34)

**Data:** 3 dicembre 2026. **Stato:** registrata come completamento di Q34, autorizzato dal proprietario il 3 dicembre 2026. **Ambito:** modulo `journal` di D4, `platform` (`DirectorySync`, `sync_directory`), `startup` e binario `totum-daemon`; soltanto contratto, testi e commenti, senza modifiche di comportamento.

**Contesto.** Q34 ha scelto redb il 28 novembre 2026 (AD-014) e ha lasciato due contratti da dichiarare: la soglia fisica di crescita, al posto di un tetto rigido che redb 5.0.0 non può garantire, e l'esito esplicito della durabilità della pubblicazione iniziale del file. Il codice applica entrambi dal primo modulo journal e dall'integrazione con l'avvio; mancava la registrazione pubblica con le sue esclusioni.

**Decisione — capacità fisica.**

- La misura è la lunghezza effettiva di `journal.redb` aperto e verificato, letta dall'handle del backend: non i byte logici governati dalla retention e non lo spazio del filesystem.
- `JournalBudget { max_file_bytes, maintenance_reserve }`; un limite nullo o una riserva nulla o non inferiore al limite sono rifiutati prima di qualunque accesso al file. L'apertura applica la fixture provvisoria di 8 MiB con 4 MiB di riserva; i valori di prodotto restano di Q23/Q34 e non sono fissati qui.
- Il controllo avviene sulla lunghezza già raggiunta dalla transazione, prima del commit. Se il file supera `max_file_bytes`, Totum annulla esplicitamente la transazione e restituisce `JournalError::CapacityExhausted` soltanto se l'annullamento riesce: nessun evento, sequenza o metadato è visibile e l'istanza resta utilizzabile. Un annullamento fallito produce `JournalError::RollbackFailed` e impone la riapertura.
- Il limite è inclusivo: raggiungerlo è ammesso, superarlo di un byte è rifiutato.
- Una scrittura che riusa spazio già allocato non estende il file e resta ammessa anche quando la manutenzione ha portato il file sopra la soglia.
- `maintenance_reserve` è la parte di limite non disponibile agli append: snapshot, retention, reset, migrazione e recupero possono usarla.
- **La soglia è preventiva e non un tetto rigido.** redb 5.0.0 estende il file geometricamente dentro la transazione e non espone un limite di dimensione; il commit durabile può allocare pagine di sistema dopo la misura e il ripristino all'apertura non è governato dal budget. Rifiutare la crescita nel backend con `set_len` blocca permanentemente il motore (`io_failed`), impedisce `rollback_growth` e rende il recupero inaffidabile. Il contratto quindi non promette un tetto rigido né un troncamento: dichiara le fasi che possono superare la soglia, cioè il commit durabile, la riserva per scelta e il ripristino, e che un rifiuto avviene prima della pubblicazione degli eventi.
- Totum non compatta e non tronca il file; lo spazio riutilizzabile dentro redb non riduce necessariamente la lunghezza. I rifiuti sono espliciti, senza ritentativi automatici e senza effetti esterni.

**Decisione — durabilità della pubblicazione iniziale.**

- `Publication::{Durable, NotDurable { detail }}` accompagna `StartupKind::FirstRun` e `StartupKind::InterruptedBootstrap`; la riapertura di un principale esistente (`Existing`) non produce una nuova pubblicazione.
- `Durable` soltanto con `platform::DirectorySync::Synced`, cioè quando la sincronizzazione della voce di directory (`fsync` sulla directory ancorata) è confermata dopo la pubblicazione; il contenuto del file è sincronizzato da redb con `sync_data`, che su macOS usa `F_FULLFSYNC` e su Linux `fsync`.
- Su Windows `sync_directory` restituisce `Unsupported`, quindi l'esito è sempre `NotDurable`; la durabilità della voce non viene dedotta da quella del file. Anche un errore di sincronizzazione produce `NotDurable`.
- `NotDurable` non è un errore: il commit e la pubblicazione sono avvenuti, l'operazione non viene ritentata e il daemon lo riporta su standard error prima della prontezza. Un errore di commit redb resta invece un esito sconosciuto che richiede la riapertura.
- Il punto di commit è il commit redb sul temporaneo, prima della pubblicazione; un principale pubblicato è già valido e le finestre di crash fra creazione, commit, pubblicazione e sincronizzazione sono coperte dalle prove già registrate in AD-014.

**Conseguenze.**

- Q34 è completo nella parte del contratto: il tetto rigido non è più un requisito aperto, è escluso dal contratto pubblicato e sostituito dalla soglia preventiva dichiarata. La durabilità dopo la perdita di alimentazione resta un limite delle prove, non una promessa del contratto.
- Nessuna modifica di comportamento e nessuna nuova dipendenza: il codice già applica il contratto; la decisione lo rende pubblico e vincolante e aggiorna i testi che lo presentavano come aperto.
- Restano aperti P10/D3, la durabilità alla perdita di alimentazione, l'isolamento fra account e i proprietari estranei di `state.lock` e `identity.json`; nessuna release è autorizzata da questa decisione.

**Prove.** `journal::tests`: budget invalido rifiutato senza toccare il file; append oltre il budget rifiutato senza traccia; annullamento fallito con riapertura obbligatoria e stato committato intatto; soglia inclusiva e un byte sotto rifiutato con la stessa crescita; rifiuto che lascia spazio a snapshot, retention e append successivi; riuso di spazio senza crescita. Crash reali prima del temporaneo, prima del commit, dopo il commit e prima della pubblicazione, dopo la pubblicazione e prima della sincronizzazione. `tests/journal.rs` verifica che la pubblicazione sia `Durable` su Unix e `NotDurable` su Windows in prima esecuzione e dopo un bootstrap interrotto; le suite `journal` sono eseguite sui runner nativi macOS, Linux e Windows. La durabilità alla perdita di alimentazione non è provata.

**Revisione.** Da rivedere quando redb offrirà un limite di dimensione, quando Windows offrirà una sincronizzazione ammessa della voce di directory, se un motore diverso permetterà un tetto rigido, e quando esisterà una prova di durabilità alla perdita di alimentazione.

## AD-026 — Isolamento fra account in CI su macOS e Windows e chiusura di D3 (P10-B)

**Data:** 4 dicembre 2026. **Stato:** autorizzata dal proprietario il 4 dicembre 2026 e attuata con la PR #9 (`92e220e`); `tb08-macos` e `tb08-windows` sono verdi su `main` nel run 47312222820, quindi **D3 è chiuso**. **Ambito:** harness e CI (`.github/scripts/tb08-macos.sh`, `tb08-windows.ps1`, `tb08-windows-agent.ps1`, `.github/workflows/ci.yml`); nessuna modifica al codice del daemon.

**Contesto.** P10 restava aperto per prove manuali su macchine dedicate mai disponibili: T3 e T20 (isolamento fra account) su macOS e Windows, T19 (ACL estese) e T15 (avvio reale al login). Le deroghe AD-016 e AD-017 hanno permesso di integrare D4–D10 con P10 aperto. Su Linux T3 e T20 erano già automatizzati in `tb08-linux`.

**Decisione.**

- T3, T20 e i casi di T19 costruibili da un amministratore passano in CI sui runner nativi, con lo stesso contratto di `tb08-linux`: vincoli d'ambiente verificati prima di ogni modifica (`TOTUM_TB08_CI=1`, `GITHUB_ACTIONS` o `CI`, `RUNNER_ENVIRONMENT=github-hosted`, privilegi), soli account e gruppi effimeri registrati e rimossi, controllo positivo sullo stesso strumento prima di ogni diniego, diniego attribuito al sistema e non a un guasto dell'harness, secondo daemon rifiutato con uscita 1 senza prontezza, stato del primo account invariato.
- **macOS (`tb08-macos`).** Account standard creati con `sysadminctl`; il secondo account agisce con `sudo -u`; home e antenati della radice sono creati dall'harness, attraversabili e senza ACL del modello di sistema. T19: voci aggiunte con `chmod +a` sulla radice (lettura, `delete_child`, `writesecurity`), tramite un gruppo creato con `dseditgroup`, marcate come ereditate (`+ai`) e su un antenato.
- **Windows (`tb08-windows`).** Account locali standard e processi avviati con il loro token e profilo caricato (`Start-Process -Credential -LoadUserProfile`), come in `windows-non-elevated`; ogni operazione del secondo account è eseguita da un agente che registra tipo di eccezione e codice, e il diniego richiede `ERROR_ACCESS_DENIED`: una violazione di condivisione non vale come diniego. Gli antenati ricevono per il secondo account soltanto lettura e attraversamento sulla sola cartella. T19: voci aggiunte con `icacls` dal proprietario sulla radice (lettura, `DC`, `WDAC`), tramite un gruppo locale ed ereditabili su un antenato.
- Ogni caso T19 ha un controllo: rimossa la voce, lo stesso avvio torna pronto; il rifiuto è quindi attribuibile alla sola voce aggiunta.
- T15 non fa parte di D3: passa alla fase di installer e distribuzione con l'attivazione dell'avvio automatico.

**Limiti.** Un secondo account ottenuto con `sudo -u` o con il token di un utente standard esercita identità e permessi del file system, non una sessione grafica: FileVault, TCC, dominio `launchd` per utente su macOS e profilo interattivo su Windows restano a T15. I casi T19 che richiedono configurazioni non costruibili nel runner (ACL di rete, volumi condivisi) restano fuori.

**Conseguenze.** Con i due job verdi su `main` D3 è chiuso; gli incrementi successivi non richiedono le deroghe AD-016 e AD-017, che restano valide per ciò che hanno coperto. Nessuna release, installer o attivazione dell'avvio automatico è autorizzata da questa decisione.

## AD-027 — Stato `unknown` e capability assenti con motivo (M1)

**Data:** 4 dicembre 2026. **Stato:** accettata e attuata; M1 autorizzato dal proprietario il 4 dicembre 2026 e implementato nella [PR #11](https://github.com/homun-app/totum-daemon/pull/11), con le 24 prove di accettazione e i 14 job della CI verdi nel run 47332816051. **Ambito:** `totum-contract` (superficie C), `registry` ed `event_normalizer` del daemon. Specifica: [M1](m1-contract.md).

**Contesto.** Il primo adapter di prodotto attraverserà questi contratti. Il 4 dicembre 2026 il proprietario ha deciso un nuovo stato `unknown`, distinto da `offline`. Un runtime può permettere di osservare e decidere una sessione avviata fuori da Totum, ma non di risponderle. Il contratto non sa dire né «stato ignoto» né «capability assente per questo motivo».

**Decisione.**

- `SessionState` ha l'ottavo valore `unknown`: l'adapter non può stabilire lo stato e non lo inventa. È diverso da `offline`, che resta la riconciliazione del catalogo per una sessione non più dichiarata.
- La sessione dichiarata nella discovery ha il campo facoltativo `unavailableCapabilities`, con voci `{ capability, reason }`. I motivi sono un insieme chiuso: `sessionNotPrepared`, `runtimeVersionUnsupported`, `previewNotEnabled`, `notImplemented`. Una capability non può essere insieme dichiarata e assente; il limite è quello delle capability dichiarate; una capability sconosciuta a questa revisione è ammessa. Il motivo spiega l'assenza e non concede mai la capability.
- Non si introduce una capability `observe`: l'osservazione è `discoverSessions` + `readStatus`.
- **La superficie C resta alla versione 1.0.** La revisione modifica il contratto di lavoro al suo posto, invece di negoziare una 1.1. Motivi: il contratto non è ancora stabile; nessun adapter o hub è distribuito fuori da questo repository; un lettore precedente ignora già il campo nuovo. Per le revisioni successive alla prima distribuzione vale invece questa regola: un valore nuovo di un insieme chiuso richiede una versione minore e non viene inviato a un interlocutore che ha negoziato la precedente.
- Il journal conserva stato e motivi con `SCHEMA_VERSION` invariato. I documenti scritti prima di M1 si leggono con una lista vuota.

**Alternative scartate.** Usare `offline` per lo stato ignoto, perché confonde «non vedo la sessione» con «non so cosa fa». Usare un testo libero come motivo, perché l'app non potrebbe tradurlo né scegliere la spiegazione. Introdurre subito la 1.1, che aggiungerebbe una negoziazione senza alcun interlocutore precedente da proteggere.

**Conseguenze.** L'app dovrà avere un glifo per `unknown` e testi per i quattro motivi. La vista delle sessioni sulla superficie B, in M3, riusa gli stessi tipi.

## AD-028 — Richieste del runtime sulla superficie C (M2.1)

**Data:** 4 dicembre 2026. **Stato:** accettata e attuata con M2.1 nella [PR #12](https://github.com/homun-app/totum-daemon/pull/12); M2 autorizzato dal proprietario il 4 dicembre 2026. **Ambito:** `totum-contract` (superficie C), adapter di riferimento. Specifica: [M2](m2-hub.md).

**Contesto.** D8 ha costruito richieste, autorizzazione e comandi, provati con richieste costruite nelle prove. La superficie C non ha però un messaggio con cui un adapter segnali che il runtime chiede una decisione o un input, né uno con cui dica che il runtime l'ha chiusa da solo. Senza questi messaggi l'hub residente di M2 non può aprire richieste reali.

**Decisione.**

- Due messaggi nuovi, adapter → hub: `requestRaised`, con i campi di `RequestDraft`, e `requestResolved`, con `sessionId`, `requestId` e `resolution` (`applied`, `outcomeUnknown`). Riusano `RequestKind`, `StructuredAction`, `ActionDigest` e `RiskClass` della superficie B.
- Una classe di rischio riportata sconosciuta si decodifica come assente, quindi `high` con conferma. Un valore non stringa resta un errore.
- La superficie C resta alla 1.0, per le ragioni di AD-027.
- L'adapter di riferimento ha due modalità di prova, `requests` e `local-decision`. La modalità `normal` non cambia.
- Le prove di processo dell'adapter usano `serde_json` come dipendenza di sviluppo. Il crate è già approvato; il perimetro aggiunge soltanto l'arco di sviluppo `totum-reference-adapter` → `serde_json`.

**Alternative scartate.** Ricavare la richiesta da un `sessionEvent` con stato `approval`: lo stato non porta l'azione né il digest, quindi la decisione non sarebbe legata all'azione. Un messaggio unico con un campo `kind` per apertura e chiusura: due tipi distinti mantengono obbligatori i campi di ciascuno.

## AD-029 — Hub residente a proprietario unico (M2)

**Data:** 4 dicembre 2026. **Stato:** accettata; si attua con M2.2 e M2.3. **Ambito:** nuovo modulo `hub`, binario `totum-daemon`, superficie A per il riepilogo.

**Decisione.**

- **Proprietario unico.** Un solo thread dell'hub possiede catalogo, journal, richieste, autorizzazione, comandi e stream. Gli altri thread comunicano con lui tramite canali: oggi l'amministrazione locale, in M3 i controller. Il nucleo non usa lock e lo stato mutabile ha un solo scrittore. È lo stesso schema a proprietario unico già usato da journal e catalogo.
- **Prontezza indipendente dagli adapter.** Un adapter assente o guasto non impedisce `pronto:` e non ferma il daemon.
- **Adapter perso, stato `unknown`.** Quando un adapter termina, le sue sessioni non concluse passano a `unknown` (AD-027) con una revisione nuova. Lo stato vecchio non resta visibile come se fosse attuale, e la sessione non diventa `offline`, che resta la riconciliazione della discovery.
- **Riavvio con attesa crescente** fino a 60 secondi; la configurazione degli adapter si legge solo all'avvio.
- **Stream come messaggi della superficie B.** Il `payload` degli eventi degli stream è un documento B: `requestUpdate` e un nuovo `sessionUpdate`. M3 aggiungerà il trasporto, non un secondo formato.
- **Tre fasi integrate separatamente** (M2.1, M2.2, M2.3), ciascuna con prove scritte prima dell'implementazione.

**Conseguenze.** Il cursore resta valido solo dentro il processo (AD-020). Dopo un riavvio dell'hub il controller riceve `resyncRequired` con `invalidCursor` e un nuovo snapshot coerente con il journal.

## AD-030 — Revisione Totum, perdita dell'adapter e supervisione dell'hub residente (M2.3)

**Data:** 4 dicembre 2026. **Stato:** accettata; si attua con M2.3 sul ramo `fabio/m2-3-resident-hub`, in attesa della revisione della PR e della CI; emendata il 4 dicembre 2026 dopo la revisione della prima tornata — discovery journalata soltanto se cambia il catalogo, perdita a ogni passaggio da `Ready`, cella del riepilogo con `Arc` — e i punti con la dicitura «seconda tornata» riportano il testo emendato. **Ambito:** `registry` ed `event_normalizer` del daemon, `hub`, `adapter_host` e `lifecycle`, nuovo modulo `resident`, `startup` e binario `totum-daemon`, superficie A del contratto, `totum status`, adapter di riferimento. Specifica: [M2](m2-hub.md), sezione M2.3.

**Contesto.** M2.2 ha lasciato l'hub in libreria, senza processo che lo possieda, e ha registrato un punto aperto: `SessionRecord.revision` era la revisione che l'adapter scrive nei suoi eventi, ma l'hub la faceva avanzare anche da sé — la discovery porta a `offline` con `revision += 1` — e un adapter che riparte ricomincia dalle proprie revisioni, che il catalogo giudicava regressive. Lo stato `unknown` dopo la perdita dell'adapter (AD-029) aggiungeva un terzo scrittore. Allo stesso tempo il daemon doveva ottenere ciò che AD-029 promette: prontezza indipendente dagli adapter, riavvio a attesa crescente e uno stato osservabile senza leggere il journal; e l'host di D6 offriva soltanto la quarantena e un backoff fissati per le prove.

**Decisione.**

- **Due contatori distinti.** `SessionRecord.revision` è la **revisione Totum**: avanza di uno a ogni cambio applicato alla sessione, qualunque ne sia l'origine (evento dell'adapter, discovery, perdita dell'adapter), e sono questi i numeri che `sessionUpdate` pubblica. Il campo nuovo `SessionRecord.source_revision` è la **revisione dell'adapter nella generazione corrente** e serve soltanto a scartare i duplicati — revisione uguale — e a rifiutare le regressioni — revisione inferiore; a ogni evento applicato prende la revisione dell'evento. Una sessione nuova nasce con entrambi a zero. `source_revision` torna a zero soltanto con la perdita dell'adapter.
- **La discovery e la revisione.** Lo stato dichiarato si applica a una sessione nota soltanto se `source_revision` è zero, cioè se la generazione corrente non ha ancora prodotto eventi per lei. Modo e capability seguono l'ultima discovery. Ogni cambio della vista di una sessione (stato, modo, capability efficaci o assenti) fa avanzare la revisione Totum di uno, una volta sola per discovery: il controller non riceve mai due viste diverse con la stessa revisione. Il passaggio ad `offline` resta com'era: la revisione avanza, `source_revision` non cambia. `RegistryEvent::Session.revision` resta la revisione dell'adapter, `sessionRevision` delle richieste (AD-028) resta la revisione dell'adapter e non si confronta con la revisione Totum. Nessuna migrazione e nessun `SCHEMA_VERSION` nuovo: un journal scritto prima di M2.3 si rilegge e il replay ricalcola entrambi i contatori; le revisioni Totum ricalcolate possono differire da quelle pubblicate allora, ma nessun journal è stato distribuito e i cursori non sopravvivono alla riapertura (AD-020).
- **Perdita dell'adapter.** Il terzo evento del dominio `registry` è `RegistryEvent::AdapterLost { adapterInstanceId }`: ogni sessione non conclusa di quell'istanza che non sia già `unknown` con `source_revision` zero passa a `unknown`, con revisione Totum più uno e revisione d'origine a zero; modalità, capability ed esito non cambiano. Se nessuna sessione cambia il catalogo non produce l'evento e nulla si journala; il replay lo riapplica allo stesso modo, nello stesso documento e con lo stesso schema.
- **Quando l'hub perde un adapter.** Se la lettura di un adapter in `pump` o durante l'avvio fallisce con un errore dell'host — processo terminato, canale chiuso, frame ostile, messaggio inatteso — o se il catalogo rifiuta uno dei suoi messaggi con un errore contestuale (`UnknownSession`, `AmbiguousSession`, `RegressiveRevision`), l'hub lo perde: ne chiede l'arresto cooperativo entro la grazia di D6 e poi lo termina, journala `AdapterLost` per la sua istanza e pubblica la vista di ogni sessione cambiata. `pump` prosegue con gli altri adapter e restituisce `Ok`; un avvio fallito non è un errore dell'hub e lascia l'adapter in `Stopped`. Gli errori del journal e di codifica restano `Faulted` come in M2.2. Le richieste aperte di un adapter perso non cambiano: la scadenza le chiude, e una richiesta ripresentata dalla generazione nuova passa da `readmit`.
- **Ogni passaggio da `Ready` a uno stato diverso produce la perdita** (seconda tornata). L'hub applica la perdita nel punto in cui vede l'host cambiare stato: anche una consegna che lascia l'host non pronto — un evento incoerente arrivato mentre l'host attendeva l'operazione mette fine alla generazione — perde l'adapter nello stesso punto, senza aspettare la lettura successiva. `Hub::mark_lost` applica la stessa perdita a un adapter configurato che non è più pronto ed è idempotente: nulla si journala se nessuna sessione cambia, un adapter ancora pronto o senza istanza dichiarata non cambia nulla. Il supervisore la chiama ogni volta che conclude che un adapter non è pronto. Restano fuori `Hub::close` e l'arresto dell'hub bloccato, dove il catalogo non cambia per scelta e all'avvio seguente è `mark_detached_unknown` a segnare le sessioni scollegate.
- **Sessioni scollegate all'avvio.** `Hub::mark_detached_unknown` journala `AdapterLost` per ogni istanza che ha sessioni non concluse e nessun adapter `Ready` con quell'identità, pubblica le viste e restituisce quante sessioni sono cambiate. Il daemon la chiama una volta subito dopo `Hub::open`: lo stato journalato di una vita precedente non è attuale finché l'adapter non lo ridichiara. `Hub::open` non la chiama da sé, così la riapertura di M2.2 continua a non pubblicare nulla.
- **Nuova discovery.** `Hub::rediscover` ripete discovery e collegamenti di un adapter pronto, collegando le sessioni non concluse che non erano ancora collegate, con la stessa barriera e la stessa prima lettura di `start_adapter`, che la riusa.
- **La discovery si journala soltanto se cambia il catalogo** (seconda tornata; corregge un difetto di questa specifica, che applicava la regola di D7 «la discovery viene journalata sempre» a una discovery ripetuta ogni trenta secondi). Cambia il catalogo tutto ciò che l'evento porterebbe: runtime, progetti, sessioni nuove, stato, modo, capability efficaci, capability assenti e il passaggio ad `offline`, oltre all'identità dichiarata dell'adapter. Una discovery identica non produce `RegistryEvent::Discovery`, non scrive nulla e non pubblica viste; `Registry::apply_discovery` restituisce `None` e `DiscoveryOutcome::is_journaled` lo dichiara. Il replay resta identico, perché applicare lo snapshot che non ha cambiato nulla non cambierebbe nulla, e un journal scritto prima si rilegge senza migrazione. Senza questa regola il daemon con un adapter avrebbe scritto circa 1,5 KiB ogni trenta secondi, cioè circa 4 MiB al giorno, raggiungendo la soglia provvisoria del journal in circa due giorni.
- **Nessuna quarantena nel daemon.** `HostConfig` riceve la bandiera pubblica `quarantine`, vera con `HostConfig::new` come in D6: le prove di D6 sulla quarantena restano invariate. Il daemon la pone a falso: un avvio fallito o un contenuto incoerente terminano il processo e lasciano l'host `Stopped`. `restart` e le costanti di prova dell'host restano; la politica di riavvio appartiene al solo modulo `resident`.
- **Supervisione a proprietario unico.** `resident::Supervisor` possiede l'hub sul thread dell'hub e per ogni adapter configurato tiene i fallimenti consecutivi, l'istante dell'ultimo fallimento e l'istante in cui è diventato pronto. Un giro: `pump` con un budget di 100 ms; `start_adapter` per ogni adapter non pronto il cui tentativo è dovuto; azzeramento dei fallimenti quando l'adapter è pronto da `STABLE_AFTER` (60 secondi); `rediscover` per ogni adapter pronto ogni `DISCOVERY_INTERVAL` (30 secondi); pubblicazione del riepilogo. Il primo avvio di ogni adapter è dovuto subito; un fallimento o una perdita osservata dal giro incrementa i fallimenti e rende il tentativo successivo dovuto dopo `backoff_delay`: zero con nessun fallimento, poi 1, 2, 4, 8, 16, 32 secondi e 60 secondi da sette fallimenti in poi. L'attesa è una durata misurata dall'ultimo fallimento, mai un istante calcolato in anticipo: non esiste un trabocco che possa rendere il tentativo immediato. Le costanti sono pubbliche e non sono configurabili.
- **Hub bloccato.** Se `pump` o un'altra chiamata restituisce `Faulted` o un errore di journal, il supervisore pubblica il riepilogo con stato `faulted`, ferma gli adapter e il thread termina: il daemon resta in esecuzione e continua a rispondere a `getStatus`. Lo stesso esito segue a un panico del thread dell'hub, che altrimenti morirebbe lasciando gli adapter senza supervisione: il ciclo è protetto e nessun adapter resta in esecuzione.
- **Nessuna attesa attiva.** Se un giro non applica messaggi e non avvia nulla, il thread attende al più `IDLE_WAIT` (50 ms) prima del giro seguente.
- **Riepilogo nella superficie A.** `statusReport` riceve il campo facoltativo `hub`; un rapporto senza il campo resta valido e non lo scrive, il daemon di M2.3 lo porta sempre. `state` è `running` oppure `faulted`; `adapters` elenca al più 16 voci in ordine di nome e con nomi distinti, ciascuna con stato `starting` (nessun tentativo concluso), `ready` o `backoff`, la generazione dell'host — zero prima del primo avvio — e i fallimenti consecutivi; `sessions` conta il catalogo diviso fra `ended` e `byState`, con voci in ordine di nome dello stato, stati distinti e `count` maggiore di zero, e la somma dei `count` più `ended` deve dare `total`. Un valore sconosciuto di un insieme chiuso, un campo obbligatorio assente e ogni vincolo violato sono rifiutati sul campo `hub`; i campi sconosciuti si ignorano come nel resto del contratto.
- **Il riepilogo è pubblicato dal thread dell'hub.** La cella che lo contiene è un `Arc<Mutex<Option<Arc<HubSummary>>>>` condiviso con `Status`, l'unica memoria condivisa fra il thread dell'hub e il canale amministrativo. Il lock resta tenuto soltanto per copiare l'`Arc` o sostituire il valore — sotto il lock non si copia mai il riepilogo — e mai durante un'operazione di I/O; `getStatus` legge la cella e non attende mai il thread dell'hub. La cella non contiene stato di dominio: lo scrittore resta uno solo (AD-029). Il thread pubblica soltanto alla fine di un giro che ha fatto qualcosa, perché senza un giro con lavoro il riepilogo non può cambiare; il primo riepilogo, con gli adapter `starting` a generazione zero, è pubblicato prima che il thread parta.
- **Avvio del daemon.** Dopo `start()` — identità, configurazione, journal ed endpoint come oggi — `adapters.json` è letto una sola volta con il lettore di D10: assente, nessun adapter; illeggibile, malformato o con un adapter non ammesso, avvio non riuscito con codice 1, messaggio che nomina il file e nessuna prontezza. L'adapter `reference` riceve il programma della voce, nessun argomento, prodotto `reference`, superficie `synthetic` e nessuna quarantena. Il nome è verificato anche da `resident::configured_adapters`, voce per voce e con un errore proprio che nomina il file, e non soltanto dal lettore di D10: se un incremento futuro ammettesse nel file un adapter di prodotto, l'hub residente continuerebbe a rifiutarlo finché non sarà collegato esplicitamente. Poi `Hub::open` sul journal ceduto dallo `Startup`, `mark_detached_unknown`, il primo riepilogo e il thread dell'hub. La riga di prontezza non attende alcun adapter: un adapter che non parte, o un programma assente, non la impedisce. L'hub usa la policy prudente di AD-019.
- **`totum status`.** Se il rapporto porta `hub`, dopo le righe di oggi stampa `Hub: attivo` — oppure `Hub: bloccato` — una riga per adapter con stato, generazione e fallimenti consecutivi, il totale delle sessioni con le concluse e una riga per ogni stato rappresentato. Senza `hub` non stampa nulla di nuovo.
- **Adapter di riferimento.** La modalità di prova `exit-once <marcatore>` crea il file marcatore se manca, si comporta come `normal` e termina con codice zero 300 ms dopo aver risposto al primo ping; se il marcatore esiste si comporta come `normal`. È l'unico file che il riferimento tocca. Nessun'altra modalità cambia.
- **Nessuna dipendenza nuova, nessuna versione di protocollo cambiata e nessun `SCHEMA_VERSION` incrementato.**

**Alternative scartate.**

- **Un solo contatore con l'ultima generazione memorizzata:** gli eventi di generazioni diverse non hanno un ordine confrontabile e distinguere le generazioni avrebbe richiesto un campo nuovo nel journal, cioè una migrazione.
- **Azzerare la revisione senza journalare la perdita:** al replay il catalogo avrebbe giudicato regressive le revisioni della generazione nuova; l'evento `AdapterLost` rende il replay identico al catalogo live senza migrare nulla.
- **La quarantena anche nel daemon:** un adapter che fallisce cinque volte resterebbe fermo finché qualcuno lo riattiva, e il daemon non ha un comando per farlo; AD-029 dichiara invece il riavvio a attesa crescente fino a 60 secondi.
- **Il backoff nell'host:** la politica di riavvio è una decisione di chi supervisiona; l'host resta la libreria di D6 con le sue costanti di prova.
- **Attendere gli adapter prima della prontezza:** rifiutato da AD-029; un adapter assente o guasto non deve fermare il daemon.
- **Leggere il journal in `getStatus` per costruire il riepilogo:** avrebbe messo due lettori sullo stesso stato e avrebbe fatto attendere al canale il thread dell'hub; la cella è l'unica memoria condivisa e non contiene stato di dominio.
- **Comandi al thread dell'hub tramite canali:** è il disegno che AD-029 prevede per M3, quando i controller raggiungeranno l'hub; in M2.3 nessun comando lo raggiunge e il supervisore è l'unico proprietario.
- **Pubblicare il riepilogo a ogni giro:** venti volte al secondo avrebbe copiato e serrato la cella senza che nulla cambiasse.
- **Terminare subito l'adapter perso:** l'arresto cooperativo di D6 concede la grazia di due secondi e poi termina; un processo già terminato non costa alcuna attesa.
- **Journalare ogni discovery e rimandare a Q23 la retention (scartato nella seconda tornata):** una discovery identica non porta nulla che il catalogo non abbia già e il replay non ne ha bisogno; scriverla ogni trenta secondi riempiva il journal in circa due giorni e lasciava la correzione a una decisione ancora aperta.
- **Un istante assoluto per il prossimo tentativo (scartato nella seconda tornata):** la somma poteva traboccare e il ripiego rendeva il tentativo immediato; un'attesa misurata come durata dall'ultimo fallimento non ha trabocchi.
- **Affidare il solo lettore di D10 al rifiuto di un adapter non ammesso (scartato nella seconda tornata):** l'hub residente deve rifiutare da sé ciò che non avvia, perché il formato del file potrà ammettere altri nomi prima che l'hub li sappia avviare.

**Conseguenze.**

- Il controller vede la revisione Totum crescere sempre, anche fra generazioni: dopo una perdita e un riavvio le sessioni tornano con gli stessi identificativi Totum, perché l'adapter di riferimento conserva `adapter_instance_id`.
- Il nucleo dell'hub resta senza lock e senza thread; la sola memoria condivisa del processo è la cella del riepilogo.
- `start_adapter` e `rediscover` restituiscono `Ok(0)` quando l'adapter non parte o si perde: la supervisione legge lo stato dell'host per sapere che il tentativo è fallito. Restano errori le precondizioni del chiamante — adapter sconosciuto o già in esecuzione — e le scritture fallite.
- Nell'hub bloccato gli adapter sono fermi: un adapter già avviato resta `backoff`, perché nessun nuovo tentativo seguirà finché il daemon non riparte, e lo stato `faulted` dell'hub lo dichiara.
- Il daemon avvia soltanto l'adapter di riferimento elencato in `adapters.json`; nessun adapter di prodotto è pubblico e nessun agente reale è collegato.
- Il journal non cresce con le discovery identiche: una discovery periodica che trova il catalogo com'era non lascia record e il replay non ne sente la mancanza.

**Limiti.** Le prove sono eseguite su macOS; Linux e Windows sono compilati per i target incrociati e non eseguiti in locale. Una prova con due adapter non è possibile con il riferimento, che dichiara un'istanza fissa: la prosecuzione di `pump` con gli altri adapter dopo una perdita è provata dal codice e da una sola adapter. Le richieste aperte di un adapter perso restano pendenti fino alla scadenza. La supervisione non scrive record diagnostici di D10: perdita e riavvio si osservano soltanto con `totum status`. L'hub non legge `policy.json`: la policy locale di D10 non alimenta ancora la classificazione, che nessun controller può sfruttare prima di M3. Il thread dell'hub fa un sondaggio ogni 50 ms, senza attesa attiva ma anche senza una notifica dall'host. La politica di supervisione non è configurabile e i suoi valori non sono misurati. Dalla seconda tornata di M2.3 la discovery periodica si journala soltanto quando cambia il catalogo: il journal cresce ormai con gli eventi di sessione, le viste pubblicate e le perdite, ma il budget resta la soglia provvisoria di 8 MiB di AD-025 e nessuna retention è pianificata né esposta da un comando. La durabilità alla perdita di alimentazione non è provata.

**Revisione.** Con M3, quando i comandi dei controller raggiungeranno il thread dell'hub; con il primo adapter di prodotto, che potrà dichiarare istanze diverse per processo e che `configured_adapters` dovrà essere autorizzata ad avviare; quando la policy locale dovrà alimentare l'hub e la supervisione dovrà lasciare record diagnostici; e per la capacità del journal, con una decisione su Q23 e sulla retention.

## AD-031 — Grant gerarchici (M3)

**Data:** 4 dicembre 2026. **Stato:** accettata, attuata con M3.1 il 4 dicembre 2026; scelte e scostamenti nell'[esito dell'implementazione](m3-controller.md#esito-dellimplementazione-4-dicembre-2026). **Ambito:** `streaming`, `authz`, `hub`; sostituisce la regola di D9 (AD-020) secondo cui un controller vede «esattamente le destinazioni elencate nei propri grant, senza implicazioni gerarchiche».

**Problema.** Gli eventi di M2.2 hanno destinazione `session:<id Totum>`, e gli identificativi nascono con la discovery. Un controller con grant fissi non può elencarli in anticipo: con `hub` non vede nulla, perché nessun evento ha destinazione `hub`. Il controller `local-test` di M3 e ogni controller futuro hanno bisogno di grant che restino validi mentre nascono sessioni.

**Decisione.**

- **Copertura gerarchica.** `hub` ⊇ `project:<p>` ⊇ `session:<s>`. Un grant copre una sessione se contiene `hub`, il progetto della sessione o la sessione stessa. La stessa copertura vale per la visibilità negli stream e per l'autorizzazione delle decisioni.
- **Ambito completo nell'evento.** Un evento di sessione porta anche il progetto della sessione (`project`, facoltativo nel journal), così il filtro non consulta il catalogo e la visibilità di un evento passato non cambia se il catalogo cambia.
- **Compatibilità.** Un evento senza `project`, scritto prima di M3.1, è coperto soltanto da `hub` e dalla sua sessione. Nessuna migrazione e nessun `SCHEMA_VERSION` nuovo. Un registro dei controller salvato prima di M3.1 con grant `hub` o di progetto ne vede allargato il significato: da corrispondenza esatta a copertura di ogni sessione dell'ambito, anche nell'autorizzazione. Il cambio è accettato senza migrazione perché il daemon non è mai stato distribuito e quei registri esistono soltanto in prove locali; dopo il primo rilascio un cambio di semantica dei grant richiederà una nuova versione del registro e una nuova conferma.
- **Cursori e revisione dei grant invariati** (AD-020): un cambio dei grant chiude gli stream con `grantsChanged`.

**Alternative scartate.**

- **Pubblicare ogni evento su tre destinazioni:** triplica journal e consegne e lascia la deduplicazione al client.
- **Aggiornare i grant a ogni sessione nuova:** ogni sessione cambierebbe la revisione dei grant e chiuderebbe gli stream (D9), quindi è inutilizzabile.
- **Risolvere il progetto dal catalogo al momento del filtro:** la visibilità di un evento passato dipenderebbe dallo stato corrente del catalogo, e lo snapshot dopo la riapertura non sarebbe più riproducibile.

**Conseguenze.** Il modello di permessi diventa a ambiti, quello standard. Il controller `local-test` ha il grant `hub` e vede tutto ciò che l'hub pubblica.

**Attuazione (M3.1, 4 dicembre 2026).** `streaming::Grants::covers` e `authz::Grant::covers_session` applicano la stessa regola alla visibilità degli eventi e all'autorizzazione delle decisioni; `StreamEvent.project` porta l'ambito nell'evento, che l'hub valorizza per ogni `sessionUpdate` e `requestUpdate`; in `submit` l'hub legge il progetto della sessione dal catalogo e verifica la copertura come primo controllo dopo il controller. Le sottoscrizioni e le letture per destinazione, che non hanno un evento da leggere, seguono la regola senza progetto: `hub` copre ogni destinazione e ogni altra copre soltanto se stessa. Nessun journal migrato e nessuno schema nuovo. Dettagli in [m3-controller.md](m3-controller.md).

**Limiti.** Il progetto è l'identificativo dichiarato dall'adapter, quello che la vista `sessionUpdate` pubblica già. Due adapter che dichiarano lo stesso `projectId` sono coperti dallo stesso grant di progetto finché non esisteranno identificativi Totum per i progetti. In M3 nessun controller usa grant di progetto.

**Revisione.** Quando esisteranno identificativi Totum per i progetti, o il primo controller con grant di progetto.

## AD-032 — Endpoint locale del controller (M3.2)

**Data:** 5 dicembre 2026. **Stato:** accettata, attuata con M3.2 il 5 dicembre 2026; scelte e scostamenti nell'[esito dell'implementazione](m3-controller.md#esito-dellimplementazione-5-dicembre-2026). **Ambito:** modulo `controller`, `resident`, `startup`, CLI; estende AD-015, AD-023 e AD-029. Specifica in [m3-controller.md](m3-controller.md#m32--endpoint-del-controller-e-cli-macos-e-linux).

**Problema.** La superficie B esiste come libreria (D8, D9, M3.1) ma nessun processo la serve. M3 deve farla usare dalla CLI sullo stesso account, senza aprire una superficie che resti in ascolto quando nessun controller è abilitato e senza che un client lento rallenti l'hub.

**Decisione.**

- **Endpoint condizionato.** `controller.sock` esiste soltanto se `local-test` è attivo, con nome e grant fissi, nel registro letto all'avvio. Una voce alterata a mano non abilita nulla.
- **Stesso modello di sicurezza del canale amministrativo:** socket nella radice 0700, evidenza persistita, verifica dell'UID del peer da entrambe le parti, cornice e limiti invariati. L'identità è dell'account: ogni processo dello stesso account parla come `local-test`.
- **Proprietario unico dell'hub (AD-029).** Le connessioni parlano con il thread dell'hub soltanto per canali. Il canale in uscita di ogni connessione è limitato: se è pieno, l'hub chiude lo stream e la connessione, e il client riprende con il cursore. Il giro attende le richieste con `recv_timeout` invece di dormire.
- **Rifiuti dell'autorizzazione come ricevute.** Due codici nuovi del contratto: `confirmationRequired`, riprovabile, e `permissionDenied`, non riprovabile. La versione del contratto resta 1.0 (AD-027).
- **macOS e Linux prima di Windows.** La named pipe del controller arriva con M3.3, con l'autenticazione di AD-024.

**Alternative scartate.**

- **Servire il controller sul canale amministrativo.** Mescola una superficie a richiesta e risposta di cinque secondi con stream che durano ore, e non permette di chiudere la superficie B quando `local-test` è spento.
- **Endpoint sempre presente, rifiuto alla connessione.** Lascia una superficie in ascolto senza controller abilitato.
- **Accodare senza limite verso un client lento.** Fa crescere la memoria del daemon al ritmo del journal; disconnettere e riprendere con il cursore è il comportamento previsto da D9.
- **Mappare i rifiuti su `invalidPayload`.** Nasconde al controller se deve confermare o se non ha il permesso.

**Conseguenze.** Abilitare o disabilitare `local-test` richiede il riavvio del daemon, coerente con il rifiuto delle modifiche al registro a daemon in esecuzione. La CLI diventa il primo client reale della superficie B.

**Attuazione (M3.2, 5 dicembre 2026).** L'endpoint è una tipologia del canale amministrativo (`admin::EndpointKind`), non una copia: stesse primitive di creazione, evidenza, sonda e recupero, con evidenza dal magico proprio, così quella di un socket non dichiara la creazione dell'altro. Il thread dell'hub attende le richieste con `recv_timeout` al posto del sonno, serve al più 64 richieste per giro e per ogni stream aperto accoda le consegne di `poll` a lotti di 32 e, dopo 10 secondi di silenzio, un battito. Una connessione oltre il limite di 4 è chiusa in scrittura appena accettata. Un rifiuto dell'autorizzazione è una ricevuta `rejected` con `confirmationRequired` oppure `permissionDenied` e il solo nome della variante come dettaglio; ogni altro errore dell'hub su un comando chiude la connessione, salvo quello che coinvolge una scrittura e blocca l'hub. Gli eventi dell'amministrazione, che hanno destinazione `hub` ma non sono documenti della superficie B, non si consegnano. `commandLookup` è ristretto al controller che ha registrato il comando. Dettagli e limiti in [m3-controller.md](m3-controller.md).

**Revisione.** Con il primo controller remoto, che porterà un'identità del controller distinta dall'account; la named pipe di Windows, già rinviata a M3.3, è attuata in [AD-033](#ad-033--named-pipe-del-controller-su-windows-m33).

## AD-033 — Named pipe del controller su Windows (M3.3)

**Data:** 5 dicembre 2026. **Stato:** accettata, attuata con M3.3 il 5 dicembre 2026; scelte, scostamenti e limiti nell'[esito dell'implementazione](m3-controller.md#esito-dellimplementazione-m33-5-dicembre-2026). **Ambito:** backend Windows dei moduli `admin` e `controller`, `resident`, `startup`, la CLI e l'adapter di riferimento. Specifica in [m3-controller.md](m3-controller.md#m33--named-pipe-del-controller-su-windows).

**Contesto.** AD-032 porta l'endpoint del controller su macOS e Linux e rinvia Windows a M3.3, come D5.3 ha fatto per il canale amministrativo. La pipe amministrativa serve uno scambio domanda e risposta; lo stream del controller tiene invece aperta la connessione per ore, con un thread che legge e uno che scrive contemporaneamente.

**Alternative valutate.**

- **Pipe con handle sincroni e due thread.** Su un handle sincrono Windows serializza le operazioni dello stesso oggetto file: una `ReadFile` in attesa del prossimo comando blocca la `WriteFile` del battito o della consegna. Rifiutata.
- **Due pipe per connessione, una per direzione.** Raddoppia istanze, nomi e verifiche e rompe la simmetria con Unix. Rifiutata.
- **Socket di dominio Unix di Windows (`AF_UNIX`).** Disponibili da Windows 10 1803, ma senza verifica del peer equivalente a `SO_PEERCRED` e senza DACL sul socket con le primitive già ammesse; scelta diversa da quella del canale amministrativo. Rifiutata.
- **Named pipe sovrapposta con le scelte di AD-024.** Stesso nome per account, DACL protetta, prima istanza esclusiva, impersonazione sul server e verifica del processo sul client; I/O sovrapposto con un evento per operazione e `CancelIoEx` alla scadenza. Scelta.

**Decisione.** `\\.\pipe\totum-controller-<SID>`, esistente solo con `local-test` attivo e intatto; protezioni e autenticazione dei due estremi di AD-024, con la verifica del client legata alla connessione sul primo frame; al più 4 istanze connesse; handle sovrapposti su server e client, perché lettura e scrittura della stessa connessione procedano in parallelo. Il backend Windows di `admin` si generalizza sul nome e sul limite delle istanze. L'adapter di riferimento deduce la modalità dal nome dell'eseguibile quando non riceve argomenti, perché su Windows non c'è uno script che la passi.

**Conseguenze.** `watch`, `decide` e `reply` funzionano sui tre sistemi con lo stesso comportamento osservabile. Il rifiuto fra account sulla pipe del controller è garantito dalla DACL e dall'impersonazione, ma non è ancora provato con due account reali: l'estensione dell'harness TB-08 all'endpoint del controller è un incremento separato. Nessuna dipendenza nuova.

**Attuazione (M3.3, 5 dicembre 2026).** Il backend Windows di `admin` si generalizza senza duplicazione: `EndpointKind::pipe_prefix` distingue i due nomi, `PipeEndpoint` apre il nome per account con la prima istanza esclusiva e cede al servizio le istanze fino al limite della tipologia — 8 per il canale amministrativo, 4 per il controller —, e autenticazione del client, apertura e verifica del processo server sono le stesse funzioni per i due endpoint. Il servizio di una connessione è lo stesso del socket (`controller::connection`) e il trasporto è l'unico punto che distingue la piattaforma (`controller::transport`): su Windows l'istanza sovrapposta è condivisa dal thread che legge e da quello che scrive, con una struttura `OVERLAPPED` e un evento per operazione. La chiusura di un lato annulla con `CancelIoEx` l'operazione in attesa dell'altro, così la lettura senza scadenza non resta appesa; la scadenza di 5 secondi vale per frame iniziati e per ogni scrittura, e un'operazione annullata non ha trasferito nulla. L'istanza è scollegata e riusata soltanto quando anche il thread che scrive è terminato. Il client rifiuta un processo server che non è `totum-daemon.exe` accanto a `totum` con un errore proprio, `UnverifiedServer`, che vale come endpoint non raggiungibile (uscita 3) e non si riprova. Il thread dell'hub attende le richieste al posto di dormire anche su Windows. `totum doctor` mostra l'endpoint del controller sui tre sistemi senza aprirlo. L'adapter di riferimento deduce la modalità dal nome dell'eseguibile quando non riceve argomenti. Nessuna dipendenza nuova e nessuna feature nuova di `windows-sys`. Le prove di accettazione sono eseguite dal job `windows-non-elevated` con token non elevato dal commit `88fe973` del 5 dicembre 2026, insieme alle prove unitarie del backend e dell'endpoint; l'esito della prima esecuzione e la revisione sono nell'[esito dell'implementazione](m3-controller.md#esito-dellimplementazione-m33-5-dicembre-2026).

**Revisione.** Con l'harness TB-08 esteso all'endpoint del controller e con il primo controller remoto.

## AD-034 — Avviso di discovery dall'adapter (M5.1)

**Data:** 6 dicembre 2026. **Stato:** accettata, attuata con M5.1 il 6 dicembre 2026. **Ambito:** contratto della superficie C, host, hub, `resident`, adapter di riferimento. Specifica in [m5-1-discovery-hint.md](m5-1-discovery-hint.md).

**Contesto.** L'hub verifica la provenienza di `requestRaised` sul proprio catalogo, che si aggiorna soltanto con le discovery, ripetute ogni 30 secondi dal daemon residente. Un adapter che scopre una sessione pronta alle approvazioni dopo l'ultima discovery deve trattenere la richiesta fino a quella successiva: fino a 30 secondi di ritardo sul controller mentre il runtime attende.

**Alternative valutate.**

- **Accorciare l'intervallo della discovery.** Riduce il ritardo senza eliminarlo e moltiplica il lavoro di ogni adapter anche quando nulla cambia. Rifiutata.
- **Rifare la discovery dopo ogni `requestRaised` non verificata, invece di sospendere.** Indebolisce AD-019: una richiesta non verificata smetterebbe di essere una violazione e diventerebbe un modo per forzare discovery. Rifiutata.
- **Capability dichiarate nell'evento di sessione.** Sposta nel `sessionEvent` una parte della discovery e obbliga il catalogo a due fonti di capability. Rifiutata.
- **Avviso esplicito dell'adapter che chiede una discovery presto, con la provenienza invariata.** Scelta.

**Decisione.** Messaggio `discoveryHint` della superficie C, con gli identificativi del runtime delle sessioni cambiate, informativi. L'hub rifà la discovery dell'intero adapter entro un secondo, al più una volta al secondo per adapter, fondendo gli avvisi ravvicinati. Perché un adapter lento non usi gli avvisi per monopolizzare il thread dell'hub, l'intervallo si misura dalla fine della discovery precedente ed è almeno dieci volte la sua durata, e il supervisore serve al più una discovery per avviso per giro fra tutti gli adapter. L'avviso non concede capability, non si journala e non si pubblica; la verifica della provenienza resta quella di M2.2. Versione del contratto invariata (AD-027, AD-028).

**Conseguenze.** Il ritardo di una richiesta su una sessione appena pronta scende da fino a 30 secondi a circa uno. Un adapter ostile può chiedere al più una discovery al secondo, e le sue discovery per avviso occupano al più circa un decimo del thread dell'hub, senza effetti sul catalogo oltre a quelli che la discovery stessa produrrebbe. Un adapter che invia l'avviso richiede un hub con M5.1; l'adapter Claude Code lo adotterà in un passo separato.

**Attuazione (M5.1, 6 dicembre 2026).** `discoveryHint` è nel crate `totum-contract` come messaggio della sola superficie `adapter`, con `sessionIds` informativo; l'host lo consegna come le richieste del runtime, anche quando arriva mentre attende una discovery, un'operazione o un ping; l'hub in libreria si limita a segnare l'adapter (`Hub::is_hinted`) e `pump` non rifà mai la discovery da sé. Il supervisore del daemon residente serve l'avviso nel giro che lo legge. Dopo una discovery che ha servito un avviso l'adapter attende il più lungo fra un secondo dal giro (`HINT_DISCOVERY_INTERVAL`) e undici volte la durata della discovery (`HINT_DISCOVERY_SPACING`), cioè dieci volte la durata dalla sua fine, misurata con l'orologio del supervisore: ogni volta che dieci volte la durata supera un secondo è l'attesa qui decisa, mentre per una discovery di pochi millisecondi, come quella dell'adapter di riferimento, resta il secondo dal giro, come già fissano le prove scritte. Ogni giro serve al più una discovery per avviso fra tutti gli adapter, quella dell'adapter che attende da più tempo; la discovery fatta per un avviso vale anche come periodica e quella periodica di un adapter segnato serve l'avviso. Le 13 prove di accettazione passano senza modifiche. Le prove unitarie del supervisore sono deterministiche — istante del giro e orologio delle durate iniettati, adapter di prova senza processo — e coprono la discovery lunga, la quota di una discovery per giro con due adapter e la discovery periodica che serve l'avviso. Nessuna dipendenza nuova e nessun `unsafe`. Scelte, scostamenti e limiti nell'[esito dell'implementazione](m5-1-discovery-hint.md#esito-dellimplementazione-6-dicembre-2026).

**Revisione.** Se una discovery completa diventa costosa per adapter con molte sessioni, l'hub potrà usare `sessionIds` per una discovery mirata, con un messaggio della superficie C distinto.

## AD-035 — `adapters.json` schema 2: adapter di prodotto con argomenti (M7.1)

**Data:** 8 dicembre 2026. **Stato:** accettata, attuata con M7.1 l'8 dicembre 2026. **Ambito:** `administration/adapters`, `administration::enable_adapter`, `resident`, CLI `totum agents`, adapter di riferimento, documentazione. Specifica nel piano M7 del monorepo privato, autorizzata dal proprietario l'8 dicembre 2026; prove di accettazione in `crates/totum-daemon/tests/m2_3_resident.rs` (`m7_1_p01`) e `crates/totum-cli/tests/d10_commands.rs`.

**Contesto.** Il collaudo end-to-end del passo 2 (M7) deve provare il daemon residente con l'adapter Claude Code reale, ma il residente avvia soltanto l'adapter di riferimento: lo schema 1 di `adapters.json` ammette il solo nome `reference`, `resident::resident_adapter` impone prodotto `reference`, superficie `synthetic` e nessun argomento, e l'adapter Claude Code dichiara `claude-code`/`cli` e richiede `--claude`, `--observe-root` e `--hook-socket`. Senza un incremento pubblico, il collaudo potrebbe solo girare contro un banco privato che incorpora la libreria dell'hub, e non proverebbe il daemon residente.

**Alternative valutate.**

- **Banco di prova privato che parla la superficie C al posto del daemon.** Non prova il residente e duplica la supervisione. Rifiutata.
- **Argomenti fuori dal file, variabili d'ambiente o un secondo file di configurazione.** Sposta la configurazione dell'adapter fuori dal documento che già la elenca, e l'ambiente del daemon non è sotto il controllo dell'amministrazione locale in modo verificabile. Rifiutata.
- **Schema 2 con `product`, `surface` e `arguments` per voce, schema 1 invariato.** Scelta.

**Decisione.** `adapters.json` schema 2 porta, per ogni voce, `name`, `program`, `product`, `surface`, `arguments` e `revision`. I nomi ammessi sono quelli di una tabella chiusa: `reference` dichiara `reference`/`synthetic` senza argomenti, `claude-code` dichiara `claude-code`/`cli`. Prodotto e superficie della voce devono coincidere con quelli della tabella, e l'host li confronta comunque con l'`adapterHello`: un adapter incoerente non diventa pronto. Gli argomenti sono passati verbatim, al più 32, ciascuno di al massimo 4096 byte e senza NUL; i percorsi restano responsabilità dell'amministratore. Lo schema 1 resta valido con il solo `reference` e non viene riscritto finché si abilita il solo riferimento; la prima voce diversa porta il documento allo schema 2, e una voce identica non cambia nulla. La revisione avanza quando programma o argomenti cambiano. `totum agents enable <nome> --program … [--product …] [--surface …] [--arg …]… --confirm` è la forma generale; `agents --enable-adapter` resta l'abbreviazione del riferimento. La supervisione è quella di AD-030, invariata; una modifica ha effetto al riavvio.

**Conseguenze.** Il daemon residente può avviare un adapter di prodotto dichiarato, con gli argomenti del file, e il collaudo M7 prova il percorso reale. Nessun adapter di prodotto è pubblico: il repository contiene soltanto la tabella dei nomi e l'avvio. Un file con un nome, un prodotto o una superficie non ammessi ferma l'avvio con codice 1 e un messaggio che nomina `adapters.json`, come già faceva lo schema 1. Nessuna dipendenza nuova.

**Attuazione (M7.1, 8 dicembre 2026).** `adapters::parse` sonda `schemaVersion` e interpreta lo schema 1 o 2 con tipi di documento distinti e `deny_unknown_fields`; la voce in memoria è normalizzata con prodotto e superficie della tabella. `Adapters::enable` prende nome, programma e argomenti, rifiuta i nomi fuori tabella, il riferimento con argomenti e gli argomenti oltre i limiti, e porta il documento allo schema 2 alla prima voce diversa. `resident::resident_adapter` ricava prodotto e superficie da `declared_identity` e passa gli argomenti a `HostConfig.arguments`; `ResidentError::UnsupportedAdapter` nomina entrambi i nomi ammessi. La CLI espone `agents enable`, valida `--product` e `--surface` contro la tabella prima di toccare lo stato (uscita 2 in caso di contraddizione) ed elenca prodotto, superficie e numero di argomenti. L'adapter di riferimento riceve la modalità `declared <prodotto> <superficie>`, che generalizza `foreign-product` per la prova dell'avvio residente senza un adapter di prodotto pubblico: gli argomenti arrivano dal file e una prova a script registra quelli ricevuti e verifica che l'adapter diventi pronto dichiarando la coppia. Le prove coprono lettura e rifiuti dei due schemi, l'avanzamento a schema 2, l'identità e gli argomenti verbatim nel processo figlio, e lo schema 1 invariato; `cargo fmt --check`, `clippy`, `test --locked` e `build --locked` passano in locale.

**Revisione.** Con il collaudo M7 e, se il report lo richiede, con le correzioni ai contratti B e C.

## AD-036 — Esito osservato dopo un esito incerto (C2)

**Data:** 9 dicembre 2026. **Stato:** accettata, attuata con C2 il 9 dicembre 2026. **Ambito:** `requests`, hub, adapter di riferimento, documentazione. Specifica in [c2-observed-outcome.md](c2-observed-outcome.md). Correzione C2 del collaudo M7 del monorepo privato, autorizzata dal proprietario il 9 dicembre 2026.

**Contesto.** Il collaudo end-to-end del passo 2 ha mostrato che un'approvazione remota può essere riportata come riuscita senza effetto: l'hook del runtime conferma di aver ricevuto la decisione, non che il runtime l'abbia applicata. Se la decisione presa localmente nel terminale vince la gara, l'hub dichiara `succeeded` e la richiesta risulta `applied`. La correzione ha due metà: l'adapter non deve dichiarare `succeeded` finché non ha osservato l'effetto, e deve rispondere altrimenti `outcomeUnknown` con un motivo; l'hub deve poter registrare un effetto che arriva dopo, perché altrimenti un adapter onesto resterebbe per sempre con un esito incerto che il runtime ha invece risolto.

**Alternative valutate.**

- **Esito asincrono delle operazioni: l'hub non attende più `operationResult`, il comando resta `dispatched` e l'esito arriva dopo.** È la forma più coerente, ma cambia il significato della ricevuta di `decide` per tutti i comandi e per tutti i controller e tocca host, dispatcher e hub; inoltre l'host attende oggi l'esito con `RESPONSE_TIMEOUT` e un timeout mette l'hub in uno stato bloccato. Rifiutata in questo incremento; resta la strada per una revisione se un adapter reale non potesse rispettare il budget dell'operazione.
- **Riaprire la richiesta con una revisione nuova, come `deliveryFailed`.** L'utente ha già deciso e non deve decidere due volte; una seconda decisione non è un esito. Rifiutata.
- **Non correggere nulla e documentare il limite.** Un esito incerto resterebbe tale anche quando l'effetto è stato osservato, e il controller non potrebbe distinguere «non è successo» da «non lo sappiamo». Rifiutata.
- **Correggere soltanto `outcomeUnknown` → `applied`, con `requestResolved` e senza nuovi eventi.** Scelta.

**Decisione.** Una richiesta già chiusa con esito incerto passa ad `applied` quando l'adapter comunica `requestResolved` con risoluzione `applied`. È l'unica correzione ammessa: `applied`, `expired` e lo stesso `outcomeUnknown` rifiutano una seconda risoluzione con `AlreadyResolved`, e un esito incerto non si ribadisce tale. La transizione passa da `resolvedByRuntime`, già nel journal di D8-P3: nessun nuovo evento, nessun nuovo stato, nessuna nuova versione del contratto, e il replay la applica come le altre. La provenienza resta quella di AD-019. La ricevuta del comando non cambia: un comando chiuso come `outcomeUnknown` non torna indietro, e la verità sull'applicazione della decisione è lo stato della richiesta, che lo stream pubblica con `requestUpdate`. L'hub non stabilisce che l'azione sia stata eseguita: registra soltanto ciò che l'adapter ha osservato.

**Conseguenze.** Un adapter può rispondere `outcomeUnknown` con il motivo che ha e convergere più tardi, senza che l'utente veda un esito incerto per sempre quando l'effetto c'è stato. Un esito incerto resta tale se l'effetto non si osserva mai, e un `reject` senza effetto osservabile resta incerto. L'adozione nell'adapter Claude Code è un passo separato del monorepo privato: fino ad allora un hub con C2 si comporta come prima. Nessuna dipendenza nuova.

**Attuazione (C2, 9 dicembre 2026).** `requests::apply` ammette `ResolvedByRuntime` con risoluzione `applied` su una richiesta in `outcomeUnknown` e rifiuta ogni altra chiusura e l'esito incerto ribadito; `resolve_by_runtime` lo dichiara. L'adapter di riferimento ha la modalità `late-effect`, che risponde `operationAccepted` e `operationResult` `outcomeUnknown` con motivo `runtimeUnobservable` e invia subito dopo `requestResolved` `applied` per la richiesta dell'operazione. La prova di accettazione `c2_p01` in `crates/totum-reference-adapter/tests/c2_observed_outcome.rs` verifica la ricevuta incerta, il passaggio ad `applied`, gli stati pubblicati `pending`, `decided`, `outcomeUnknown`, `applied` e il comando che conserva il suo esito; senza la modifica la prova fallisce. Due prove unitarie di `requests` coprono la transizione, il rifiuto di una seconda risoluzione, l'esito incerto non ribadito e la richiesta scaduta che non si riapre. `cargo fmt --check`, `clippy` con warning come errori, `test --locked` e `build --locked` passano in locale.

**Revisione.** Se un adapter reale non potesse osservare l'effetto entro il budget dell'operazione dell'host, l'esito asincrono delle operazioni diventerà la forma necessaria e questa decisione sarà rivista.

## AD-037 — Riconciliazione delle richieste non concluse all'avvio (C4)

**Data:** 9 dicembre 2026. **Stato:** accettata, attuata con C4 il 9 dicembre 2026. **Ambito:** `requests`, hub, documentazione. Specifica in [c4-startup-reconciliation.md](c4-startup-reconciliation.md). Correzione C4 del collaudo M7 del monorepo privato, autorizzata dal proprietario il 9 dicembre 2026.

**Contesto.** Il collaudo end-to-end del passo 2 ha mostrato che dopo la caduta o il riavvio del daemon una richiesta già risolta nel terminale resta `pending` fino alla scadenza (L5): il client la vede decidibile, ma `decide` risponde `rejected` con `targetUnavailable`, riprovabile, perché le ammissioni vivono in memoria e l'adapter al riavvio è una nuova istanza con nuove sessioni. Lo stesso vale per una richiesta `decided` o `deliveryFailed`: nessun adapter potrà mai applicarla o consegnarla. La prova T08 richiede che dopo il riavvio la richiesta non risulti decidibile.

**Alternative valutate.**

- **Documentare il limite senza correggere.** Il client riproverebbe per sempre una decisione impossibile, e lo stato `pending` direbbe una cosa falsa: che una decisione remota può ancora arrivare. Rifiutata.
- **Far chiudere le richieste dall'adapter al riavvio.** L'adapter è un processo figlio che termina con il canale dell'hub; la nuova istanza non può dimostrare la provenienza sulle sessioni di quella precedente, e la verifica la sospenderebbe (AD-019). Servirebbe inoltre un canale di recupero nuovo. Rifiutata.
- **Chiudere come `expired`.** La scadenza può non essere raggiunta, e l'hub non sa che il terminale non ha risposto: il dialogo nativo può essere ancora aperto. Rifiutata.
- **Chiudere come `resolvedByRuntime`.** Attribuirebbe al runtime un esito che l'hub non ha ricevuto, contro la regola che l'hub registra soltanto ciò che osserva. Rifiutata.
- **Chiudere come `outcomeUnknown` ogni richiesta non conclusa, con l'evento già esistente.** Scelta. La chiusura avviene in un passo esplicito dell'hub al primo giro di supervisione completato, non all'apertura: un adapter riavviato può rimettere la stessa richiesta con lo stesso identificativo Totum, e quella deve restare decidibile (M2.2 H10/H11).

**Decisione.** Al primo giro di supervisione completato — quando ogni adapter configurato ha tentato l'avvio e quelli pronti hanno rimesso le proprie richieste — l'hub chiude come `outcomeUnknown` ogni richiesta `pending`, `decided` o `deliveryFailed` che non ha un'ammissione in memoria, in ordine di chiave, journalando l'evento; le richieste rimesse e quelle concluse non cambiano. `Hub::open` resta fedele al journal e non chiude nulla, così la ripresa di un dialogo ancora aperto nel terminale resta possibile. È lo stesso schema di `commands.reconcile`, che all'apertura chiude `accepted` e `dispatched` senza esito. Nessun nuovo evento, nessun nuovo stato, nessuna nuova versione del contratto: `requests::apply` ammette `outcomeUnknown` anche da `pending` e da `deliveryFailed`, e il replay lo applica come le altre transizioni. La riconciliazione è interna: non passa da un adapter e non verifica alcuna provenienza. `outcomeUnknown` dichiara l'unica cosa che l'hub sa — che nessuna richiesta di una vita precedente può più progredire — senza inventare un esito. La correzione C2 (AD-036) modifica il solo ramo `ResolvedByRuntime` e ammette `outcomeUnknown → applied` quando un adapter osserva l'effetto con un `requestResolved` verificato; la riconciliazione non vi si oppone, e le due correzioni sono integrate insieme in `main`.

**Conseguenze.** Dopo un riavvio il client vede `outcomeUnknown` invece di una richiesta pendente che non può decidere, e non riprova una decisione impossibile. Il prezzo è che l'hub non distingue una richiesta davvero ancora in attesa nel terminale da una già risolta lì: in entrambi i casi l'esito gli è ignoto. Un adapter che fallisce il primo tentativo e riparte più tardi non può riammettere una richiesta già chiusa. Un journal che contiene la nuova transizione non è leggibile da una versione precedente del daemon; le versioni distribuite non tornano indietro. Nessuna dipendenza nuova.

**Attuazione (C4, 9 dicembre 2026).** `RequestRecord::is_concluded` distingue le richieste chiuse; `Hub::reconcile_requests` chiude in ordine di chiave le non concluse senza ammissione e restituisce quante ne ha chiuse, pubblicando le viste; `requests::apply` ammette `outcomeUnknown` da `pending`, `decided` e `deliveryFailed`; il supervisore del daemon residente la invoca una sola volta, alla fine del primo `tick` riuscito, dopo il giro di `settle` di tutti gli adapter. La prova di accettazione `c4_p01_every_unfinished_request_becomes_uncertain_after_a_restart` in `crates/totum-daemon/tests/c4_startup_reconciliation.rs` riapre un journal con richieste in tutti e sei gli stati, verifica che l'apertura da sola non chiuda nulla, che la riconciliazione chiuda solo le tre non concluse e che un secondo invito chiuda zero; due prove unitarie di `requests` coprono le transizioni ammesse e il replay, una di `hub` verifica che una richiesta rimessa resti decidibile, e le tre prove di `crates/totum-reference-adapter/tests/c4_supervisor.rs` fissano il momento nel supervisore: le orfane sono chiuse una sola volta al primo giro e una richiesta rimessa da un adapter pronto resta decidibile. `cargo fmt --check`, `clippy` con warning come errori, `test --locked` e `build --locked` passano in locale.

**Revisione.** Se un adapter potrà sopravvivere al riavvio dell'hub e dimostrare la provenienza sulle sessioni della vita precedente, la riconciliazione andrà rivista: potrebbe allora chiudere le richieste con l'esito realmente osservato.

## AD-038 — Riferimenti opachi a conversazione ed esecuzione nella vista della sessione (C3)

**Data:** 9 dicembre 2026. **Stato:** accettata, attuata con C3 il 9 dicembre 2026. **Ambito:** `totum-contract` (superficie B), hub, documentazione. Specifica in [c3-session-references.md](c3-session-references.md). Correzione C3 del collaudo M7 del monorepo privato, autorizzata dal proprietario il 9 dicembre 2026.

**Contesto.** La discovery dichiara da D7, in modo obbligatorio, la conversazione persistita nel runtime e l'esecuzione viva, e il catalogo le conserva; la vista per il controller di M2.2 le escludeva per scelta («nessun campo del runtime entra nel messaggio»). Il collaudo end-to-end del passo 2 ha mostrato il costo di quella scelta (L4): le verifiche su transcript e PID leggono il profilo dell'utente, T10 non può mostrare «stesso PID» e T12 non può esprimere due esecuzioni della stessa conversazione. L'identificativo della conversazione è già leggibile in pratica, perché l'adapter lo incorpora nel `sessionId` di Totum, ma non per contratto.

**Alternative valutate.**

- **Dichiarare transcript e PID fuori dal contratto e lasciare la vista com'è.** È l'alternativa che la correzione ammette. Non elimina L4: le verifiche restano nel profilo, T12 resta parziale e un client non può raggruppare le esecuzioni di una conversazione senza interpretare il formato interno di un adapter. Rifiutata.
- **Aggiungere un campo `pid` separato.** Il PID è già dentro l'esecuzione che l'adapter compone dai dati del processo; un campo a parte duplicherebbe il dato e imporrebbe al contratto una forma che non tutti i runtime conoscono. Rifiutata.
- **Un riferimento alla conversazione soltanto, senza l'esecuzione.** T10 chiede l'evidenza sul PID e due esecuzioni della stessa conversazione si distinguono proprio per l'esecuzione. Rifiutata.
- **Rendere i due riferimenti obbligatori e correggere la 1.0 al posto dei documenti già journalati.** Un `sessionUpdate` scritto prima di C3 non li ha e il journal non si riscrive: un lettore nuovo non potrebbe più decodificarlo. Rifiutata.
- **Riferimenti opachi `conversation` ed `execution` nella vista, scritti sempre dall'hub.** Scelta.

**Decisione.** `SessionView` porta i campi facoltativi `conversation` e `execution`, con i tipi già usati dalla discovery. L'hub li scrive in ogni vista nuova leggendoli dal catalogo, dove sono obbligatori; un riferimento che il contratto non accetta blocca l'hub come gli altri identificatori di una pubblicazione. Facoltativi soltanto per compatibilità in lettura con i documenti journalati prima di C3, che si decodificano senza i campi e si ricodificano senza. I riferimenti sono opachi: il contratto non ne fissa il formato oltre le regole degli identificatori e non li interpreta, e il PID si legge dall'esecuzione perché l'adapter lo compone lì. Restano fuori dal contratto transcript e prompt, l'identificativo del provider come tale e ogni relazione fra conversazioni che il runtime non dichiari. La versione resta 1.0 (AD-027); visibilità, grant e destinazioni non cambiano.

**Conseguenze.** Il controller legge dallo stream la conversazione e l'esecuzione di ogni sessione, e quindi il PID dove l'adapter lo compone, senza leggere il profilo dell'utente. T10 e T12 del banco privato potranno usare quella via, ma l'aggiornamento del banco è un passo separato dopo il merge, come l'adozione di C2. Un documento journalato prima di C3 resta leggibile e non guadagna i riferimenti. Nessuna dipendenza nuova.

**Revisione.** Con il primo adapter di prodotto, se il formato dell'esecuzione dovesse essere negoziato invece che composto dall'adapter, e se servirà esprimere una relazione fra conversazioni che il runtime dichiari.

**Attuazione (C3, 9 dicembre 2026).** `SessionView` ha i campi facoltativi `conversation` ed `execution`, con i tipi `ConversationRef` ed `ExecutionRef` già della superficie C, serializzati solo quando presenti. `Hub::publish_session_view` li legge dal `SessionRecord`, dove la discovery li rende obbligatori, e li scrive in ogni vista nuova; un identificatore che il contratto non accetta passa dal blocco delle pubblicazioni già usato dagli altri identificatori. Le 8 prove di `crates/totum-contract/tests/c3_acceptance.rs` fissano il formato wire: il round-trip dei riferimenti, il documento journalato prima di C3 che resta leggibile senza i campi, `null` come assente, i rifiuti sul campo `session` per identificatori o riferimenti non validi, i campi sconosciuti ignorati. Le 3 prove di `crates/totum-reference-adapter/tests/c3_session_references.rs` fissano lo stream: ogni vista di sessione porta i riferimenti del catalogo, le due esecuzioni di `conv.shared` condividono la conversazione e differiscono per esecuzione, e i riferimenti sopravvivono alla perdita dell'adapter, quando le sessioni passano a `unknown`. `cargo fmt --check`, `clippy` con warning come errori, `test --locked` e `build --locked` passano in locale.

## AD-039 — Archivio della chiave software dell'hub e azzeramento dell'identità (D11)

**Data:** 11 dicembre 2026. **Stato:** accettata e attuata con D11 l'11 dicembre 2026. **Ambito:** `identity`, `platform::random_bytes`, `diagnostics::erase`, CLI, documentazione. Specifica in [d11-key-archive.md](d11-key-archive.md). Le decisioni di prodotto ADR-033 (chiave software vincolata al dispositivo, generata nell'app e protetta dal sistema biometrico) e ADR-034 (nessuna rotazione in banda: la sostituzione è l'azzeramento dell'identità o un nuovo pairing dopo la revoca) sono registrate nel monorepo privato; D11 ne realizza il nucleo locale senza pairing, canale né prova di possesso, che restano a D12 e D13.

**Contesto.** D3 ha creato `identity.json` schema 1 con il solo stato `notInitialized` e un registro vuoto, deliberatamente senza chiavi né impronte. Il pairing di D12 e il trasporto di D13 richiedono però un'identità dell'hub stabile e una chiave su cui costruire la prova di possesso, e ADR-034 esclude la rotazione in banda: se la chiave non è più affidabile, l'unico percorso è una nuova identità con associazioni revocate. Il collaudo M7 ha inoltre mostrato che senza chiave e senza un azzeramento esplicito non esiste un modo locale e verificabile per revocare ogni associazione. D11 aggiunge quindi le due parti che non dipendono dal pairing: l'archivio della chiave dell'hub e l'azzeramento dell'identità.

**Alternative valutate.**

- **Chiave in un keystore di sistema o in hardware (Keychain, DPAPI, TPM, Secure Enclave).** Sarebbe più resistente al furto del file, ma è specifica della piattaforma, non è rappresentabile nello stesso formato sui tre sistemi e richiederebbe dipendenze e prove aggiuntive; la decisione di prodotto ammette una chiave software vincolata al dispositivo nell'app. Rinviata.
- **Derivare la chiave da un identificativo del dispositivo (IMEI, identificativo hardware).** Un identificativo non è segreto e la derivazione senza un segreto di partenza non produce una chiave; introdurrebbe inoltre una dipendenza dall'hardware che il daemon non può verificare. Rifiutata.
- **Generare uno scalare con riduzione modulo `n`.** La riduzione da 256 bit a un ordine di 256 bit introduce un bias misurabile. Rifiutata: il campionamento è a reiezione, con candidati nulli o `>= n` scartati.
- **Rotazione in banda della chiave con il vecchio segreto.** ADR-034 la esclude: un hub compromesso non è una fonte affidabile per autorizzare la propria sostituzione, e i client non distinguerebbero una rotazione legittima da una sostituzione ostile. Rifiutata.
- **Rigenerare l'archivio quando manca accanto a un'identità inizializzata.** Un file perso diventerebbe silenziosamente un'identità nuova, senza revocare le associazioni e senza che nessuno lo decida. Rifiutata: la chiave si genera soltanto al primo avvio o con `totum identity reset --confirm`.
- **Archivio `keys.json` schema 1 con uno scalare P-256 e impronta SHA-256, più `identity.json` schema 2 e un azzeramento esplicito.** Scelta.

**Decisione.** `keys.json` è `{"schemaVersion":1,"hubKey":"<64 cifre esadecimali minuscole>"}`: lo scalare P-256 (`secp256r1`) di 32 byte in forma big-endian, con `1 <= k < n`, generato dalla sorgente di entropia del sistema con campionamento a reiezione (al più 128 tentativi) e mai da un valore predefinito o derivato. L'impronta è `SHA-256(k)[..8]`, 16 cifre esadecimali minuscole: identifica la chiave locale, non è un segreto e non è una prova di possesso. `identity.json` passa allo schema 2 (`{"schemaVersion":2,"state":"initialized"}`); lo schema 1 resta leggibile e viene migrato soltanto in avanti. `initialize` ordina le scritture archivio → identità → registro: la pubblicazione dell'archivio è il primo punto di commit della chiave, un'identità schema 2 senza archivio è un rifiuto e non viene rigenerata, un'identità schema 1 con archivio valido viene migrata senza sostituire la chiave, e un'installazione D3-D10 con configurazione presente guadagna archivio e identità schema 2 senza riscrivere gli altri file. `totum identity reset --confirm` è l'unico percorso che revoca le associazioni e sostituisce la chiave: richiede la conferma esplicita e il lock esclusivo (quindi il daemon fermo) e procede con registro canonico vuoto → nuova epoca del journal → cancellazione dei log → chiave nuova → migrazione di `identity.json`; ogni passo interrotto è ritentabile, non viene scritto alcun evento di reset e la nuova epoca invalida i cursori precedenti. `totum identity status` e `totum doctor` mostrano lo stato, l'impronta e la protezione ridotta del file 0600, senza presentarla come equivalente a un keystore o a una chiave hardware.

**Conseguenze.** Il daemon ha un'identità stabile al primo avvio e la stampa su standard error con l'impronta e la protezione ridotta. La protezione reale è il confine dell'account: chi legge i file dell'utente legge la chiave, e D11 non promette altro. `totum status` riporta `present` con l'impronta già alla prima esecuzione; prima di D11 riportava `notInitialized`, e i test e la documentazione sono aggiornati. L'azzeramento cancella tutti i log, revoca ogni controller e apre una nuova epoca: un client deve riassociarsi (D12). Non esistono rotazione, backup della chiave, recupero di un archivio corrotto o migrazione dello schema dell'archivio. La dipendenza nuova è `sha2` (con il suo albero `digest`, `cfg-if`, `cpufeatures`, `block-buffer`, `const-oid`, `crypto-common`, `hybrid-array`, `typenum`); `rustix` aggiunge la feature `rand` e `windows-sys` la feature `Win32_Security_Cryptography`. Il perimetro delle dipendenze è aggiornato, non disattivato.

**Attuazione (D11, 11 dicembre 2026).** `identity::archive` implementa formato, classificazione, campionamento a reiezione, impronta e serializzazione; `platform::random_bytes` usa `getrandom` su Linux, `getentropy` su macOS e `BCryptGenRandom` su Windows; `identity::reset` implementa l'ordine retryable; `diagnostics::erase` cancella i file di log; il percorso di avvio crea l'archivio prima di identità e registro, migra lo schema 1 e rifiuta l'identità senza archivio; `totum identity [status|reset --confirm]` espone stato e azzeramento, e `doctor` e `totum status` mostrano l'impronta e la protezione ridotta. Le prove: 34 della libreria `identity` (33 eseguite e una ignorata), 24 d'integrazione in `crates/totum-daemon/tests/identity.rs`, 16 di avvio in `tests/startup.rs`, 6 di processo in `crates/totum-cli/tests/d11_identity.rs`, più le prove di crash nei sei punti di pubblicazione e la classificazione degli archivi inutilizzabili. `cargo fmt --check`, `clippy` con warning come errori, `test --locked` e `build --locked` passano in locale.

**Revisione.** Con D12 (pairing e canale controller) e D13 (trasporto, prova di possesso TB-02, vettori) la chiave dovrà sostenere la firma e la verifica: se servirà una chiave hardware o un keystore di sistema, questa decisione sarà rivista. Anche il formato dell'archivio e la protezione ridotta andranno rivalutati se il proprietario richiederà un livello superiore a quello del file 0600.

## AD-040 — Record persistito e macchina degli stati del pairing (D12 P1)

**Data:** 11 dicembre 2026. **Stato:** accettata; P1, P2 e P3 attuati l'11 dicembre 2026. **Ambito:** nuovo modulo `pairing`, `platform` in sola lettura, `administration` con la sola voce nata dal pairing, CLI `totum pair`, documentazione. Specifica in [d12-pairing.md](d12-pairing.md). Le decisioni di prodotto sono ADR-022 (PAKE SPAKE2+ della suite P-256-SHA256-HKDF-SHA256-HMAC-SHA256), ADR-033 (chiave del controller protetta dall'autenticazione biometrica) e ADR-034 (la sostituzione dell'identità è l'azzeramento o un nuovo pairing); le prove della cerimonia e del recupero vengono dallo spike E2 del monorepo privato.

**Contesto.** D11 ha aggiunto la chiave software dell'hub ma non un percorso per associare un controller: il registro accetta voci soltanto dall'amministrazione locale, che crea esclusivamente `local-test`, e ogni altro inserimento è riservato al pairing. La cerimonia deve durare il tempo di uno scambio interattivo, resistere a un intermediario sul canale, sopravvivere a un riavvio del daemon senza riaprire una finestra scaduta e non duplicare un'associazione se l'arresto cade fra la conferma locale e la scrittura del registro. Q21 non è decisa nella parte del ruolo predefinito: nessun passo del pairing può scegliere grant impliciti.

**Alternative valutate.**

- **Tenere il record del pairing in memoria e chiedere di ripetere la cerimonia dopo ogni riavvio.** Semplice, ma una challenge emessa non avrebbe più lo stato dopo un riavvio e la scadenza non sarebbe verificabile: la finestra potrebbe riaprirsi con lo stesso codice. Rifiutata.
- **Persistere il record dentro `controllers.json`.** Renderebbe atomico il commit con una sola scrittura, ma mescolerebbe il registro delle associazioni con lo stato transitorio di una cerimonia, cambierebbe lo schema 2 appena stabilizzato e farebbe dipendere l'amministrazione locale da un formato che non le appartiene. Rifiutata.
- **Un file `pairing.json` schema 1 separato, con l'associazione scritta nel registro e il commit ordinato intento → registro → `confirmed`.** Scelta. Il registro resta l'unica fonte delle associazioni; il record conserva la finestra, i tentativi, la descrizione del controller e l'esito, e la riconciliazione all'apertura non inventa associazioni né le perde.
- **Associare il controller con grant predefiniti anche senza Q21.** Deciderebbe Q21 di fatto e allargherebbe capacità senza una decisione registrata. Rifiutata: l'associazione nasce con `ControllerGrants::none()` — nessuna destinazione, nessun tipo, classe massima `h` — e il ruolo predefinito sarà proposto separatamente.

**Decisione.** `pairing.json` è un documento schema 1 con `pairingId` (16 byte), `state`, `challenge` (32 byte), `salt` (16 byte), `expiresAtMs`, `attempts`, `controller` e `outcome`; i byte casuali sono esadecimali minuscoli e i campi sconosciuti o incoerenti rendono il documento inutilizzabile. Gli stati sono `open`, `proposed`, `committing`, `confirmed`, `expired` e `cancelled`: una nuova apertura è ammessa soltanto da assente o da uno stato terminale, la finestra dura 120 secondi ed è persistita, al più 5 tentativi falliti portano a `cancelled`, la scadenza è valutata nella stessa chiamata che decide la transizione, `committing` non scade più perché la conferma locale è già avvenuta, e `confirmed` resta servito con nonce e MAC finché un nuovo pairing non sostituisce il record. La persistenza usa un temporaneo `.pairing.<pid>.<contatore>.tmp` 0600, la sincronizzazione e una sostituzione atomica, con lo stesso limite di 64 KiB degli altri documenti amministrati. Il modulo non legge orologi, non genera chiavi e non verifica MAC: le transizioni ricevono l'istante dal chiamante e `outcome` è convalidato nella forma, in attesa di P3. Il commit dell'associazione è di P3: `proposed` → `committing` con l'esito persistito, inserimento nel registro (punto di commit), `committing` → `confirmed`; all'apertura un record `committing` viene riconciliato in avanti con lo stesso identificativo, senza tornare a `proposed` e senza chiedere una seconda conferma.

**Conseguenze.** Il pairing ha un formato e una macchina degli stati verificabili prima della crittografia; P2 aggiunge la cerimonia e P3 il commit e i comandi, senza cambiare il file. `pairing.json` è letto e scritto soltanto da `totum pair` sotto il lock esclusivo, non dal daemon residente; la conferma interattiva arriva dalla console del terminale. Un record terminale resta finché un nuovo pairing lo sostituisce; una retention esplicita arriverà quando il pairing avrà una propria cronologia, perché oggi dell'associazione resta l'evento `paired` nel journal. Nessuna dipendenza nuova: P1 usa soltanto `serde`, `serde_json` e le primitive di `platform`; `pakery-spake2plus` 0.6.2, `hmac` 0.13.0, `hkdf` 0.13.0, `pbkdf2` 0.13.0 e `aes-gcm` 0.11.1 sono ammesse da P2 e il perimetro delle dipendenze è aggiornato, non disattivato.

**Attuazione (P1, 11 dicembre 2026).** `totum_daemon::pairing` espone `State`, `Proposal`, `Outcome`, `Record`, `PairingError`, `load` e `save`; il record usa `platform::random_bytes` per il materiale della challenge e la persistenza segue le primitive dell'amministrazione. Le prove: 13 di libreria nel modulo e 6 d'integrazione in `crates/totum-daemon/tests/d12_pairing.rs` — apertura canonica, percorso fino a `confirmed`, rifiuti `notOpen` e `alreadyResolved`, scadenza persistita e non reversibile dopo il ricaricamento, conteggio dei tentativi fino a `cancelled`, `confirmed` che non scade, round-trip del documento, schema futuro, campi sconosciuti, esito incoerente, limite di 64 KiB, protezione 0600 e assenza di temporanei dopo la scrittura.

**Attuazione (P2, 11 dicembre 2026).** `pairing::ceremony` espone `codes`, `password_scalars`, `verifier_record`, `context`, `start`, `Waiting::finish`, `Session` (canale AES-256-GCM con AAD legata al pairing, apertura e convalida della descrizione del controller, codice di verifica, chiave di recupero) e `PlatformRng`. Il controller dichiara con `CodeChoice` quale codice ha usato — `ProverState` di `pakery-spake2plus` non è clonabile — e l'hub deriva soltanto quel verifier, ricalcolato da challenge e `salt` e mai persistito. Il codice di verifica lega `chiave hub ‖ chiave controller ‖ K_shared` con troncamento RFC 4226 §5.3: `K_shared` sostituisce il digest del transcript di E2, che il crate non espone, e la deviazione è registrata in `docs/d12-pairing.md`. Le dipendenze ammesse sono `pakery-core`/`pakery-crypto`/`pakery-spake2plus` 0.6.2, `hmac` 0.13.0, `hkdf` 0.13.0, `pbkdf2` 0.13.0, `aes-gcm` 0.11.1, `rand_core` 0.10.1 e `zeroize` 1.9.1, tutte dal registro pubblico; il test del perimetro ammette il grafo esatto di `cargo metadata`. Le prove: 5 di libreria nel modulo e 8 d'integrazione in `crates/totum-daemon/tests/d12_ceremony.rs`, con un controller simulato che ripete etichette HKDF e troncamento in modo indipendente — cerimonia lunga e breve, codice sbagliato, conferma alterata, canale alterato o di un'altra finestra, payload non canonico, codice di verifica legato alle due chiavi, impronta e proposta, scadenza e stato non aperto. P2 non conta tentativi, non cambia lo stato e non scrive file: il chiamante usa `Record::refuse` e `Record::propose`; il commit è di P3.

**Attuazione (P3, 11 dicembre 2026).** `pairing::commit` calcola l'esito una sola volta: la nonce è la `recoveryNonce` scelta dal controller nel payload cifrato del canale provvisorio e il MAC è `HMAC-SHA256` con la chiave di recupero su etichetta `totum-e2/v1/recovery/outcome`, identificativo del pairing, nonce e impronta della chiave del controller. L'hub conserva il MAC senza ricalcolarlo — la chiave di recupero non è persistita — e `recover` serve soltanto una richiesta esatta `{pairingId, nonce}` senza acquisire il lock, cambiare stato o inventare esiti; una richiesta con nonce o pairing diversi è respinta prima di qualunque transizione. Il commit esegue i tre passi con `prepare`/`register`/`confirm_and_save`, riporta la durabilità peggiore fra le due scritture del record e riconcilia in avanti un `committing` all'apertura con lo stesso identificativo, senza seconda conferma. `Registry::insert_paired` aggiunge la voce con `ControllerGrants::none()` e il cambio `paired`, e `Administration::register_paired` è idempotente: una voce già attiva con lo stesso nome e grant vuoti non riscrive il registro e non pubblica un secondo evento. `pairing::flow` guida la cerimonia su standard input e output con una riga JSON per messaggio — `window` include `salt` perché il controller deriva la password PAKE dal codice e dal sale —, applica l'allowlist dei campi, conta i tentativi con `Record::refuse`, chiude una riga oltre 64 KiB e non legge orologi; la conferma locale arriva da un callback separato, mai dal canale. `totum pair` acquisisce il lock esclusivo per l'intera cerimonia e legge la conferma dalla console del terminale (`/dev/tty` su Unix, `CONIN$`/`CONOUT$` su Windows); `totum pair cancel` annulla una finestra aperta e `totum pair recover` serve l'esito in sola lettura. `identity::hub_public_key` espone la chiave pubblica compressa dell'hub, ricavata dallo scalare dell'archivio, e la forma esadecimale del payload è minuscola soltanto. Le prove: 5 d'integrazione in `crates/totum-daemon/tests/d12_pair.rs` con un controller `Prover` su socket in memoria e verifiche indipendenti di codici, HKDF e MAC — commit e recupero, conferma rifiutata senza associazione, riconciliazione dopo una caduta, finestra aperta e annullamento, conteggio e allowlist del canale —, più le 8 di `d12_ceremony.rs` estese al rifiuto delle maiuscole. Nessuna dipendenza nuova; il daemon residente non legge né scrive `pairing.json` e il pairing su rete resta a D13.

**Aggiornamento (11 dicembre 2026).** Il proprietario ha deciso la parte del ruolo predefinito di Q21 (ADR-035 del monorepo): un controller appena accoppiato non ha alcun grant, con tipo `paired` e `ControllerGrants::none()`, e i permessi si assegnano soltanto dopo dall'amministrazione locale con conferma esplicita, mai dal pairing. Il comportamento di D12 diventa quindi il comportamento deciso, non un rinvio; restano aperti sblocco recente del telefono, matrice delle operazioni e ripiego sul codice del dispositivo.

**Aggiornamento (12 dicembre 2026).** Su autorizzazione del proprietario, un incremento di sole prove aggiunge `crates/totum-daemon/tests/d12_golden_vectors.rs` e `crates/totum-daemon/tests/fixtures/d12-pairing-vectors-v1.json`: vettori dorati della cerimonia per il passo C1.2 del client privato, con ephemeri fissati da un generatore deterministico passato alle API pubbliche di `pakery`. Non cambia il comportamento del daemon, non aggiunge dipendenze e non attiva `test-utils`; una seconda prova confronta le derivazioni con il percorso reale dell'hub e con `pairing::commit::outcome`. La documentazione è in [d12-pairing.md](d12-pairing.md).

## AD-041 — Trasporto TLS del canale del controller e configurazione dell'ascolto (D13 P1)

**Data:** 11 dicembre 2026. **Stato:** accettata dal proprietario l'11 dicembre 2026 e attuata con D13 P1. **Ambito:** nuovo modulo `channel` del crate `totum-daemon`, comando `totum channel`, dipendenze ammesse, documentazione. Specifica in [controller-channel.md](controller-channel.md). Le decisioni di prodotto ADR-032 (TLS 1.3 con autenticazione mutua e chiave P-256), ADR-033 (chiave software vincolata al dispositivo), ADR-034 (nessuna rotazione in banda) e ADR-036 (credenziale al primo collegamento, ascolto esplicito e pinning) sono registrate nel monorepo privato; D13 ne realizza il primo passo sul daemon senza collegare il listener al processo residente.

**Contesto.** D12 ha chiuso il pairing sul canale di prova stdio e ha lasciato su disco la chiave software dell'hub, ma nessun trasporto di rete esiste: il controller non ha un indirizzo, il daemon non ha un modo di autenticarsi e il telefono non ha nulla da fissare. D13 è diviso in cinque passi — trasporto e ascolto, schemi di associazione, primo collegamento, superficie B, rete locale controllata — e il primo deve poter essere verificato senza esporre il binario e senza anticipare la prova di possesso. Le decisioni di prodotto richiedono TLS 1.3 con autenticazione mutua, pinning del certificato dell'hub da parte del client, ascolto soltanto con opt-in esplicito e nessuna discovery.

**Alternative valutate.**

- **Certificato dell'hub tenuto in memoria e rigenerato a ogni avvio.** Semplice, ma la firma ECDSA non è deterministica: l'impronta fissata dal client cambierebbe e il primo collegamento fallirebbe a ogni riavvio. Rifiutata.
- **Certificato persistito e trattato come stato dell'identità, rigenerato soltanto con l'azzeramento.** Sarebbe coerente con la chiave, ma un file corrotto o appartenente a una chiave precedente bloccherebbe l'avvio finché un comando non lo ripara, e l'azzeramento di D11 non lo nominerebbe. Rifiutata: il certificato è un artefatto derivato e si sostituisce da solo quando lo SPKI non corrisponde a `keys.json`.
- **Chiave e certificato generati con una crate diversa da `ring` (per esempio `aws-lc-rs`).** Avrebbe aggiunto un secondo backend crittografico accanto a quello già usato da `pakery` e una compilazione più pesante. Rifiutata: `rustls` con il solo provider `ring`, `rcgen` per la generazione e `x509-cert` in sola lettura per lo SPKI bastano.
- **Verifica del certificato del controller per catena, con una CA dell'hub.** La catena non aggiunge nulla: il controller è autofirmato e l'unica cosa che l'hub deve sapere è quale chiave ha associato. Rifiutata: lo SPKI compresso è confrontato con la chiave attesa e la firma del `CertificateVerify` è verificata comunque.
- **Ascolto predefinito acceso, con scoperta mDNS.** Avrebbe reso il primo collegamento più semplice, ma espone un servizio senza una decisione dell'utente e promette una discovery che il prodotto non ha. Rifiutata: opt-in esplicito con `channel.json`, porta predefinita 7777, nessun annuncio.
- **`channel.json` schema 1 con `enabled` e `port`, certificato in DER, server TLS 1.3 nella libreria e listener con i limiti del modello.** Scelta.

**Decisione.** `channel.json` è `{"schemaVersion":1,"enabled":true,"port":7777}`: l'assenza significa ascolto spento, un documento presente ma inutilizzabile è un rifiuto, la porta è 1024–65535 e i campi sono esatti. La persistenza usa il lock esclusivo, un temporaneo 0600, la sincronizzazione e la sostituzione atomica. Il certificato P-256 dell'hub si genera una volta dallo scalare di `keys.json` con CN `Totum Hub`, NoCa, `digitalSignature`, `serverAuth`, nessun SAN, validità 2026–2056 e seriale derivato dalla chiave pubblica; si persiste in `hub.crt` DER e si riusa soltanto se lo SPKI coincide con la chiave dell'hub, altrimenti viene sostituito. Il server accetta soltanto TLS 1.3 con autenticazione mutua, senza biglietti, ripresa o early data e con il downgrade a TLS 1.2 respinto; il certificato del controller è accettato per SPKI compresso e la firma del `CertificateVerify` è verificata. Il listener preferisce un socket IPv6 con `IPV6_V6ONLY=0` impostato esplicitamente prima del bind — necessario perché Windows è solo-IPv6 per impostazione predefinita —, ripiega su `0.0.0.0` se IPv6 non è disponibile e applica quattro handshake simultanei, sedici connessioni non autenticate, otto autenticate, cinque secondi di timeout e un secchiello di trenta handshake al minuto con raffica dieci per indirizzo, con la tabella limitata a 1024 sorgenti; oltre i limiti la connessione si chiude in silenzio. `totum channel [status]` legge senza lock e senza creare la radice; `enable --confirm [--port N]` e `disable` scrivono sotto il lock. In P1 il binario residente non legge la configurazione e non apre il listener.

**Conseguenze.** Il canale ha un trasporto verificabile prima di qualunque superficie applicativa: l'handshake è provato in memoria, il testo in chiaro non riceve byte applicativi, la raffica non impedisce a un client valido di essere servito e un certificato dell'hub alterato viene rifiutato. L'impronta di `hub.crt` è il valore che il client fisserà; un azzeramento dell'identità la cambia insieme alla chiave e il client deve riassociarsi. Il pinning del client non è ancora verificato da un client reale: è una condizione del client e della release, non della chiusura di D13 lato Rust. Le dipendenze nuove `rustls` 0.23.46, `rcgen` 0.14.12, `x509-cert` 0.3.1, `p256` 0.14.0 con le sole feature `arithmetic`, `pkcs8` e `std` e `socket2` 0.6.6 per il bind dual-stack portano l'albero di `ring`, `rustls-pki-types`, `rustls-webpki`, `ecdsa`, `pkcs8`, `spki`, `x509-parser`, `time`, `nom` e delle crate di supporto; il test del perimetro è aggiornato con i grafi esatti di `cargo metadata`, non disattivato.

**Attuazione (P1, 11 dicembre 2026).** `totum_daemon::channel` espone `Settings`, `load`, `load_shared`, `save`, `Commit`, `cert::{load_or_create, HubCertificate}`, `tls::{PinnedClientVerifier, server_config}` e `server::{Server, Limits, Session}`; `identity::hub_key_scalar` espone lo scalare al solo crate. Le prove: 19 di libreria (18 in `src/channel/tests.rs` e il tetto dei secchielli in `server.rs`) e 6 di processo in `crates/totum-cli/tests/d13_channel.rs`. La chiave pubblica di un certificato è accettata soltanto con `id-ecPublicKey` e curva `prime256v1`; il bind del listener usa `socket2` per `IPV6_V6ONLY=0` e la prova del round-trip di `channel.json` attende la durabilità soltanto su Unix, perché su Windows la voce di directory non è sincronizzabile; il listener non è collegato al binario residente e nessuna porta viene aperta dal daemon.

**Revisione.** Con P2 (schemi di associazione), P3 (`welcome`/`welcomeAck` e credenziale del relay al primo collegamento), P4 (superficie B sul canale) e P5 (ascolto controllato sulla rete locale con TB-09 e TB-16 estese); con la verifica sul telefono, che può richiedere un formato di certificato o un pinning diverso da quello provato in memoria.

## AD-042 — Schemi di associazione e riconoscimento del controller sul canale (D13 P2)

**Data:** 11 dicembre 2026. **Stato:** accettata dal proprietario l'11 dicembre 2026 e attuata con D13 P2. **Ambito:** moduli `pairing` e `controller_registry`, amministrazione (`register_paired`, `upgrade_registry`), `channel::access`, `channel::tls::AnyP256ClientVerifier`, `Session::peer_spki`, avvio del daemon, documentazione. Specifica in [controller-channel.md](controller-channel.md) e [d12-pairing.md](d12-pairing.md). Le decisioni di prodotto ADR-033 (chiave del controller vincolata al dispositivo) e ADR-036 (pinning e credenziale al primo collegamento) restano nel monorepo privato.

**Contesto.** P1 ha portato il trasporto TLS 1.3 con autenticazione mutua, ma il verificatore del server accettava una sola chiave fornita dal chiamante e il registro non conteneva chiavi: il commit di D12 inseriva il controller con nome e grant, senza la chiave pubblica scambiata nella cerimonia. Il canale non poteva quindi riconoscere un controller associato e tantomeno rifiutarne uno revocato, mentre la specifica di P2 chiede che una chiave sostituita sia rifiutata senza contenuti (TB-02, N8), che un controller revocato riceva `revoked` senza dati (TB-03) e che un handshake o un frame riprodotti non aprano una sessione con l'attaccante (TB-04).

**Alternative valutate.**

- **Lasciare la chiave fuori dal registro e affidarla al solo `pairing.json`.** Avrebbe evitato la migrazione del registro ma reso il riconoscimento dipendente dal record della cerimonia, che è terminale e viene sostituito: un pairing successivo cancellerebbe la chiave ancora valida. Rifiutata.
- **Verificatore che interroga il registro dentro l'handshake.** Avrebbe unito trasporto e identità in un punto solo, ma l'handshake avviene prima della prontezza e il registro è amministrato sotto lock; il verificatore avrebbe dovuto leggere il file a ogni connessione o trattenere stato mutevole. Rifiutata: dopo l'handshake la sessione espone lo SPKI e il riconoscimento è una funzione pura sul registro in memoria.
- **Rifiuto come messaggio della superficie B.** La superficie B non ha un messaggio d'errore e `MessageType::Error` appartiene alla superficie degli adapter: aggiungerne uno avrebbe cambiato il contratto e anticipato P4. Rifiutata: documento locale al canale `{"schemaVersion":1,"type":"appError","code":"revoked"}` nel framing condiviso, e chiusura.
- **Rifiuto silenzioso anche per il controller revocato.** Avrebbe uniformato i casi, ma il controller deve poter distinguere una revoca da un errore di rete o da una chiave sbagliata. Rifiutata: `revoked` esplicito e nessun altro contenuto.
- **`pairing.json` schema 2 con `publicKey` e `closed`, `controllers.json` schema 3 con `publicKey`, `firstContact` e `relayCredential`; migrazione del registro sotto lock all'avvio; riconoscimento post-handshake e `appError`.** Scelta.

**Decisione.** `pairing.json` passa allo schema 2: il blocco `controller` porta `publicKey` (33 byte P-256 compressi in 66 esadecimali minuscoli) e `closed` è uno stato terminale accanto a `confirmed`; un documento schema 1 resta leggibile con `publicKey` assente e viene scritto in schema 2 al salvataggio successivo. `controllers.json` passa allo schema 3: `publicKey` è obbligatoria per le voci del pairing, `firstContact` e `relayCredential` esistono ma restano assenti fino al primo collegamento, e `local-test` non può portare i campi del canale. La migrazione è soltanto in avanti e soltanto dalla versione immediatamente precedente: `administration::upgrade_registry` riscrive un registro schema 2 in schema 3 sotto lo stesso lock, all'avvio del daemon, prima della configurazione e del journal; il contenitore iniziale e gli schemi futuri restano intatti; nessun comando amministrativo anticipa la migrazione, così un'operazione rifiutata non riscrive nulla e una scrittura riuscita produce già lo schema corrente. Sul canale il server usa `AnyP256ClientVerifier`, che esige un certificato client P-256 valido ma non conosce il registro; dopo l'handshake `Session::peer_spki` restituisce lo SPKI compresso, `channel::access::recognize` lo cerca con `Registry::by_public_key` e produce `Active`, `Revoked` o `Unknown`. Soltanto `Active` apre una sessione applicativa; `Revoked`, e ogni stato diverso da `active`, riceve un solo `appError` con codice `revoked` e la chiusura; `Unknown`, un certificato assente o uno SPKI non P-256 chiudono in silenzio, senza distinguere una chiave mai registrata da una mai esistita. Un'associazione di D12 senza chiave non può autenticarsi e richiede un nuovo pairing; la voce resta nel registro finché l'amministrazione locale non la revoca.

**Conseguenze.** La chiave del controller è persistita dal commit del pairing e il canale riconosce il possesso senza leggere file durante l'handshake: il registro vive in memoria, aggiornato dall'amministrazione e dal pairing, e il riconoscimento è una funzione pura. La distinzione fra revoca e ignoranza è esplicita ma non rivela contenuti; il framing e il limite di 64 KiB restano quelli condivisi. Le associazioni preesistenti non si rompono, ma non sono autenticabili: il primo collegamento dopo l'aggiornamento richiede un pairing nuovo, coerente con la credenziale del primo collegamento che ancora non esiste. Il rifiuto `appError` è un dettaglio del canale, non del contratto della superficie B: P4 potrà introdurre messaggi propri senza migrare questo.

**Attuazione (P2, 11 dicembre 2026).** `pairing` scrive lo schema 2 e accetta lo schema 1; `Controller` porta `public_key: Option<String>`; il commit chiama `register_paired(id, name, publicKey)`. `administration::upgrade_registry(&SharedRoot)` restituisce `RegistryUpgrade { migrated, durability }`; l'avvio lo chiama subito dopo `share()` e prima di configurazione e journal. `channel::access` espone `Recognition`, `recognize`, `refusal_document` e `refuse`; `channel::tls` espone `AnyP256ClientVerifier` e `server_config` è generico sul verificatore; `server::Session::peer_spki` espone lo SPKI. Le prove: 24 di libreria nel modulo `channel` (21 in `tests.rs`, due in `access.rs` e il tetto dei secchielli in `server.rs`), tra cui TB-02/N8 (chiave sostituita rifiutata senza contenuti), TB-03 (revocato con il solo `appError`) e TB-04 (handshake e frame registrati che non aprono sessioni); 2 di processo in `crates/totum-daemon/tests/d13_registry.rs` per la migrazione; le prove di pairing e del registro esistenti sono aggiornate agli schemi correnti.

**Revisione.** Con P3 (primo collegamento `welcome`/`welcomeAck` e credenziale del relay), P4 (superficie B sul canale) e P5 (ascolto controllato sulla rete locale); con il client reale, che deve trattare `appError` e la chiusura silenziosa come condizioni del primo collegamento e del recupero.

## AD-043 — Prima consegna e credenziale del relay sul canale (D13 P3)

**Data:** 12 dicembre 2026. **Stato:** accettata dal proprietario l'11 dicembre 2026 e attuata con D13 P3. **Ambito:** `channel::contact`, `administration` (`prepare_delivery`, `record_first_contact`), `controller_registry` (`set_relay_credential`, `set_first_contact`), `pairing::Record::close`, documentazione. Specifica in [controller-channel.md](controller-channel.md) e [d12-pairing.md](d12-pairing.md). Le decisioni di prodotto ADR-036 (pinning e credenziale al primo collegamento) restano nel monorepo privato.

**Contesto.** P2 ha collegato l'identità del controller al trasporto, ma una connessione autenticata non riceveva nulla: la credenziale del relay, che il client deve conservare per usare il relay, non aveva un momento di nascita né un percorso di consegna, e il record di pairing restava `confirmed` anche dopo il primo collegamento riuscito. Il piano chiede che la credenziale sia persistita **prima** dell'invio, che una riconnessione ripeta la stessa consegna senza generarne una nuova, che nessun arresto fra generazione, invio, persistenza e riscontro produca una credenziale persa o un'associazione inventata, e che la credenziale non compaia in chiaro nei byte registrati (N20).

**Alternative valutate.**

- **Credenziale generata al commit del pairing e consegnata con la cerimonia stdio.** Avrebbe evitato un nuovo documento sul canale, ma il pairing può avvenire giorni prima del primo collegamento, la credenziale sarebbe esistita senza un consumatore e la cerimonia stdio non è cifrata né destinata al prodotto. Rifiutata: nasce al primo collegamento, sul canale cifrato.
- **Credenziale derivata dalla chiave dell'hub o dal pairing.** Avrebbe evitato una scrittura, ma la renderebbe prevedibile da chi conosce lo stato e non sarebbe revocabile in modo indipendente. Rifiutata: 32 byte casuali dal generatore di piattaforma.
- **Credenziale consegnata soltanto dopo il riscontro, in un secondo scambio.** Avrebbe semplificato la macchina degli stati, ma un client che si disconnette dopo il riscontro non l'avrebbe mai ricevuta; con la consegna prima del riscontro la riconnessione la ripete. Rifiutata.
- **`firstContact` scritto dal pairing o da un comando.** Avrebbe unito associazione e primo contatto, ma il primo contatto è un fatto del canale e un comando lo renderebbe falsificabile dall'amministrazione locale. Rifiutata: scrittura riservata al canale.
- **`welcome`/`welcomeAck` come messaggi della superficie B.** Sarebbero arrivati con P4 e avrebbero legato il primo collegamento al contratto della superficie B, che non è ancora progettato. Rifiutata: documenti locali al canale con schema 1 e framing condiviso, come `appError`.
- **Credenziale e primo contatto come modifiche amministrative con revisione ed evento.** Avrebbe reso visibile ai controller un cambio che non li riguarda come grant e avrebbe anticipato un evento che P4 dovrà comunque definire. Rifiutata: scritture senza revisione e senza eventi.
- **Persistenza dopo l'invio, con rigenerazione alla riconnessione.** Avrebbe reso la consegna più semplice, ma un arresto fra invio e persistenza perderebbe la credenziale e il client resterebbe con un valore che l'hub non conosce. Rifiutata: persistenza prima di qualunque byte.

**Decisione.** Sulla sessione autenticata di una voce `active` senza `firstContact`, `channel::contact` genera se manca una credenziale di 32 byte casuali in 64 esadecimali minuscoli e la persiste nel registro con `set_relay_credential` prima di restituire `Prepared`; poi invia `{"schemaVersion":1,"type":"welcome","grantRevision":N,"grants":{...},"relayCredential":"...","firstDelivery":bool}` nel framing condiviso a quattro byte big-endian con il limite di 64 KiB. Il client risponde `{"schemaVersion":1,"type":"welcomeAck"}`, con schema e tipo controllati e campi sconosciuti rifiutati. Solo allora `accept` scrive `firstContact` con `set_first_contact` (prima scrittura vince) e, quando il record di pairing è `confirmed` e appartiene allo stesso controller per identificativo e chiave pubblica, lo porta a `closed`; l'hub risponde `{"schemaVersion":1,"type":"ackOk"}` soltanto dopo la persistenza. Una voce non `active` riceve il solo `appError revoked` prima o dopo `welcome`, senza contenuti e senza scritture; una chiave sconosciuta chiude in silenzio. La preparazione è serializzata nel processo, così due prime connessioni simultanee condividono una sola credenziale. `firstContact` e `relayCredential` non avanzano la revisione, non pubblicano eventi e non hanno un comando.

**Conseguenze.** La consegna è ripetibile: un arresto prima della persistenza non invia nulla e il tentativo successivo genera una credenziale nuova (G2); dopo la persistenza e prima dell'invio la riconnessione consegna lo stesso valore (G3); dopo l'invio e prima del riscontro la consegna si ripete identica con `firstDelivery: true` (G4). Dopo il riscontro `welcome` porta `firstDelivery: false` e la stessa credenziale, e un `welcomeAck` ripetuto è accolto senza riscritture. Il record di pairing si chiude soltanto per il proprio controller: un record assente, di un altro controller o non confermato resta intatto, e un documento di pairing invalido o di schema non compreso non blocca la consegna (un errore di lettura o di protezione resta operativo). La credenziale attraversa solo un frame cifrato; `Prepared` la redige in `Debug` e nessun documento, evento o log la porta. Il primo collegamento non è ancora collegato al binario residente: P4 lo collegherà alla superficie B e P5 all'ascolto sulla rete locale.

**Attuazione (P3, 12 dicembre 2026).** `controller_registry` espone `set_relay_credential` e `set_first_contact` (validazione 64 esadecimali, chiave e credenziale richieste, prima scrittura vince, nessuna revisione); `administration` espone `prepare_delivery` e `record_first_contact` con temporaneo `.admin.<pid>.<n>.tmp` a 0600, sostituzione atomica e sincronizzazione; `pairing::Record::close` porta `confirmed` a `closed` ed è no-op su `closed`, rifiuto sugli altri stati; `channel::contact` espone `prepare`, `accept`, `run`, `Lookup`, `Acceptance`, `Outcome`, `Prepared` e i documenti `welcome`, `welcomeAck`, `ackOk`. Le prove: 38 nel modulo `channel`, di cui 10 nuove in `tests.rs` (G2–G4, riscontro ripetuto, primo contatto mai sovrascritto, chiusura solo del proprio record, due prime connessioni simultanee, revoca prima e dopo `welcome`, consegna TLS con la credenziale assente dai byte registrati) e 4 nuove in `contact.rs` (documento `welcome` canonico, `ackOk` canonico, riscontri non validi rifiutati, redazione in `Debug`); le prove del registro (10), dell'amministrazione (9) e del pairing (24) sono aggiornate.

**Revisione.** Con P4 (superficie B sul canale), P5 (ascolto controllato sulla rete locale) e con il client reale, che deve conservare la credenziale, trattare `firstDelivery` e ripetere `welcomeAck` in modo idempotente dopo una riconnessione.

## AD-044 — Superficie B sul canale del controller (D13 P4)

**Data:** 12 dicembre 2026. **Stato:** accettata dal proprietario il 12 dicembre 2026 e attuata con D13 P4. **Ambito:** nuovo modulo `channel::surface`, `controller::Service`, `Hub::sync_controller`, `adapter_host` (solo attrezzatura di prova), documentazione. Specifica in [controller-channel.md](controller-channel.md). Le decisioni di prodotto ADR-032 (TLS 1.3 con autenticazione mutua), ADR-034 (nessuna rotazione in banda) e ADR-036 (pinning e credenziale al primo collegamento) restano nel monorepo privato.

**Contesto.** P1–P3 hanno portato trasporto, riconoscimento e prima consegna, ma dopo `ackOk` la sessione autenticata non aveva una superficie applicativa: M3 aveva definito la conversazione della superficie B soltanto sul canale locale `controller.sock` con il controller `local-test`. P4 deve far parlare gli stessi messaggi al controller reale riconosciuto dallo SPKI, con le decisioni autorizzate da `authz` e policy come in M3, e provare sul percorso reale TB-05 (due controller in simultanea), TB-06 e TB-21 (classe effettiva e classe assente) e TB-24 (riduzione dei grant durante la connessione), comprese la chiusura al cambio dei grant e la revoca.

**Alternative valutate.**

- **Un solo thread che serve connessioni e hub.** Avrebbe semplificato lo scambio, ma una lettura TLS lenta o un client silenzioso avrebbe bloccato l'hub e tutti gli altri controller. Rifiutata: thread per connessione con canali verso l'hub.
- **Un secondo proprietario dell'hub sul thread della connessione.** Avrebbe evitato i canali, ma avrebbe duplicato journal e stream e rotto AD-029 (un solo proprietario sul thread dell'hub). Rifiutata.
- **`Administration::open` per identificare e ricontrollare ogni connessione.** L'amministrazione occupa uno slot singolo per radice: due connessioni simultanee si sarebbero contese la risorsa e una sarebbe stata chiusa con `AlreadyOpen`. Rifiutata: il riconoscimento è una lettura e usa `administration::load_registry` senza occupare lo slot, come i comandi di lettura di D10.
- **Superficie B riscritta per il canale.** Avrebbe duplicato le regole della conversazione di M3 (primo frame, un solo stream, comandi su stream aperto, ripresa, battiti). Rifiutata: il broker riusa `controller::Service` per connessione.
- **Chiusura come errore per un peer che sparisce senza `close_notify`.** Un processo del controller terminato è la chiusura normale di un'applicazione, non un guasto del server. Rifiutata: `UnexpectedEof`, `ConnectionReset` e `ConnectionAborted` in lettura sono una connessione chiusa; nessun frame parziale è stato consegnato.
- **Broker e connessione collegati direttamente.** Avrebbe legato i due thread con un lock condiviso sull'hub. Rifiutata: `sync_channel` per le richieste verso il broker e una coda in uscita per connessione, con la chiusura della coda come unico segnale di fine.
- **Thread della connessione e broker sul thread dell'hub, registro letto senza slot, conversazione di M3 riusata e TB sul percorso reale.** Scelta.

**Decisione.** `channel::surface` introduce `serve_connection(&SharedRoot, &mut Session<'_>, &Sink, now_ms)`: il thread della connessione legge il registro con `load_registry`, riconosce lo SPKI, attacca la connessione al broker (`Request::Attach` con identità, grant e coda in uscita) e da lì parla soltanto per canali. Alterna letture con scadenza `READ_TICK` di 100 ms e scritture delle consegne, conserva i byte parziali e impone le regole della conversazione di M3: il primo frame deve essere `streamOpen`, un solo stream aperto, comandi e consultazioni soltanto su uno stream aperto, `resyncRequired` non correlato a una chiusura; un messaggio fuori dalla conversazione chiude senza byte. Ogni secondo rilegge la voce: revoca → `appError` `revoked` e chiusura, voce sparita → chiusura silenziosa, grant cambiati → `Request::Grants`. `Broker` vive sul thread dell'hub, tiene un `controller::Service` per connessione e in `serve` registra o aggiorna i grant con `Hub::sync_controller` o inoltra al servizio gli `streamOpen`, i comandi e le consultazioni; `poll` fa girare gli stream. Una riduzione dei grant chiude gli stream con `GrantsChanged` come in D9 e la connessione resta aperta per un nuovo snapshot; le destinazioni rimosse non consegnano più e un comando verso la sessione senza grant riceve `permissionDenied`/`sessionNotGranted` senza esecuzione. Le decisioni seguono il percorso D6–D8: `requestRaised` entra nel catalogo, lo snapshot e le consegne portano `requestUpdate`, la prima decisione valida vince e la seconda riceve `alreadyResolved`, la classe effettiva è il massimo fra riportata, azione e minimo di policy, una classe assente vale `high` con base `absent` e una decisione alta senza conferma esplicita è respinta con `confirmationRequired` riprovabile.

**Conseguenze.** Il canale parla la superficie B a nome del controller reale senza un secondo percorso di scrittura e senza duplicare la conversazione di M3; più connessioni simultanee si identificano e si ricontrollano senza contendersi lo slot dell'amministrazione. Un client lento o malformato non blocca gli altri: il broker serve richieste già lette e le letture TLS avvengono sui thread delle connessioni. Il limite di otto connessioni autenticate resta quello del listener. P4 non collega ancora il listener al binario residente: la superficie B è provata con il server in memoria e l'hub della libreria, e P5 porta l'ascolto controllato sulla rete locale. Nessuna dipendenza nuova.

**Attuazione (P4, 12 dicembre 2026).** `channel::surface` espone `serve_connection`, `Broker`, `Request`, `Sink`, `Outcome`, `SurfaceError` e la connessione `Connection`; `channel::server::Session` espone `set_read_timeout` e `set_write_timeout`; l'attrezzatura di prova di `adapter_host` accetta capability e catalogo (`fake_adapter_with`, `FakeDiscovery`) e consente di alzare una `RequestRaised` come farebbe l'adapter (`FakePeer::raise`), negoziando l'hello come il percorso reale. Le prove sono 9 in `src/channel/tests.rs`, con TLS reale e un adapter di prova senza processo: snapshot e consegna dal vivo, TB-05, TB-06, TB-21, TB-24, revoca durante la connessione, chiave sconosciuta, primo frame fuori dalla conversazione e peer sparito senza `close_notify`; le prove del modulo `channel` sono 47 e l'intera suite del workspace resta verde. La lettura del registro nel canale non occupa lo slot dell'amministrazione e un peer che chiude senza `close_notify` è una connessione chiusa.

**Revisione.** Con P5 (ascolto controllato sulla rete locale e collegamento al processo residente), con il client reale e con la verifica sul telefono; la macchina degli stati della connessione e le sospensioni dell'autorizzazione restano quelle di M3 e di D8.

## AD-045 — Ascolto del canale e superficie B nel daemon residente (D13 P5)

**Data:** 12 dicembre 2026. **Stato:** accettata dal proprietario il 12 dicembre 2026 e attuata con D13 P5. **Ambito:** `resident` (collegamento del listener e della superficie B al processo), `channel::server` (sessione indipendente dal listener e accettazione separata dall'handshake), `channel::contact` e `channel::surface` (firme), `startup` (accesso `SharedRoot`), `main` (riga di prontezza), nuova prova di processo `crates/totum-daemon/tests/d13_p5_channel.rs`, documentazione. Specifica in [controller-channel.md](controller-channel.md).

**Contesto.** P1–P4 avevano portato trasporto, riconoscimento, prima consegna e superficie B, ma il binario residente non leggeva `channel.json` e non apriva alcun listener: la superficie B era provata soltanto con il server in memoria e l'hub della libreria. P5 deve collegare l'ascolto controllato sulla rete locale al processo residente e provare sul percorso reale la matrice TB-02, TB-03, TB-04, TB-05, TB-06, TB-09, TB-16, TB-21 e TB-24, N20, l'assenza di contenuti prima dell'autenticazione e la credenziale mai in chiaro.

**Alternative valutate.**

- **Handshake dentro il ciclo di accettazione.** Avrebbe mantenuto un solo thread per il listener, ma una connessione lenta o muta avrebbe trattenuto l'accettazione delle successive per cinque secondi. Rifiutata: `accept_raw` separa l'accettazione TCP dall'handshake, che avviene su un thread per connessione con la stessa scadenza di cinque secondi.
- **Sessione TLS legata alla vita del `Server`.** La `Session` prestata e il `Gate` con un riferimento al listener non permettevano di spostare la sessione su un thread `'static`. Rifiutata: il `Gate` vive in `Arc`, `Admission` non ha più parametri di vita, `accept_raw` restituisce una `Accepted` che può completare l'handshake ovunque e la `Session` non dipende più dal `Server`.
- **Un secondo percorso dell'hub per la superficie B.** Avrebbe duplicato journal e stream o introdotto un lock condiviso, rompendo AD-029. Rifiutata: la superficie B confluisce nello stesso `Requests` del thread dell'hub, che resta l'unico proprietario.
- **Attesa esclusiva sul canale locale quando l'endpoint esiste.** Una richiesta della superficie sarebbe stata letta solo dopo la scadenza dell'attesa locale. Rifiutata: `wait_for_first` attende il primo dei canali aperti e ogni giro svuota comunque entrambe le code fino a `REQUEST_BATCH`.
- **Listener aperto dopo la prontezza.** La riga di prontezza avrebbe nominato una porta non ancora in ascolto. Rifiutata: certificato, TLS e bind avvengono prima del journal e dell'hub, e un errore è un avvio non riuscito (uscita 1) senza prontezza.
- **Canale spento trattato come errore.** Senza `channel.json` il processo deve restare quello di M2.3. Confermata l'assenza di listener come comportamento predefinito, dichiarata nella prontezza.
- **Sessione indipendente, handshake per connessione, superficie nel `Requests` esistente e prontezza solo a listener pronto.** Scelta.

**Decisione.** `resident::start` legge `channel.json` con `channel::load` sulla radice verificata; soltanto se è acceso carica o crea il certificato dell'hub con `channel::cert::load_or_create` (0600), costruisce il trasporto con `AnyP256ClientVerifier` e apre `channel::Server` con i limiti predefiniti, prima del journal e dell'hub. Una porta occupata, un certificato non scrivibile o un errore di bind fermano l'avvio prima della prontezza. La coda verso la superficie ha capacità `REQUEST_BATCH` (64) e il thread dell'hub la legge nello stesso `Requests` dell'endpoint locale. Le due code si svuotano in sequenza, prima quella locale: un endpoint locale che producesse senza pause almeno un lotto di richieste per giro terrebbe la superficie fuori dal giro; oggi l'endpoint è il solo `local-test` di sviluppo e l'ordine andrà rivisto quando un controller reale e l'endpoint locale saranno attivi insieme. Il thread `totum-channel` accetta in un ciclo: una connessione rifiutata dai limiti è saltata, un errore di `accept` riprende dopo un secondo senza fermare il listener, e ogni connessione ammessa completa l'handshake su un thread `totum-channel-conn` che esegue `channel::contact::run` e, soltanto su `Delivered`, `channel::surface::serve_connection`. La prontezza resta l'ultimo passo e nomina la porta effettiva quando il canale è acceso, altrimenti «nessun listener di rete».

**Conseguenze.** Con `channel.json` acceso il daemon residente parla la superficie B ai controller riconosciuti sulla rete locale, con gli stessi messaggi, decisioni e limiti di M3; senza il documento resta il processo di M2.3 senza porte in ascolto. Un client lento non trattiene l'accettazione e un errore di accettazione non spegne il canale. La matrice TB è provata sul percorso reale da `tests/d13_p5_channel.rs`, che avvia il binario con una HOME temporanea, abilita l'adapter di riferimento in modalità `requests` a daemon fermo e parla TLS con la chiave del controller fissata nel registro. La prova con due host sulla rete di sviluppo è stata eseguita il 15 dicembre 2026 con il probe Rust e registrata in [controller-channel.md](controller-channel.md). Nessuna dipendenza nuova.

**Attuazione (P5, 12 dicembre 2026).** `channel::server` espone `accept_raw`, `Accepted { peer, handshake }` e una `Session` non più legata al listener; `startup::shared` dà al residente lo `SharedRoot` già verificato; `resident` aggiunge `Requests` con due sorgenti, `channel_port` e `is_serving_channel`; `main` nomina la porta nel messaggio di prontezza. Le prove di processo sono 7: senza `channel.json` nessun listener né certificato (TB-09 senza canale); percorso reale con prima consegna, snapshot, TB-06 e TB-21 e N20 sulle registrazioni cifrate; TB-05 con due controller e la prima decisione che vince; TB-02 e TB-03 con chiave sconosciuta, revoca e controller valido ancora servito; TB-09, TB-16 e TB-04 con testo in chiaro, byte casuali, nulla e trascrizione di handshake riprodotta, senza handshake aperto per gli input non TLS e con il residente che chiude la trascrizione senza servire la superficie, seguito da un client valido; raffica di connessioni invalide che non impedisce al client valido di essere servito; TB-24 con riduzione dei grant, `resyncRequired` `grantsChanged`, snapshot vuoto e comando respinto con `permissionDenied`/`sessionNotGranted`. Il tipo di record TLS non è una prova di assenza di contenuti: in TLS 1.3 i messaggi di handshake successivi al `ServerHello` viaggiano cifrati dentro record applicativi, e l'assenza di byte applicativi prima dell'autenticazione resta provata dal codec delle prove di P1–P2.

**Revisione.** Con il client reale (Flutter), fuori dalla chiusura di D13 lato Rust, e con il probe Rust per il collaudo fra due host, eseguito il 15 dicembre 2026 (AD-048, `ef91db4`); discovery, pairing di rete e rotazione della credenziale restano passi successivi.

## AD-046 — Finestra di pairing nel daemon residente, endpoint di rete e QR (D12 P6)

**Data:** 13 dicembre 2026. **Stato:** autorizzata dal proprietario il 13 dicembre 2026 e in attuazione con D12 P6. **Ambito:** `pairing` (refactoring del flusso e nuovo modulo `endpoint`), `resident` (lavori di commit verso il thread dell'hub), `startup` (servizio e collegamento al canale amministrativo), `admin` (tre richieste nuove su Unix e Windows), `totum-contract` (superficie A), `totum-cli` (console del pairing e rendering del QR), `platform` (nome host), documentazione e prove. Specifica in [pairing-endpoint.md](pairing-endpoint.md).

**Contesto.** D12 espone la cerimonia soltanto nel comando a stdio, che tiene il lock esclusivo e impedisce al daemon residente di girare; D13 P3 lascia al primo contatto TLS la chiusura del record, ma nessun endpoint di rete permette al controller di arrivarci. Il QR è fuori da D12 e il client C1 lo pretende: senza un canale fuori banda il daemon non è associabile da un telefono reale.

**Alternative valutate.**

- **Riusare `flow::run` così com'è sul socket.** Avrebbe inviato al controller il messaggio `window` con `longCode` e `shortCode`, mettendo il codice lungo sul filo e violando la specifica C1. Rifiutata: il flusso va estratto in un nucleo parametrizzato da consegna della finestra e da committer.
- **Un solo listener con `window` immediato.** Il client QR rifiuta un `window` nella fase in cui invia subito `share`, il client manuale non può inviare `share` senza `window`: un solo flusso non serve i due percorsi. Rifiutata: due porte effimere, la QR senza `window`, la manuale con `window` senza codici.
- **Commit dal thread della cerimonia.** `commit::run` vuole `&mut Journal`, e il journal ha un solo proprietario sul thread dell'hub (AD-029): aprirne un secondo consumatore è un rifiuto del journal. Rifiutata: un lavoro di commit inviato all'hub e atteso dalla cerimonia; la riconciliazione del record residuo passa dallo stesso canale.
- **Finestra aperta all'avvio.** Una porta in ascolto per tutta la vita del processo avrebbe allargato la superficie senza un gestore presente. Rifiutata: nessuna porta finché l'amministrazione locale non chiede la finestra, che dura 120 secondi.
- **Connessione amministrativa lunga per la conferma.** Avrebbe rotto il modello a una richiesta e una risposta con scadenza di cinque secondi. Rifiutata: polling di `pairingStatus` ogni 500 ms e `pairingConfirm` come richiesta breve.
- **Conferma locale automatica.** Senza conferma sul computer il codice di verifica mostrato dal controller non sarebbe controllato da nessuno. Rifiutata: la conferma resta obbligatoria e avviene sulla console.
- **Disegnare il QR con un crate con dipendenze o con un encoder proprio.** Il primo allarga il grafo, il secondo è codice crittografico-adiacente non verificato. Rifiutata: `qrcodegen` 1.8.0, zero dipendenze, una sola crate del CLI.
- **Nucleo condiviso del flusso, due porte, commit sull'hub, console a polling, `qrcodegen`.** Scelta.

**Decisione.** `pairing::flow` espone un nucleo riusabile che riceve un committer (stdio: journal proprio; rete: lavoro all'hub) e una consegna della finestra (stdio: `window` con codici verso il canale di prova; QR: nessun `window`; manuale: `window` senza codici). `pairing::endpoint::Service`, creato all'avvio e collegato al residente con il mittente dei lavori, apre al massimo una finestra: record schema 2 invariato, certificato dell'hub per il `pin`, due socket dual-stack da `socket2`, indirizzi primari per famiglia, QR `totum://pair/1` conforme a C1, fasi `inactive`, `listening`, `awaitingConfirmation`, `committing`, `confirmed`, `cancelled`, `failed`, `expired` e conferma locale via `pairingConfirm`. Il contratto di superficie A guadagna `openPairing`/`pairingOpened`, `pairingStatus`/`pairingStatusReport`, `pairingConfirm`/`pairingDecision` e `pairingError`. `totum pair` sceglie: daemon raggiungibile → console di rete, altrimenti stdio di D12. Il controller entra nel registro senza grant (ADR-035) e il primo contatto TLS chiude il record.

**Conseguenze.** Il pairing diventa possibile con il daemon residente e su un telefono reale, con il codice lungo fuori dalla rete e la conferma locale obbligatoria. Il journal resta a un solo proprietario e la cerimonia non blocca hub, canale né amministrazione. Un record residuo `committing` viene riconciliato all'apertura della finestra successiva. Il QR non porta la porta del canale: il client la riceverà con C2. Il firewall di Windows può chiedere l'autorizzazione alla prima finestra.

**Aggiornamento (D12 P7).** La frase sul QR senza porta del canale è superata da AD-047: il QR porta `tls=<porta>` quando il canale è abilitato.

## AD-047 — Porta del canale TLS nel QR di pairing (D12 P7)

**Data:** 13 dicembre 2026. **Stato:** autorizzata dal proprietario il 13 dicembre 2026 e in attuazione con D12 P7. **Ambito:** `pairing::endpoint` (porta del canale nel servizio e in `build_qr`), `resident` (porta del listener al servizio), `totum-cli` (riga della console), documentazione e prove. Specifica in [pairing-endpoint.md](pairing-endpoint.md).

**Contesto.** Il client C2 deve collegarsi all'hub dopo la cerimonia, ma il QR di D12 P6 non dichiara la porta effimera su cui il residente ascolta il canale TLS (D13 P5): le due porte del QR servono solo alla cerimonia e muoiono con la finestra. Senza la porta il telefono non ha un indirizzo a cui tornare dopo il pairing, e non esiste ancora una discovery che la sostituisca.

**Alternative valutate.**

- **Un campo nuovo nel contratto `PairingOpened`.** Avrebbe reso la porta un dato della superficie A, con validazione e compatibilità proprie, mentre il QR è già il canale fuori banda che il client decodifica. Rifiutata: la porta resta dentro `qr`, che è una stringa già limitata a 2048 byte.
- **`totum://pair/2`.** Avrebbe rotto il parser C1 e imposto doppio parsing al client. Rifiutata: parametro opzionale nella versione 1; il client C1 continua a leggere i QR senza `tls` e solo quello nuovo richiede l'aggiornamento.
- **Lettura di `channel.json` dal servizio di pairing.** Avrebbe duplicato la configurazione e potuto discordare dal listener effettivamente aperto (porta occupata, canale spento dopo l'avvio). Rifiutata: la porta arriva da `resident::start`, la stessa passata a `channel::Server::bind`, ed è `Some` solo se il bind è riuscito.
- **Porta nel QR obbligatoria.** Avrebbe reso il pairing impossibile senza canale, rompendo D12 P6 e i test esistenti. Rifiutata: il QR resta quello di P6 senza canale; è il client C2 a rifiutarlo.
- **Parametro opzionale `tls` nel QR v1, porta dal residente, riga nella console.** Scelta.

**Decisione.** `pairing::endpoint::Service` porta con sé `channel: Option<u16>`, passato da `resident::start` con la porta del listener TLS quando `channel.json` è abilitato e il bind è riuscito; il servizio non apre né chiude quel listener. `build_qr` aggiunge `&tls=<porta>` dopo `name` e prima degli `addr`, una sola volta, con la porta canonica per costruzione (`u16`, 1024–65535, senza zeri iniziali). Senza canale il QR resta quello di D12 P6 e `openPairing` non cambia esito. `totum pair` stampa `Canale TLS: porta <n>` quando il parametro c'è, altrimenti `Canale TLS: non abilitato (totum channel enable)`. Il contratto e le fasi non cambiano.

**Conseguenze.** Il QR di pairing è sufficiente al client C2 per raggiungere il canale TLS dopo la cerimonia, senza discovery né un secondo canale fuori banda. Un client C1 rifiuta `tls` come parametro sconosciuto: finché il client C2 non è distribuito, client e daemon si aggiornano insieme e il QR con canale non è leggibile dalle build C1; è un limite dichiarato. La porta resta quella configurata, quindi cambiarla invalida gli indirizzi già associati e richiede un nuovo pairing. Le prove sono P7-01…P7-04 di [pairing-endpoint.md](pairing-endpoint.md).

**Revisione.** Il collegamento TLS del client, la prima consegna e la superficie B reale sono C2; nessun'altra modifica al daemon è inclusa.

## AD-048 — Probe Rust di prova per il collaudo fra due host (D13)

**Data:** 14 dicembre 2026. **Stato:** autorizzata dal proprietario il 14 dicembre 2026, attuata con il probe di prova e verificata nel collaudo fra due host del 15 dicembre 2026; D13 chiuso. **Ambito:** nuovo esempio `crates/totum-daemon/examples/channel_probe.rs`, modulo condiviso `crates/totum-daemon/tests/support/channel_probe.rs`, prova `crates/totum-daemon/tests/d13_probe.rs`, documentazione. Specifica in [controller-channel.md](controller-channel.md). La decisione 7 del piano D13 del monorepo privato chiede, per la chiusura lato Rust, due host sulla rete di sviluppo e un client Rust di prova.

**Contesto.** D13 P5 ha collegato il listener TLS e la superficie B al daemon residente e le prove di processo coprono la matrice in ambiente controllato, ma il repository pubblico non aveva un client Rust eseguibile da un secondo host: `tests/support/controller.rs` è un supporto interno alle prove. Il client Flutter di prodotto non copre TB-02, TB-04, TB-05 e N20 e non soddisfa il criterio Rust di D13. Senza un probe autorizzato la Parte B del collaudo fra due host non è eseguibile.

**Alternative valutate.**

- **Un nuovo binario di produzione per il probe.** Avrebbe allargato la superficie installata e il perimetro dei binari con uno strumento di sola prova. Rifiutata: esempio Cargo separato, non installato e non collegato all'hub.
- **Una sola prova d'integrazione nel crate.** Avrebbe coperto il percorso residente in CI ma non sarebbe stata eseguibile sul secondo host della rete di sviluppo. Rifiutata: il nucleo del probe è condiviso fra esempio e prova d'integrazione.
- **Un client separato con dipendenze proprie.** Avrebbe introdotto un secondo grafo di dipendenze e una copia della logica TLS e del framing. Rifiutata: il probe riusa il supporto e le dipendenze già ammesse del crate, senza crate nuove.
- **Probe che stampa anche chiavi private o credenziali per diagnosi.** Avrebbe facilitato la diagnosi ma violato il vincolo di non esporre segreti in output o evidenze. Rifiutata: `init` stampa solo le chiavi pubbliche compresse e il probe non stampa né registra credenziali del relay, chiavi private o contenuti delle richieste.
- **Esempio Cargo con nucleo condiviso, comandi `init`/`registry`/`run`, prova d'integrazione sul residente e nessuna nuova dipendenza.** Scelta.

**Decisione.** `crates/totum-daemon/examples/channel_probe.rs` è un esempio eseguibile del solo crate `totum-daemon`, separato dal daemon di produzione e non collegato all'hub. `init --dir` genera quattro identità P-256 (`alice`, `bob`, `revoked`, `stranger`) con certificato e chiave PKCS#8 in file 0600 dentro una directory 0700, rifiuta di sovrascrivere file esistenti e stampa soltanto le chiavi pubbliche compresse; `registry --keys` stampa il registro schema 3 per la provvisione dell'host A con `alice` e `bob` attivi e grant pieni, `revoked` revocato e `stranger` omesso; `run --host <host> --port <porta> --keys <dir> (--cert <hub.crt> | --pin <64-hex>) [--daemon-log <file>]` fissa il certificato dell'hub tramite SHA-256 del DER e parla TLS 1.3 con autenticazione mutua. La matrice del probe comprende TB-09 e TB-16 con richiesta HTTP, byte casuali, connessione vuota e raffica di sei connessioni invalide, TB-02 con la chiave sconosciuta, TB-03 con la voce revocata, TB-04 con la trascrizione TLS riprodotta, TB-06 e TB-21 con conferma obbligatoria e decisione riuscita, TB-05 con due controller e una sola decisione vincente, TB-24 con la riduzione dei grant dal vivo e N20 sui byte TLS registrati e sul log del daemon quando fornito. Dopo le connessioni grezze il probe attende dieci secondi per lasciare ricostituire il secchiello del listener; per TB-24 attende INVIO dopo che l'operatore ha ridotto i grant sull'host A. Ogni voce produce `[PASS]` o `[FAIL]` con un riepilogo finale e un fallimento comporta uscita 1; senza `--daemon-log` N20 controlla i soli byte TLS e stampa una nota. Il probe non usa `longCode`, non stampa credenziali del relay, chiavi private o contenuti delle richieste e non aggiunge dipendenze.

`crates/totum-daemon/tests/d13_probe.rs` (Unix) verifica la protezione 0600/0700 delle identità generate, la loro rilettura e il rifiuto di una seconda scrittura; avvia poi il daemon residente con una HOME temporanea, abilita l'adapter di riferimento in modalità `requests`, provvisiona il registro schema 3 e `channel.json`, esegue lo stesso probe contro il processo e sostituisce il registro per TB-24, richiedendo dieci voci superate e nessuna fallita. I binari di produzione e il perimetro delle dipendenze non cambiano.

**Conseguenze.** La Parte B del collaudo fra due host è eseguibile da un secondo computer con il probe compilato dal repository pubblico, senza strumenti di prodotto né segreti in evidenza. Il probe non esegue comandi di prodotto e non modifica registri: la provvisione iniziale resta dell'operatore con il daemon fermo e, per TB-24, l'operatore sostituisce atomicamente il registro dell'host A mentre il daemon è in esecuzione. Il collaudo fra due host è stato eseguito il 15 dicembre 2026 e registrato in [controller-channel.md](controller-channel.md) con dieci voci superate su dieci e D13 chiuso; il client Flutter reale e la verifica sul telefono restano condizioni della release.

**Revisione.** Con l'esecuzione del collaudo fra due host sulla rete di sviluppo il 15 dicembre 2026 e la registrazione dell'esito in [controller-channel.md](controller-channel.md).


## AD-049 — Adapter privato ZCode nell'elenco degli adapter ammessi

**Data:** 16 dicembre 2026. **Stato:** autorizzata dal proprietario ed attuata nel monorepo privato; il repository pubblico aggiorna soltanto la tabella chiusa di `adapters.json`. **Ambito:** `crates/totum-daemon/src/administration/adapters.rs`, messaggi della CLI e di `resident`, documentazione.

**Contesto.** L'adapter privato `totum-adapter-zcode` parla la superficie `app-server` di ZCode e dichiara prodotto `zcode`. Senza una voce nella tabella chiusa di `declared_identity`, né `totum agents enable zcode` né una voce schema 2 di `adapters.json` possono avviarlo dal daemon residente. Il sorgente dell'adapter e la sua configurazione restano nel monorepo privato.

**Decisione.** La tabella degli adapter ammessi aggiunge `zcode` con prodotto `zcode` e superficie `app-server`, oltre a `reference` (`reference`/`synthetic`, schema 1, senza argomenti) e `claude-code` (`claude-code`/`cli`). Lo schema 1 resta invariato e ammette il solo riferimento. Lo schema 2 accetta una voce `zcode` con argomenti verbatim, prodotto e superficie coerenti con la tabella, e l'host continua a confrontarli con l'`adapterHello` all'avvio. Nessun binario, sorgente o parametro specifico di ZCode entra nel repository pubblico: gli argomenti li fornisce l'amministratore locale.

**Conseguenze.** `totum agents enable zcode` e una voce schema 2 possono avviare l'adapter nel daemon residente; i messaggi di rifiuto nominano i tre adapter ammessi. Le prove unitarie coprono l'identità dichiarata e il round-trip schema 2 di `zcode`; il collaudo dal vivo resta nel monorepo privato con credenziali e sessioni dell'utente.

**Revisione.** Nessuna modifica ai contratti, al journal o alle altre politiche di sicurezza.

## AD-050 — Elenco e revoca dei controller con il daemon acceso (D14)

**Data:** 16 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno e attuata. **Ambito:** `crates/totum-contract/src/surface_a.rs`, `crates/totum-daemon/src/admin/`, `crates/totum-daemon/src/resident.rs`, `crates/totum-daemon/src/administration/mod.rs`, `crates/totum-cli/src/main.rs`, specifica [d14-admin.md](d14-admin.md).

**Contesto.** Il daemon deve diventare installabile e avere un'applicazione desktop per il pairing e per vedere che cosa è collegato. Fino a D13 le modifiche al registro richiedono la radice libera e il canale amministrativo serve soltanto lo stato e la finestra di pairing: un'applicazione accesa accanto al daemon non potrebbe elencare né revocare un telefono.

**Decisione.** La superficie A aggiunge `listControllers`/`controllerList`, `revokeController`/`controllerRevoked` e il rifiuto `controllerError`, e lo `statusReport` porta il campo facoltativo `channel`. L'elenco è letto dal thread della connessione senza occupare lo slot dell'amministrazione e non porta mai la chiave pubblica intera né la credenziale del relay, soltanto l'impronta `SHA-256[..8]`. La revoca è eseguita dal thread dell'hub, unico proprietario del journal (AD-029), con la stessa amministrazione e lo stesso evento della revoca a daemon fermo; il controller di prova locale resta fuori. Le tre scritture del registro nel residente — prima consegna, commit del pairing, revoca — si serializzano con un lock di processo. La CLI usa il daemon quando risponde e il registro su disco quando non è in esecuzione. La versione della superficie resta 1.0, come per i messaggi di D12 P6.

**Alternative scartate.** Un secondo percorso che notifichi la revoca al broker della superficie B: le connessioni rileggono già il registro ogni secondo, e un secondo canale verso l'hub aggiungerebbe uno stato da tenere coerente senza un guadagno percepibile. Esporre la chiave pubblica intera nell'elenco: l'impronta basta a riconoscere il telefono e coincide con quella della conferma del pairing.

**Conseguenze.** `totum controllers` e `totum controllers revoke` funzionano con il daemon acceso e la revoca chiude la connessione del telefono entro circa un secondo; `totum status` riporta il canale. Rinomina, grant e `local-test` restano comandi a daemon fermo. Nessuna dipendenza nuova. Il passo successivo è l'installazione con avvio al login e l'applicazione desktop, che consumerà questi messaggi.

**Revisione.** Q31 resta aperta: il canale identifica l'account, non l'eseguibile.

## AD-051 — Avvio e arresto ordinato del daemon (D15)

**Data:** 16 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno, in attuazione. **Ambito:** `crates/totum-contract/src/surface_a.rs`, `crates/totum-daemon/src/main.rs`, `crates/totum-daemon/src/admin/`, `crates/totum-daemon/src/resident.rs`, `crates/totum-cli/src/main.rs`, `.github/scripts/process-lifecycle.py`, specifica [d15-service.md](d15-service.md).

**Contesto.** Il daemon non ha un'uscita riuscita: SIGTERM lo termina senza chiudere il journal, senza fermare gli adapter in modo esplicito e lasciando `admin.sock` come residuo. launchd e systemd fermano i servizi con SIGTERM, l'applicazione desktop ha bisogno di «Esci» e di un avvio senza terminale, e su Windows un processo senza console non riceve un segnale di arresto. `totum autostart install` registra per errore il binario della CLI invece di `totum-daemon`.

**Decisione.** Un unico percorso di arresto ordinato, attivato dal messaggio `shutdown`/`shutdownAccepted` della superficie A su tutti i sistemi e da SIGTERM, SIGINT e SIGHUP su macOS e Linux: il canale amministrativo smette di accettare, il thread dell'hub ferma gli adapter e chiude il journal, i listener vengono chiusi, `admin.sock` ed evidenza sono rimossi dopo il controllo dell'identità, lo stato viene rilasciato e il processo esce con 0 entro 10 secondi, altrimenti con 1. I segnali sono bloccati all'inizio di `main` e letti da un thread con `sigwait`, con dichiarazioni `extern "C"` e senza gestori asincroni. La CLI aggiunge `totum daemon start` (avvio staccato del binario accanto alla CLI, attesa della prontezza) e `totum daemon stop`; `autostart install` registra `totum-daemon`.

**Alternative scartate.** La crate `signal-hook` o `ctrlc`: sarebbero dipendenze nuove per un solo `sigwait`. Gestori di segnale con una pipe interna: più codice in contesto asincrono senza vantaggi rispetto a `sigwait`. Attivare subito l'avvio automatico con `launchctl` o `systemctl`: appartiene al passo dell'installer, che dovrà scegliere anche fra Launch Agent e `SMAppService`. Un arresto via Windows `CTRL_CLOSE_EVENT`: richiederebbe una feature nuova e non raggiunge un processo staccato.

**Conseguenze.** Dopo SIGTERM l'esito atteso è 0 e non più la morte per segnale: l'harness `process-lifecycle` va aggiornato. Un arresto non ordinato (SIGKILL, crash) continua a essere recuperato all'avvio seguente. Nessuna dipendenza nuova.

**Revisione.** Q31 resta aperta: `shutdown` è servito a qualunque processo dello stesso account, come il resto del canale.

## AD-052 — Applicazione desktop nello stesso repository (DA1)

**Data:** 17 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno, in attuazione. **Ambito:** `apps/desktop/`, `Cargo.toml` della radice (sola esclusione), `.github/workflows/ci.yml` (job `desktop`), specifica [desktop.md](desktop.md).

**Contesto.** Il daemon è pronto per un'applicazione che lo governi senza terminale: canale amministrativo acceso (D14), arresto ordinato e avvio staccato (D15), pairing (D12) e canale del controller (D13). Il proprietario ha approvato la bozza dell'applicazione desktop (popover nella barra dei menu, pairing, Connections, notifiche, Settings, Agents, primo avvio, Diagnostics, disinstallazione, What's new, aggiornamenti Stable/Beta, interfaccia in inglese di default) e ha deciso il 17 dicembre 2026 di tenerla **nello stesso repository del daemon**, quindi pubblica, perché per chi la usa daemon e applicazione sono un unico prodotto con un unico installer.

**Decisione.** L'applicazione vive in `apps/desktop/` con Tauri 2 (stabile), React e TypeScript. È un **processo separato** dal daemon: parla con lui soltanto attraverso il canale amministrativo, come la CLI `totum`, usando la libreria del crate `totum-daemon` per percorso; non tiene chiavi né journal. Il daemon resta avviabile e funzionante senza l'applicazione. Il crate Rust dell'applicazione (`apps/desktop/src-tauri`) è un **workspace Cargo a sé**, escluso dal workspace della radice: le dipendenze di Tauri non entrano nel `Cargo.lock` del daemon né nei suoi job di CI. Tutte le lingue sono **incluse nell'applicazione** (inglese predefinito, scelta nelle impostazioni); nuove lingue arrivano con gli aggiornamenti. L'implementazione è affidata a GLM tramite OpenCode con revisione di Claude; il merge resta del proprietario.

**Dipendenze ammesse, solo in `apps/desktop/`.** Rust: `tauri` 2, `tauri-build` 2, `tauri-plugin-positioner` 2, `tauri-plugin-single-instance` 2, `serde`, `serde_json`; JavaScript: `react`, `react-dom`, `@tauri-apps/api`, `i18next`, `react-i18next` e, solo per sviluppo, `vite`, `@vitejs/plugin-react`, `typescript`, `@types/react`, `@types/react-dom`, `@tauri-apps/cli`, `vitest`. Ogni passo successivo che aggiunge dipendenze le elenca nella propria sezione di [desktop.md](desktop.md). Da DA2 il crate dell'applicazione dipende per percorso da `totum-daemon` e `totum-contract`.

**Alternative scartate.** Un repository privato separato: proposto, scartato dal proprietario per tenere un unico repository. Applicazione e daemon nello stesso processo: il daemon deve girare ad applicazione chiusa e un difetto della webview non deve raggiungere chiavi e journal. Interfacce interamente in Rust (Slint, egui): più spartane e senza continuità visiva con il design web. Lingue scaricabili a parte: un file di traduzione pesa pochi KB, mentre il download richiede server, firma e versioni allineate. Il crate dell'applicazione come membro del workspace della radice: porterebbe webkit2gtk e l'albero di Tauri in ogni job del daemon.

**Conseguenze.** L'interfaccia è pubblica. Il prototipo React privato resta privato: l'applicazione segue la bozza approvata e non ne copia sorgenti, asset, design system o screenshot. Installer, firma del codice e server degli aggiornamenti arrivano nel passo DA7 e richiederanno chiavi fuori da Git.

## AD-053 — Adapter di Claude Code e ZCode nel repository pubblico

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno, in attuazione. **Ambito:** `crates/totum-adapter-claude-code`, `crates/totum-adapter-zcode`, `Cargo.toml` e `Cargo.lock` della radice.

**Contesto.** L'applicazione desktop (AD-052) deve collegare gli agenti dalla schermata Agents, cioè installare il plugin di Claude Code e abilitare l'adapter di ZCode. Fino a oggi i due adapter vivevano nel monorepo privato (`adapters/claude-code`, `adapters/zcode`), dipendenti da `totum-contract` per commit: l'applicazione pubblica non avrebbe potuto costruirli né distribuirli senza un secondo percorso di build e rilascio.

**Decisione.** I due adapter passano in questo repository come membri del workspace, con `totum-contract` per percorso, e il monorepo smette di contenerli. Il codice arriva come copia senza la cronologia privata. Gli adapter restano eseguibili separati dal daemon (ADR-012 del monorepo); un solo workspace, una sola CI e un solo installer.

**Dipendenze.** Entra `sha2` (già usata dagli adapter nel monorepo, ADR-026) come dipendenza normale dei due crate degli adapter, non del daemon.

**Alternative scartate.** Adapter privati con i soli binari nell'installer: due build, un passaggio di rilascio in più e codice chiuso dentro gli agenti dell'utente, senza vantaggi di riservatezza (gli adapter traducono eventi in protocollo).

**Conseguenze.** I job Rust della CI compilano e provano anche gli adapter su Linux, Windows e macOS: dove un adapter non è supportato deve compilare con le sue parti escluse. Le prove dal vivo restano ignorate in CI.

## AD-054 — Disabilitazione di un adapter e runtime Electron per ZCode (DA4b)

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario il 18 dicembre 2026 con la specifica di DA4b, in attuazione. **Ambito:** `crates/totum-daemon/src/administration/adapters.rs` e `administration/mod.rs`, `crates/totum-cli/src/main.rs`, `crates/totum-adapter-zcode`, applicazione desktop in `apps/desktop/`, specifica [desktop.md](desktop.md).

**Contesto.** La pagina Agents dell'applicazione desktop (DA4b) collega e scollega Claude Code e ZCode. Scollegare — e «Try again» dopo un passo riuscito e uno no — deve togliere la voce da `adapters.json` come `totum agents enable` la mette, ma la libreria sapeva soltanto abilitare. L'adapter di ZCode parlava `app-server --stdio` con un Node di sistema, che un'applicazione grafica su macOS non trova nel proprio `PATH`.

**Decisione.**

- `Adapters::disable(name)` è l'inverso di `enable`: toglie la voce, rifiuta i nomi fuori dalla tabella chiusa ed è idempotente, perché una voce assente non è un errore. La revisione riportata è quella che la voce aveva più uno, come in un'abilitazione che cambia una voce, così l'evento `adapterChanged` della rimozione è maggiore dell'ultimo dell'abilitazione e porta `change` = `removed`, assente negli eventi di abilitazione, che restano byte per byte quelli di D10; lo schema del documento non torna indietro. `Administration::disable_adapter` è il punto di scrittura — documento con temporaneo protetto e sostituzione atomica, evento nel journal — e non chiede conferma, perché toglie capacità. La CLI guadagna `totum agents disable <nome>`, senza opzioni: esce con 0 anche quando la voce manca, con 2 per un nome non ammesso o opzioni inattese.
- `totum-adapter-zcode` guadagna `--node-is-electron`, un'opzione senza valore che aggiunge `ELECTRON_RUN_AS_NODE=1` all'ambiente pulito del processo figlio: `--node` può essere l'eseguibile Electron di ZCode (`ZCode.app/Contents/MacOS/ZCode`) e il runtime è quello dell'applicazione (verificato: Node 24). L'ambiente del figlio è composto da una funzione a sé, così da poterlo provare.
- L'applicazione installa il plugin di Claude Code con il sistema ufficiale dei plugin — `claude plugin marketplace add <cartella>` e `claude plugin install totum@totum-local --scope user`, con `--json` dove esiste — da un marketplace locale composto nella cartella dei dati dell'applicazione, e scollegare esegue l'inverso: `claude plugin uninstall totum@totum-local` e `claude plugin marketplace remove totum-local`. Le voci di `adapters.json` sono scritte con lo schema di DA4: daemon fermato, modifica sotto lock, riavvio. Nessuna dipendenza nuova e `Cargo.lock` della radice non cambia.

**Alternative scartate.** Riscrivere `adapters.json` dall'applicazione per togliere una voce: temporaneo, sostituzione atomica ed evento sono della libreria che li possiede, e la CLI avrebbe continuato a mancare del comando. Un Node di sistema per ZCode: l'applicazione grafica non eredita il `PATH` della shell e l'app porta già il proprio runtime. Modificare a mano `settings.json` di Claude Code per gli hook: non è il sistema ufficiale dei plugin, verificato invece dal vivo su Claude Code 2.1.332 con una `CLAUDE_CONFIG_DIR` temporanea.

**Conseguenze.** Una nuova abilitazione dopo una disabilitazione riparte dalla revisione 1: le revisioni raccontano la storia di una voce, non di un nome, e chi legge gli eventi li ordina con la sequenza del journal. Due esiti di `claude` dicono che le cose sono già come le vuole lo scollegamento — `not_installed` e `not_configured` — e l'applicazione li tratta come riusciti, così «Try again» riparte dal passo che manca. Una versione di Claude Code senza `--json` su un comando lo rifiuta come opzione sconosciuta: il comando si ripete senza e decide il codice d'uscita. Le prove sono unitarie in `administration` e nell'ambiente dell'adapter ZCode, d'integrazione in `d10_admin.rs` e `d10_commands.rs`, e — nell'applicazione — in `tests/agents_flow.rs` con il vero `totum-daemon` e un `claude` finto che registra gli argomenti: nessuna prova tocca `~/.claude` né un `claude` vero.

**Revisione.** Il collegamento a Diagnostics dalla riga in attesa di un nuovo tentativo arriva con DA6; i pacchetti di DA7 portano i binari degli adapter accanto all'applicazione.

## AD-055 — Avvio al login e primo avvio dell'applicazione desktop (DA5)

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario il 18 dicembre 2026 con la specifica di DA5, in attuazione. **Ambito:** applicazione desktop in `apps/desktop/` (modulo `autostart`, finestra `welcome`, `settings.json`, pagina delle impostazioni), specifica [desktop.md](desktop.md). Nessuna modifica in `crates/` e `Cargo.lock` della radice invariato.

**Contesto.** Il daemon si registrava all'accesso soltanto con `totum autostart install`, dal terminale, e dell'applicazione — l'icona nella barra dei menu — non si registrava nessuno: chi riavviava il computer si trovava un telefono che non riceveva più niente. L'applicazione inoltre apriva il popover su un account mai usato, senza dire che bisognava avviare il daemon, accendere il canale e associare un telefono.

**Decisione.**

- **Un interruttore solo**, «Start Totum at login», nel primo avvio e in Settings → General. Acceso vuol dire due registrazioni, entrambe per account e senza privilegi: il daemon con le primitive di `totum_daemon::autostart` che già usano `totum autostart install|remove|status`, sul binario `totum-daemon` trovato come in DA2; l'applicazione su se stessa con il meccanismo del sistema. Lo stato è letto dal sistema a ogni domanda, non custodito dall'applicazione: acceso se almeno una registrazione c'è — anche se l'utente l'ha spenta nelle impostazioni di sistema — e «Only partly set up» con «Repair» se una manca. Accendere tenta entrambe e rifà ciò che manca; spegnere toglie entrambe e non ferma il daemon in esecuzione; un errore è tipizzato (`autostart`, `autostartForeign`, più le categorie già note del binario mancante, dell'esecuzione elevata e della piattaforma), mai un codice grezzo.
- **macOS 13 e successivi**: `SMAppService.mainApp` — `register`, `unregister`, `status` e `openSystemSettingsLoginItems` — tramite `objc2-service-management`, della famiglia `objc2` che Tauri già usa. È il meccanismo attuale di Apple: l'applicazione compare con il proprio nome in Impostazioni di Sistema › Elementi login. Lo stato `requiresApproval` è dichiarato e mostrato con «Turned off in System Settings › Login Items» e «Open Login Items»; Totum non tenta di registrare di nuovo, perché il servizio risponde con un rifiuto e la scelta dell'utente resta sua. Fuori da un pacchetto `.app` — un eseguibile avviato da `cargo` o da `pnpm tauri dev` — la registrazione non si tenta: «Available in the installed app». Il pacchetto si riconosce dal percorso dell'eseguibile e la classe dal registro del runtime Objective-C, con `objc_getClass` dichiarata `extern "C"`: su un macOS senza `SMAppService` non si chiama ciò che non c'è.
- **Linux**: il file XDG `autostart/totum.desktop` della configurazione dell'account (`$XDG_CONFIG_HOME` se è impostata e assoluta, altrimenti `~/.config`), di testo: una desktop entry con `Exec` sul percorso dell'eseguibile — l'argomento fra virgolette, con `"`, `` ` ``, `$` e `\` protetti e `%` raddoppiato, nella forma che la specifica dice univoca — e la riga `X-Totum-Owned=true`. Si scrive in modo atomico, con un temporaneo 0600 rinominato sopra il file. La proprietà si riconosce dal contenuto: un file con lo stesso nome senza la riga di Totum, un collegamento o una cartella al suo posto, un file con la riga ma un `Exec` non riconosciuto non vengono mai sovrascritti né rimossi; un file di Totum che punta a un altro eseguibile è sostituito.
- **Windows**: il valore `Totum` (`REG_SZ`) in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, con il percorso dell'eseguibile sempre fra virgolette e senza argomenti, via `windows-sys`; distinto dal valore del daemon, `app.homun.totum.daemon`, e riconosciuto dal contenuto con la stessa politica.
- **Primo avvio**: `settings.json` resta allo schema 1 e guadagna `"onboarding": "pending" | "done"`, che vale `pending` quando manca o non si comprende; cambia soltanto con i comandi `onboarding_finish` e `show_welcome`, mai da `settings_set`. La finestra `welcome` (420×600, con decorazioni, non ridimensionabile, centrata) si apre all'avvio finché il primo avvio è in attesa; chiuderla non lo conclude. Il secondo passo comincia con ciò che si legge — permesso delle notifiche, agenti sul computer — e avvia il daemon se è fermo con il percorso di DA2; «Continue» applica l'avvio al login, poi collega gli agenti trovati uno dopo l'altro con il percorso di DA4b. Un agente che non si collega non blocca il primo avvio: la riga lo dice e rimanda ad Agents. Un'avvio al login rifiutato, invece, lascia il passo dov'è con il suo errore, perché la scelta è dell'utente: la cambi, o riprovi. Il terzo passo è il pairing di DA3 dentro la finestra: «Skip for now» e l'associazione riuscita concludono. Settings → General guadagna «Show the welcome again».

**Dipendenze.** `objc2-service-management` 0.3, solo su macOS, con le sole feature `SMAppService`, `objc2`, `objc2-foundation` e `std`: `objc2` 0.6.5 e `objc2-foundation` 0.3.2 sono già nel `Cargo.lock` dell'applicazione, mentre i valori predefiniti della crate attiverebbero anche `objc2-security`, `objc2-core-foundation` e `block2`, che `SMAppService` non usa e con queste feature non si compilano — `objc2-security` resta nel file del lock soltanto perché Cargo vi elenca ogni dipendenza possibile, ma non entra nel grafo che si costruisce. `windows-sys` 0.61.2, solo su Windows, con le feature `Win32_Foundation` e `Win32_System_Registry`: un sottoinsieme di quelle che il daemon già accende alla stessa versione. Su Linux nessuna: il file `.desktop` è testo.

**Alternative scartate.** `tauri-plugin-autostart` e la `auto-launch` su cui poggia: su macOS scrivono un Launch Agent o passano da AppleScript invece di `SMAppService`, quindi l'applicazione non comparirebbe fra gli elementi di accesso col proprio nome e non esisterebbe uno stato `requiresApproval` da leggere; su Linux `auto-launch` scrive `Exec` senza proteggere il percorso, che con uno spazio non parte. `smappservice-rs`: un binding di terzi sopra lo stesso `objc2`, una dipendenza in più per lo stesso runtime senza nulla che `objc2-service-management` non offra. Un Launch Agent anche per l'applicazione, con `open -a Totum`: lo stesso meccanismo che Apple sta sostituendo, e senza stato. Riscrivere nell'applicazione le primitive della libreria per il daemon: duplicazione di ciò che la CLI già possiede, e il daemon registrato in due modi. Le primitive `platform::VerifiedRoot` per il file `.desktop`: esigono una radice in modalità 0700, che `~/.config/autostart` — dell'ambiente desktop, di solito 0755 — non è né deve diventare.

**Conseguenze.** Su macOS il Launch Agent del daemon fa comparire la notifica «Background Items Added»: è atteso, e il passaggio del daemon a `SMAppService.agent` con il plist nel pacchetto firmato resta di DA7. Tre limiti sono dichiarati. Primo: su desktop `tauri-plugin-notification` non chiede alcun permesso — `request_permission` e `permission_state` rispondono sempre `granted`, come la sua documentazione dice —, quindi «Allow…» chiama il plugin senza far comparire una domanda, su macOS è il sistema a chiedere alla prima notifica come già in DA3 e lo stato «Turned off in System Settings» non è mai prodotto dal plugin; una domanda e una lettura vere su macOS chiedono `UNUserNotificationCenter` (`objc2-user-notifications`, già nel grafo) e restano una decisione del proprietario. Secondo: il valore `Totum` di Windows si scrive senza la verifica delle protezioni della chiave e degli antenati che la libreria fa per il valore del daemon, perché quelle primitive sono interne al crate; la chiave sta in `HKEY_CURRENT_USER`, che per impostazione predefinita ammette l'account, `SYSTEM` e gli amministratori, e la verifica può arrivare con l'installer di DA7. Terzo: una registrazione del daemon rimasta incompleta su systemd — l'unità senza il collegamento o il contrario — è letta dalla libreria come incompatibile, e l'applicazione la conta come mancante insieme a un oggetto estraneo: «Repair» rifà l'una e sull'altro resta l'errore con la diagnosi. Nel terzo passo il pairing non ha «Close», perché la finestra ha «Skip for now». Le prove non toccano mai il profilo reale: i flussi usano i `Layout` espliciti della libreria e file di prova su cartelle temporanee, su Windows una sottochiave isolata, e su macOS `SMAppService` non viene chiamato, perché la sola prova del servizio usa un eseguibile fuori da un pacchetto.

**Revisione.** Lo stato combinato e le categorie degli errori sono funzioni pure; i flussi con i file veri girano sui sistemi Unix e il file `.desktop` si prova anche dove non è di produzione, perché il suo codice è solo testo e `std`. Il collaudo con l'applicazione in pacchetto — riavvio del Mac, daemon e icona presenti all'accesso, l'interruttore che toglie entrambe le voci — è una verifica del proprietario.

## AD-056 — Adapter ACP generico e profilo Gemini CLI

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno, in attuazione. **Ambito:** `crates/totum-adapter-acp`, `Cargo.toml` e `Cargo.lock` della radice, `crates/totum-daemon/tests/dependency_perimeter.rs`, specifica [adapter-acp.md](adapter-acp.md).

**Contesto.** Fino a oggi ogni adapter parla il protocollo proprio di un agente: il plugin e il canale di Claude Code, `app-server` di ZCode. Molti altri agenti — Gemini CLI per primo, poi Qoder, Cursor, opencode, GitHub Copilot CLI, Cline, goose — espongono già un protocollo comune, l'**Agent Client Protocol** (ACP) v1 su stdio: sessioni, aggiornamenti, richieste di permesso e prompt. Un adapter per ciascuno avrebbe ripetuto la stessa traduzione in superficie C, e una crate per il protocollo avrebbe allargato il perimetro delle dipendenze per i soli tipi.

**Decisione.** Un solo crate, `totum-adapter-acp`, con una tabella chiusa di profili: oggi `gemini`, che aggiunge `--acp` agli argomenti dell'agente e determina prodotto (`gemini-cli`), superficie tecnica (`acp`) e runtime (`gemini-cli.acp`). L'adapter segue la forma di quello di ZCode — superficie C su stdin/stdout verso il daemon, agente come figlio su stdio, ambiente del figlio ridotto a `HOME`, `PATH` e `NO_COLOR=1` — e cambia soltanto il protocollo del figlio: JSON-RPC 2.0, una riga per messaggio, `"jsonrpc":"2.0"` su ogni messaggio in uscita. I tipi ACP sono scritti a mano con `serde` e leggono i soli campi che servono a decidere. Le capacità dichiarate seguono ciò che l'agente annuncia in `initialize`: senza `session/list` la discovery è vuota e `discoverSessions` è dichiarata assente, con il motivo portato dall'aggiornamento di salute del runtime; il collegamento passa da `session/resume`, altrimenti da `session/load` ignorando la storia replicata, altrimenti è rifiutato e la sessione dichiara le operazioni assenti con il motivo. «Approva» sceglie soltanto `allow_once` e «rifiuta» soltanto `reject_once`, mai le varianti che ricordano la scelta; chi approva deve capire cosa approva, come con gli adapter di ZCode e Claude Code, quindi la descrizione è il titolo neutro della categoria dello strumento, poi `: ` e il `toolCall.title` dell'agente neutralizzato — caratteri ingannevoli, di controllo e bidirezionali rimossi, spazi compressi —, il tutto troncato a 256 caratteri, oppure il solo titolo neutro se `title` manca o è vuoto; il `title` è l'unico testo dell'agente che arriva a Totum, mentre `rawInput`, `content` e `locations` non vengono letti; l'impronta è SHA-256 dei campi canonici del `toolCall`. L'adapter non invia mai `authenticate` e risponde `-32601` alle richieste `fs/*` e `terminal/*`. Una discovery che l'agente non serve entro il budget dell'hub è risposta con l'elenco precedente — o vuota — e annunciata con un `discoveryHint` quando l'elenco nuovo è pronto.

**Dipendenze.** Nessuna nuova: `serde`, `serde_json`, `sha2` e `totum-contract` per percorso, tutte già ammesse. Il test del perimetro ammette il crate con questi quattro archi.

**Alternative scartate.** Un adapter per agente: la stessa traduzione ripetuta per ciascun protocollo, con una prova dal vivo e un passaggio di rilascio in più per ognuno. La crate `agent-client-protocol` di riferimento per i tipi: avrebbe aggiunto `derive_more`, `serde_with` e `schemars` al perimetro, per tipi che l'adapter usa in minima parte. Gli hook di Gemini CLI come primo percorso: osservano soltanto le sessioni avviate a mano nel terminale, non collegano l'agente e non portano decisioni; sono oggetto di un incremento successivo, che presuppone questo.

**Conseguenze.** Gemini CLI oggi annuncia `loadSession` ma né `session/list` né `session/resume`: con il profilo `gemini` la discovery è vuota finché l'agente non li aggiunge, e Totum lo dichiara invece di mostrare sessioni che non può vedere. L'esito di `reply` è sempre `outcomeUnknown`, perché ACP non ha una ricevuta d'accettazione di un prompt: la richiesta si chiude `applied` al primo aggiornamento del turno oppure alla risposta del prompt, come prevede il ciclo delle richieste dell'hub. `stop` riesce soltanto se `session/prompt` risponde `cancelled` entro il budget dell'operazione; una sessione collegata e ferma passa a `input` come dopo `end_turn`, perché in ACP attende un prompt. Il finto `totum-acp-fake-agent` vive nello stesso pacchetto come binario di prova e non viene mai avviato dal daemon. L'abilitazione nel daemon (`administration/adapters.rs`, `adapters.json`, CLI e applicazione desktop), gli hook e gli altri profili restano passi successivi da autorizzare.

## AD-057 — Hook di Gemini CLI per le sessioni del terminale

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno, in attuazione. **Ambito:** `crates/totum-adapter-acp`, specifica [adapter-acp-gemini-hooks.md](adapter-acp-gemini-hooks.md).

**Contesto.** L'adapter ACP (AD-056) governa soltanto le sessioni che passano da `gemini --acp`. Quelle avviate a mano nel terminale — il modo quotidiano di usare Gemini CLI — restano invisibili: ACP non offre alcun modo di osservare un processo estraneo, e Gemini CLI oggi non annuncia nemmeno `session/list`. Gli hook di Gemini CLI danno invece esattamente i segnali che servono a sapere **se una sessione lavora, se chiede un'autorizzazione, se aspetta una risposta e se ha finito**: inizio e fine della sessione, inizio del turno, richiesta di autorizzazione, fine del turno.

**Decisione.** Lo schema è quello del plugin di Claude Code (ADR-025 del monorepo), senza le connessioni tenute aperte per le decisioni: ogni segnale è asincrono. Un piccolo eseguibile, `totum-gemini-hook`, è invocato dall'estensione di Totum con `--socket <percorso>` e il payload dell'evento su stdin; inoltra all'adapter soltanto `event`, `sessionId`, `cwd`, il PID del processo `gemini` e il solo dettaglio dell'evento (`notification_type` di `Notification`, `source` di `SessionStart`, `reason` di `SessionEnd`) in una cornice con campi in allowlist, e in ogni caso — anche con Totum assente, socket rifiutato o payload non valido — esce con 0 e risponde `{}`: un guasto di Totum non può bloccare Gemini né decidere per lui. Nessun contenuto attraversa mai il socket: né `prompt`, né `prompt_response`, né input e output degli strumenti, né messaggi e dettagli, né il percorso del transcript, né `tool_name`. L'adapter apre il socket con l'argomento facoltativo `--hook-socket`, con le stesse protezioni dell'adapter di Claude Code — directory dell'account a 0700, socket 0600, sostituzione del solo socket, peer dello stesso account, cornici non valide scartate senza chiudere l'adapter — e dichiara le sessioni osservate in modalità `observed` con la sola `readStatus`: `SessionStart` dichiara la sessione in stato `unknown`, `BeforeAgent`, `BeforeTool` e `AfterTool` sono `working`, `Notification` con `ToolPermission` è `approval` senza alcuna richiesta decidibile, `AfterAgent` è `input`, `SessionEnd` toglie la sessione dalla discovery; un controllo periodico sulla vita del PID toglie anche quella di un processo terminato senza `SessionEnd`. I segnali il cui PID è quello del figlio `gemini --acp` dell'adapter si ignorano, perché quella sessione è già governata da ACP. Con `--hook-socket` l'osservazione del terminale **non dipende dall'agente ACP**: se il figlio non parte, non completa l'handshake o termina, l'adapter non esce e resta sulla superficie C con il runtime `degraded` e il motivo nel messaggio di salute, dichiara le sole capacità che non dipendono dall'agente (`discoverSessions` e `readStatus`) e le sole sessioni osservate, e le sessioni ACP non sono disponibili; senza `--hook-socket` un agente che non parte resta un errore operativo con uscita 1. Una sessione osservata non si collega mai all'agente, anche se compare in `session/list`: è un solo descrittore, con le operazioni dichiarate assenti. `extension::compose` scrive la cartella dell'estensione — `gemini-extension.json` e `hooks/hooks.json` con un hook per ciascuno dei sette eventi, percorsi quotati per la shell, file 0600 e cartelle 0700 — che il passo dell'installazione collega con `gemini extensions link`. Le decisioni da remoto sulle sessioni del terminale restano fuori perimetro: l'approvazione resta nel terminale e Totum ne mostra lo stato. Le parti sono di macOS e Linux: su Windows i moduli non compaiono e il crate continua a compilare.

**Dipendenze.** Nessuna nuova: `serde`, `serde_json`, `sha2` e `totum-contract` per percorso, tutte già ammesse con AD-056. Il codice `unsafe` — quattro chiamate di libreria C: `getpeereid` o `SO_PEERCRED`, `geteuid`, `getppid`, `kill(pid, 0)` — sta soltanto nel modulo `native`; il resto del crate mantiene `deny(unsafe_code)`.

**Alternative scartate.** Decisioni da remoto tramite `BeforeTool`: l'evento conosce allow e deny, ma non l'attesa della conferma dell'utente — la domanda compare con `Notification` (`ToolPermission`), che è sola osservazione —, quindi una decisione di Totum si sovrapporrebbe al dialogo del terminale senza una richiesta che chi approva possa leggere, e con il rischio di decidere due volte la stessa azione. Lettura dei file di sessione di Gemini: il transcript e i file `session-*.json` sono un formato interno, non versionato né documentato, contengono per intero il contenuto delle conversazioni — proprio ciò che Totum non deve leggere — e direbbero lo stato soltanto interrogando il disco, senza alcun evento.

**Conseguenze.** Totum vede le sessioni del terminale soltanto come stato, senza contenuto e senza operazioni: `reply`, `stop`, `decideApproval`, `receiveApproval` e `receiveInput` sono dichiarate assenti con motivo `sessionNotPrepared`, e le operazioni che l'hub mandasse per una sessione osservata sono rifiutate. L'osservazione richiede che l'estensione sia collegata **e che gli hook siano accesi**, e di questo si deve occupare il passo dell'installazione, dalla CLI o dall'applicazione desktop: in Gemini CLI fra la v0.15 e la v0.20 gli hook sono spenti per predefinito e girano soltanto con `tools.enableHooks: true` nelle impostazioni, dalla v0.24 l'impostazione è accesa per predefinito e dalla v0.28 non esiste più — valgono il consenso chiesto al collegamento e `hooksConfig` —, quindi il controllo va ripetuto sulla versione installata. Il PID è quello del processo `gemini` della sessione: su macOS è il padre dell'hook, perché la `sh` sostituisce se stessa con un comando semplice; su Linux non lo è, perché Debian e Ubuntu applicano a `dash` una correzione che disattiva quella sostituzione, e l'hook risale da `/proc` la catena delle shell a cui è stato affidato un comando fino al primo antenato che non lo sia. Una versione futura di Gemini CLI che cambiasse il modo di eseguire i comandi andrebbe verificata con la prova dal vivo, ignorata in CI e eseguita a mano dal proprietario. Con più strumenti in parallelo lo stato può tornare `working` mentre un'autorizzazione è ancora aperta. L'hub rifà la discovery ogni 30 secondi: perché una sessione del terminale compaia e sparisca subito, l'adapter manda un `discoveryHint` quando un segnale cambia l'elenco che la discovery dichiara. Il peer di un altro account sul socket non è provato in CI e resta alle prove TB-08.

**Revisione.** Dalla revisione dell'incremento, tre correzioni. Un agente ACP che non parte, non completa l'handshake o termina non ferma più l'adapter quando `--hook-socket` è presente: prima usciva con 1 e l'osservazione del terminale dipendeva da lui; ora il runtime è `degraded` con il motivo nella salute, le sessioni ACP non sono disponibili e restano dichiarate le sole sessioni osservate. L'impostazione `tools.enableHooks` è registrata con le versioni di Gemini CLI in cui vale, perché dalla v0.28 non esiste più e il passo dell'installazione non può presumerla. La descrizione di una richiesta di permesso, oltre i 256 caratteri del contratto, tiene i primi 190, `…` e gli ultimi 65 come l'adapter di Claude Code, così la fine di un comando lungo resta leggibile: è una precisazione di AD-056, che la dice soltanto «troncata a 256 caratteri».

Il 19 dicembre 2026, dalla CI di N2 su Ubuntu, una quarta correzione: il `pid` della cornice. Due prove che dichiarano una seconda sessione osservata subito dopo la fine della prima fallivano con la sessione appena dichiarata già assente dalla discovery. La causa non era una corsa delle prove ma l'ipotesi «la `sh` di macOS e di Linux sostituisce se stessa con un comando semplice»: Debian e Ubuntu applicano a `dash` una correzione del 2011 che la disattiva, quindi il padre dell'hook è una shell che esce appena l'hook è finito, il `pid` era di un processo già terminato e il controllo periodico toglieva ogni sessione osservata entro due secondi dall'ultimo segnale — in produzione, su quei sistemi, tutte; nelle prove, soltanto quelle che il controllo trovava ancora osservate, come la seconda sessione dichiarata subito dopo la fine della prima. Con lo stesso `pid` inoltre gli hook del figlio `gemini --acp` non sarebbero stati riconosciuti. Su Linux l'hook risale ora da `/proc` la catena degli antenati e nomina il primo che non sia una shell a cui è stato affidato un comando con `-c`; la lettura avviene mentre l'hook è in esecuzione e quella shell lo attende. Nessun codice `unsafe` nuovo: `cmdline` e `status` sono file. Sugli altri sistemi resta il padre dell'hook. Le prove nuove sono due unitarie in `native` e due di integrazione in `tests/gemini_hooks.rs` — la sessione osservata dalla shell resta dichiarata oltre il controllo periodico; su Linux una shell che attende la fine dell'hook non diventa il processo della sessione — più l'adeguamento di quella che confrontava il `pid` della cornice col padre.

## AD-058 — Log del daemon residente (D16)

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario lo stesso giorno con la specifica [d16-log.md](d16-log.md), in attuazione. **Ambito:** `crates/totum-contract/src/surface_a.rs`, `envelope.rs`, `message.rs`, `limits.rs`, `crates/totum-daemon/src/diagnostics/events.rs`, `diagnostics.rs`, `startup.rs`, `main.rs`, `resident.rs`, `shutdown.rs`, `admin/`, `pairing/endpoint.rs`, `administration/mod.rs`, `channel/mod.rs`, `adapter_host.rs`, `lifecycle.rs`, `hub.rs`, `crates/totum-cli/src/main.rs`, [admin.md](admin.md), [cli.md](cli.md), [d10-diagnostics.md](d10-diagnostics.md).

**Contesto.** D10 ha i log strutturati e redatti come libreria, ma il binario residente non li apre: dopo un problema non resta traccia di avvio, arresti, adapter persi o modifiche amministrative, e l'applicazione desktop non ha la tabella del log né l'«Last unexpected stop» della bozza.

**Decisione.**

- **Un solo proprietario.** `diagnostics::events::LogService::start` apre `Diagnostics` in `startup::open`, subito dopo il lock e prima del journal, e affida l'oggetto a un thread dedicato (`totum-log`); i componenti ricevono un `EventLog`, un canale verso quel thread. Nessuna scrittura avviene nel thread di chi produce l'evento, quindi mai sotto il lock di un altro componente. Una scrittura che fallisce non ferma il daemon: è contata, riportata una sola volta su standard error e i record seguenti si tentano di nuovo. Un'apertura che fallisce non è un errore di avvio: il daemon gira senza log, lo dichiara prima della prontezza e `statusReport` porta `log` = `unavailable`.
- **Ordine deterministico.** `daemon.started` è il primo record di ogni esecuzione e significa «prontezza raggiunta»: il binario lo scrive — insieme a `channel.listening`, se il canale è aperto — prima della riga di prontezza e attende che il thread del log lo abbia scritto; il thread dell'hub resta dietro un cancello (`Resident::started`) fino a quel momento, così gli eventi della supervisione non lo precedono mai. `daemon.stopped` è scritto dalla sequenza di arresto come ultimo record, prima di rilasciare lo stato e il lock. `daemon.stop_requested` è scritto da un osservatore della prima richiesta in `Shutdown::observe`, prima che i thread svegliati dall'arresto producano eventi.
- **Arresto inatteso.** All'apertura, l'ultimo record del daemon che non sia `daemon.stopped` produce `daemon.unclean_stop` (livello `warn`), scritto prima di qualunque altro record. I codici che anche un processo non residente scrive a daemon fermo — `admin.changed`, `controller.revoked` — sono saltati nella ricerca, perché seguono uno stop o una caduta e non dicono come l'esecuzione si è conclusa: una modifica dalla CLI dopo uno stop ordinato non diventa un arresto inatteso.
- **Codici.** Quelli della tabella di D16, con livello e identificativi fissi: `daemon.*`, `journal.write_failed`, `channel.*`, `adapter.*` (il nome della tabella chiusa), `controller.*` (l'identificativo opaco del registro, mai il nome), `pairing.*` e `admin.changed`. `adapter.started` è scritto soltanto se il processo dell'adapter è partito: un programma assente lascia solo `adapter.backoff`. `adapter.exited` segue `adapter.backoff` a ogni perdita. `controller.revoked` è scritto una sola volta, dove la revoca è applicata — il thread dell'hub per la revoca dal vivo, la CLI a daemon fermo —; la connessione che si chiude per una revoca scrive `controller.disconnected`. Una finestra di pairing che si chiude senza conferma per qualunque motivo, compreso un guasto interno, è `pairing.declined`. `daemon.fatal` è l'ultimo record di un'uscita per errore dopo la prontezza; `channel.bind_failed` precede l'uscita di un avvio senza listener. L'uscita per scadenza dell'arresto e il secondo segnale non scrivono nulla: uccidono il processo, e l'avvio seguente legge `daemon.unclean_stop`.
- **Modifiche amministrative.** `admin.changed` è scritto dalla libreria che applica la modifica a daemon fermo (`Administration` e `channel::save`), così la CLI e l'applicazione desktop lasciano la stessa traccia senza conoscere il log; è best-effort: la modifica è già scritta e pubblicata, e un log che non si apre o non si scrive è soltanto segnalato su standard error. Nel residente, dove lo slot del log è occupato, la revoca passa dal thread dell'hub come sopra.
- **Superficie A.** `readLog { limit?, minLevel? }` → `logRecords { records, truncated }`; `limit` da 1 a 500 (predefinito 200), `minLevel` `info` | `warn` | `error` applicato prima del limite; `logError` con il solo codice `logUnavailable` quando il log non è disponibile o leggibile. Lo `statusReport` porta il campo facoltativo `log` (`available` o `unavailable`). Le risposte richiedono la correlazione; i tre messaggi e le voci dei record rifiutano i campi sconosciuti. La lettura non passa dal thread del log e non occupa slot: legge i file dalla radice, e una lettura concorrente tollera una rotazione in corso e non vede mai una riga parziale. Se l'elenco supera il limite di un messaggio, perde i record più vecchi e `truncated` lo dichiara. La versione della superficie resta 1.0.
- **Lettura a daemon fermo.** `diagnostics::events::read_stopped` apre `Diagnostics` sotto il lock esclusivo della radice dell'account, legge e chiude; senza radice di stato non crea nulla e restituisce un elenco vuoto.
- **CLI.** `totum log [--limit <n>] [--level info|warn|error] [--json]`: con il daemon in esecuzione passa da `readLog`, altrimenti legge sotto lock. Uscita 0, 1 se il log non è disponibile o leggibile, 2 per uso non valido. `totum doctor` non cambia.
- **Nessuna dipendenza nuova**, toolchain e `Cargo.lock` invariati; nessun campo nuovo in `diagnostics::Record`.

**Alternative scartate.** Scrivere dal thread dell'hub con uno `Mutex` condiviso: una scrittura lenta terrebbe il lock sotto componenti che non c'entrano, e dopo un hub bloccato il daemon vivrebbe senza log. Il thread dell'hub come unico scrittore: dopo una scrittura fallita del journal termina, mentre `controller.disconnected`, `daemon.stop_requested` e `daemon.stopped` devono ancora essere scritti. Aggiungere conteggi, porte o motivi in testo ai record: violerebbero AD-021 e la specifica, e le informazioni stanno nel codice e negli identificativi. Un fuso orario locale nel testo della CLI: richiederebbe una libreria o primitive di sistema fuori perimetro; l'ora è in UTC e `--json` porta il tempo esatto.

**Conseguenze.** Nel log ogni esecuzione è delimitata da `daemon.started` e `daemon.stopped`; `daemon.unclean_stop` con l'eventuale `daemon.fatal`, `journal.write_failed` o `channel.bind_failed` che lo precede è ciò che l'applicazione mostra come «Last unexpected stop». Il log cresce a ogni avvio, quindi le prove che confrontano lo stato fra due esecuzioni escludono `daemon.log`; un oggetto estraneo al posto di `daemon.log` non impedisce al daemon di partire e le prove lo coprono sul processo vero. Le prove sono 10 di contratto in `crates/totum-contract/tests/d16_acceptance.rs` (fixture, nomi wire, correlazione, campi sconosciuti compreso ogni campo di contenuto in un record, limiti, codici e identificativi, stato del log), 4 unitarie in `diagnostics::events` (codici della tabella validi per `LogCode`, rilevamento dell'arresto inatteso con e senza record scritti a daemon fermo, scrittura fallita che non propaga, servizio che scrive in ordine, chiude con l'ultimo record e rifiuta l'apertura su un oggetto estraneo) e una in `shutdown` (l'osservatore), 6 di processo in `crates/totum-daemon/tests/d16_log.rs` (avvio e arresto ordinato, `SIGKILL` seguito da `daemon.unclean_stop`, eventi degli adapter con `limit` e `minLevel`, log non disponibile, valori sentinella con controller, revoca e finestra di pairing, eventi della finestra) e 5 in `crates/totum-cli/tests/d16_log.rs` (usi non validi, prima esecuzione, daemon acceso e spento, modifiche a daemon fermo, log non disponibile).

**Revisione.** Il campo `log` dello `statusReport` è additivo sul filo ma è un campo nuovo di `StatusReport`: l'applicazione desktop in `apps/desktop`, che costruisce il rapporto come letterale nelle sue prove, va aggiornata con `log: None` (DA6). Una riga che dichiari su standard error l'arresto inatteso precedente non è stata aggiunta: la specifica non la richiede e le prove dell'arresto ordinato confrontano le righe di standard error.

## AD-059 — Avvio di una sessione dal controller

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario il 18 dicembre 2026, in attuazione. **Ambito:** `crates/totum-contract` (superfici B e C), `authz`, `command_dispatch`, `registry`, `hub`, `adapter_host`, `controller` e `channel` di `totum-daemon`, `administration` e `controller_registry`, adapter di riferimento e `totum-adapter-acp`, CLI `totum`, applicazione desktop in `apps/desktop/`, specifica [new-session.md](new-session.md).

**Contesto.** Il proprietario vuole avviare dal telefono una nuova sessione di un agente collegato a Totum, in una cartella di progetto e con un primo prompt, e poi vederne soltanto lo stato. La superficie C non ha l'operazione — `startTask` è riconosciuta ma dichiarata assente da tutti gli adapter — e la superficie B non ha il comando: oggi un telefono decide e risponde su sessioni nate altrove, non le fa nascere. L'aggiunta tocca il confine di fiducia più delicato del prodotto, perché un prompt scritto dal telefono arriva a un agente che lavora su una cartella del computer.

**Alternative valutate.**

- **Un percorso inviato dal telefono e verificato dall'hub.** Sarebbe la forma più diretta, ma costringerebbe l'hub a decidere ogni volta quale cartella è sicura, con le ambiguità dei percorsi — collegamenti, maiuscole, componenti `..` — risolte da una regola scritta nell'hub. Rifiutata: il telefono sceglie un identificativo e il percorso lo risolve l'hub dall'elenco locale.
- **`startSession` come variante di `CommandBody`.** `CommandSubmit` pretende una sessione che all'avvio non esiste; renderla facoltativa indebolirebbe le tre decisioni di oggi. Rifiutata: un tipo proprio, che riusa ricevute, consultazione, idempotenza e journal dei comandi.
- **Riusare `operation` con `sessionId` facoltativo.** Stesso difetto sulla superficie C, e un esito senza un posto per il descrittore della sessione nata. Rifiutata: `sessionStart` e `sessionStartResult`, con accettazione e rifiuto quelli di oggi.
- **Attendere l'esito sul thread dell'hub.** Un agente che impiega decine di secondi a creare una sessione bloccherebbe l'hub, gli stream e le decisioni di ogni altro controller. Rifiutata: accettazione sincrona entro i due secondi di sempre, esito asincrono letto da `pump`.
- **L'identità di progetto ricavata dall'adapter.** Lo stesso `projectId` cambierebbe con l'agente e i grant `project:<id>` non coprirebbero la sessione appena nata. Rifiutata: la sessione nata da un avvio porta l'identificativo dell'elenco, indipendente dall'agente.

**Decisione.** La superficie B guadagna `startSession { commandId, productId, projectId, prompt, confirmed, expiresAtUnixMs? }` e `listProjects`/`projectList`; `commandReceipt` porta il `sessionId` facoltativo della sessione nata. La superficie C guadagna `sessionStart { operationId, projectId, cwd, prompt, expiresAtUnixMs? }` e `sessionStartResult { operationId, outcome, session? }`, con `operationAccepted` e `operationRejected` riusati; `cwd` è il solo percorso della superficie C e viaggia soltanto dall'hub all'adapter. Un avvio è sempre di classe `high` con conferma esplicita, richiede l'azione `startSession` nel nuovo campo `actions` dei grant e la copertura `hub` oppure `project:<projectId>`; `controllers.json` passa allo schema 4. `projects.json` (schema 1) è l'elenco locale delle cartelle consentite, con un `projectId` deterministico ricavato dal percorso canonico, scritto a daemon fermo e letto dal thread dell'hub all'avvio; l'adapter verifica che `cwd` stia sotto la propria radice osservata. Il catalogo apprende la sessione dal descrittore del risultato (`RegistryEvent::SessionDeclared`) e il comando si chiude con `CommandEvent::StartResolved`; un avvio in corso alla perdita dell'adapter, o consegnato e non concluso al riavvio, è `outcomeUnknown`, senza inventare esiti. Nel journal del comando va il digest del prompt, non il testo. `startTask` passa da assente a presente come capacità del runtime dell'adapter ACP, che implementa l'operazione con `session/new` e `session/prompt`; ZCode attende la verifica dal vivo di `session/create`, Claude Code resta fuori perimetro. Le versioni dei contratti restano `1.0` e i tipi nuovi della superficie B viaggiano soltanto su richiesta del client.

**Conseguenze.** Un telefono associato può far nascere una sessione invece di limitarsi a governarne una esistente, e l'hub resta l'unico a conoscere i percorsi: il telefono vede identificativi ed etichette. L'identità di progetto resta doppia per la stessa cartella — l'elenco per le sessioni nate da Totum, l'adapter per quelle del terminale — finché un incremento dedicato non la unifica. I grant fissi di `local-test` non cambiano e dalla CLI locale non si avvia nulla. Riavviare il daemon per aggiungere un progetto interrompe le sessioni avviate dal telefono, finché l'elenco non si gestisce a daemon acceso. Il frame `welcome` porta `actions` per i soli controller che hanno l'azione: il client dell'applicazione mobile deve tollerarlo. Nessuna dipendenza nuova.

**Attuazione.** Il primo passo, N1 — Contratto, è attuato il 18 dicembre 2026 in `crates/totum-contract`: sulla superficie B `startSession`, `listProjects` e `projectList`, sulla superficie C `sessionStart` e `sessionStartResult`, il `sessionId` facoltativo della ricevuta — presente soltanto negli stati `succeeded`, `failed` e `outcomeUnknown` — e `ControllerAction`, con il nome wire `startSession`. Le versioni restano `1.0` sulle tre superfici, `KNOWN_CAPABILITIES` non cambia, nessuna dipendenza nuova e `Cargo.lock` invariato; degli altri crate si adeguano soltanto i cinque letterali di `CommandReceipt` del daemon. Il contratto fissa il formato, non le decisioni dell'hub: concedere l'azione, risolvere un progetto in un percorso, applicare l'esito al catalogo e spedire un `sessionStart` sono N2–N4, e un adapter che oggi ne ricecesse uno lo tratta come un messaggio inatteso dell'hub, come già qualunque altro. Due scelte di forma, invisibili sul filo: «assoluto» per `cwd` segue la forma di Unix oppure di Windows con la stessa regola su ogni piattaforma, come il percorso del binario di D3 P9, così le fixture valgono sui tre sistemi e la verifica che conta — `cwd` sotto la radice osservata — resta quella dell'adapter; il descrittore di `sessionStartResult` è dietro un puntatore, perché ogni messaggio dell'adapter contiene un corpo e senza crescerebbe di altrettanto. Le prove sono 11 in `crates/totum-contract/tests/n1_acceptance.rs` (andata e ritorno dei cinque tipi e tipo sconosciuto sulle altre superfici, `correlationId` obbligatorio in `projectList` e vietato altrove, campi obbligatori e facoltativi, regola del prompt, `cwd`, elenco ordinato e limitato, `session` obbligatoria con `started`, `sessionId` solo nelle ricevute finali, nessun percorso verso il controller, versione `1.0`) e 12 in `n1_wire.rs` (valori tipizzati, superficie e correlazione per tipo, esclusione dai documenti dello stream, envelope che non rinomina un corpo, omissione dei campi facoltativi, rifiuti simmetrici in codifica, nome wire di `ControllerAction`, `startTask` invariato, consultazione con la sessione, esiti chiusi, assenza di panici sui documenti troncati o alterati), con nove fixture nuove.

Il secondo passo, N2 — Amministrazione, è attuato lo stesso giorno. `projects.json` schema 1 vive in `administration::projects`: `projectId` è `prj.` più i primi 8 byte di `SHA-256` del percorso canonico — risolto dal file system, cartella esistente, su Windows senza il prefisso verbatim —, `label` facoltativa con la regola del contratto e al più 64 voci in ordine di identificativo; il documento si legge entro 2 MiB, con rigore e senza riparazioni. `Administration::add_project` richiede `--confirm` — è un ampliamento —, `remove_project` no, entrambi a daemon fermo e sotto lock, pubblicano `projectChanged { project, change }` con destinazione il progetto e scrivono `admin.changed` col solo identificativo; `totum projects [list|add|remove]` è la CLI e il residente legge l'elenco all'avvio, prima dell'hub: un documento inutilizzabile o di schema futuro ferma l'avvio con codice 1 nominando il file. `controllers.json` passa allo schema 4: `grants.actions` è facoltativo, scritto soltanto quando non è vuoto, gli schemi 2 e 3 si leggono con l'insieme vuoto e sono riscritti in schema 4 all'avvio sotto lock e alla prima modifica, e un documento 2 o 3 che portasse `actions` è un rifiuto. `ControllerGrants::contains` conta anche le azioni, quindi `totum controllers grants --actions startSession` è un ampliamento che richiede `--confirm`, mentre omettere `--actions` toglie l'azione senza conferma; `controllerList` e il frame `welcome` portano `actions` soltanto quando non è vuoto; i grant fissi di `local-test` non cambiano. Le prove sono 9 in `crates/totum-daemon/tests/n2_projects.rs`, 7 in `crates/totum-cli/tests/n2_commands.rs`, 5 di complemento in `crates/totum-contract/tests/n2_wire.rs` e 13 unitarie; dell'applicazione desktop cambiano soltanto due letterali di prova. Nessuna dipendenza nuova, `Cargo.lock` e test del perimetro invariati. Il 19 dicembre 2026 la CI su Windows ha mostrato che le sei prove unitarie di `administration::projects` costruivano i percorsi come testo Unix, che là `Path` non riconosce come assoluti: ora prendono i percorsi dalla piattaforma corrente, senza cambiare asserzioni, e una settima prova, sola di Windows, fissa le forme canoniche di lì. Da N3 in avanti restano da attuare.

**Revisione.** Con la prova dal vivo di `session/create` di ZCode, con la decisione separata su Claude Code, con l'unificazione dell'identità di progetto e con la gestione dell'elenco a daemon acceso.

## AD-060 — Finestra di salvataggio e appunti dell'applicazione desktop (DA6)

**Data:** 18 dicembre 2026. **Stato:** in attuazione con DA6, in attesa della revisione della PR e del merge del proprietario. **Ambito:** `apps/desktop/src-tauri/Cargo.toml` e `Cargo.lock` dell'applicazione, specifica [desktop.md](desktop.md). Nessuna modifica in `crates/`, `Cargo.lock` della radice e toolchain invariati.

**Contesto.** DA6 porta Diagnostics e la disinstallazione nell'applicazione desktop. «Export report…» salva un file nel percorso che l'utente sceglie con la finestra di salvataggio di sistema, e «Copy summary» porta negli appunti un riassunto in testo semplice. Nel codice dell'applicazione non c'era un modo di fare né l'uno né l'altro: le finestre dell'applicazione sono solo le quattro dichiarate, la webview ha il solo `core:default`, e l'applicazione non dipende dal `totum` della CLI.

**Decisione.** Due plugin ufficiali di Tauri, della stessa serie 2 degli altri (`notification`, `positioner`, `single-instance`): `tauri-plugin-dialog` 2 per la finestra di salvataggio e `tauri-plugin-clipboard-manager` 2 per gli appunti. Li usa il **processo Rust** dai comandi `export_report` e `copy_text`: la webview non ottiene il permesso di nessuno dei due, la capability resta `core:default` e nessun pacchetto JavaScript si aggiunge. La finestra di salvataggio si apre da un thread di lavoro — l'API bloccante non va chiamata sul thread dell'interfaccia — con la finestra Connections come padre; il file lo scrive il processo con `std::fs`, senza `tauri-plugin-fs`. Il riassunto lo compone la webview nella lingua dell'interfaccia — lì vivono i file di lingua — dagli stessi dati tipizzati del report, e il processo si limita a copiare il testo.

**Alternative scartate.** `tauri-plugin-fs` per scrivere il report: il percorso lo sceglie l'utente, non serve alcun ambito e `std::fs` basta. Gli stessi plugin dalla webview, con i pacchetti `@tauri-apps/plugin-dialog` e `@tauri-apps/plugin-clipboard-manager`: avrebbero aggiunto due permessi alla capability e due dipendenze JavaScript per due chiamate che il processo fa altrettanto bene. Comporre il riassunto nel processo Rust: avrebbe portato nel processo una trentina di testi delle due lingue, per un testo che la webview già sa comporre. Un selettore di file proprio: fuori perimetro e senza accesso alle finestre di sistema.

**Conseguenze.** Entrano nell'albero dell'applicazione `rfd` 0.18 e `arboard` 3.7, con il loro albero: `arboard` su Linux parla con X11 o Wayland e `rfd` con GTK 3, che l'applicazione già esige per la webview; nessuna prova apre una finestra di salvataggio né tocca gli appunti, quindi la CI senza schermo non ne ha bisogno. AD-057 è riservato agli hook di Gemini CLI per le sessioni del terminale, in lavorazione su un altro ramo, come già la numerazione di AD-058 ha lasciato intendere.

## AD-061 — Pacchetti dell'applicazione desktop (DA7a)

**Data:** 18 dicembre 2026. **Stato:** autorizzata dal proprietario il 18 dicembre 2026 con la specifica di DA7, in attuazione. **Ambito:** `apps/desktop/scripts/` (`stage-sidecars.mjs`, `package.mjs`, `check-versions.mjs`, `check-package.mjs`, la logica in `scripts/lib/` e le prove `scripts/*.test.mjs`), `apps/desktop/src-tauri/tauri.package.conf.json`, `apps/desktop/package.json`, `.github/workflows/ci.yml`, specifica [desktop.md](desktop.md). Nessuna modifica in `crates/` e `Cargo.lock` della radice invariato.

**Contesto.** DA2 e DA4b cercano il daemon e gli adapter accanto all'eseguibile dell'applicazione, ma finora soltanto le variabili di sviluppo `TOTUM_DAEMON_BIN` e `TOTUM_ADAPTERS_DIR` li indicavano: l'applicazione non aveva un pacchetto, e il primo avvio di DA5 non si poteva provare con l'applicazione installata. `externalBin` nella configurazione di base avrebbe preteso i binari compilati anche per `tauri dev`, `cargo clippy` e `cargo test` del job `desktop`, perché il build script di Tauri copia i sidecar a ogni compilazione e fallisce se uno manca.

**Decisione.**

- **I cinque sidecar come `externalBin` di un overlay.** `totum-daemon`, `totum`, `totum-adapter-claude-code`, `totum-claude-hook` e `totum-adapter-zcode` entrano nel pacchetto come `externalBin` di `apps/desktop/src-tauri/tauri.package.conf.json`, che `pnpm package` fonde con `--config`: la configurazione di base non lo vede e i controlli del job `desktop` restano senza binari. L'overlay fissa anche i pacchetti — `app` e `dmg` su macOS, `deb` e `appimage` su Linux, `nsis` su Windows — togliendo `rpm` e `pacman`. Non entrano `totum-reference-adapter`, `totum-adapter-acp`, `totum-claude` e `totum-claude-channel`: ciascuno nel passo che lo usa. In tutti i pacchetti i sidecar stanno accanto all'eseguibile dell'applicazione, dove DA2 e DA4b già li cercano, senza modifiche al processo Rust.
- **Lo staging.** `scripts/stage-sidecars.mjs` costruisce i cinque binari nel workspace della radice con `cargo build --release --locked` (o nella modalità di debug, con `--debug`) e li copia in `src-tauri/binaries/<nome>-<target>`, con `.exe` sui target Windows, nella forma che Tauri cerca; la cartella non entra in Git e lo staging toglie, prima, i soli file dei cinque binari preparati in precedenza. Con `--target universal-apple-darwin` costruisce per `aarch64-apple-darwin` e per `x86_64-apple-darwin` e unisce ogni binario con `lipo -create`: produce tre file per sidecar, perché il build script di Tauri cerca il file del target di ciascuna delle due compilazioni e il bundler copia `<nome>-universal-apple-darwin` senza unirlo. Un target che rustc non conosce o che rustup non ha installato è detto prima di compilare.
- **`pnpm package`.** `scripts/package.mjs` esegue lo staging e poi `tauri build` con l'overlay e i pacchetti del sistema. Senza `--target`, su macOS il pacchetto è universale — un solo DMG per Apple Silicon e Intel —, su Linux e su Windows è per il target della macchina; `--target` sceglie un solo target, `--debug` i binari e i pacchetti di debug, e tutto ciò che segue `--` va a `tauri build`. La CLI di Tauri si invoca dal suo punto d'ingresso in `node_modules`, senza dipendere dalla shell.
- **Quattro versioni, un controllo.** Il `[workspace.package]` del `Cargo.toml` della radice, il `Cargo.toml` dell'applicazione, `version` di `tauri.conf.json` e `version` di `package.json` devono coincidere. `check-versions.mjs` le legge — per i due `Cargo.toml` con il minimo di TOML che serve, che rifiuta una versione ereditata o scritta in un altro modo —, le confronta, con `--tag` verifica che un tag sia `v` più la versione e con `--print` dà la versione alla CI. Il job `desktop` lo esegue.
- **I controlli sui pacchetti.** `check-package.mjs` applica la regola dei sei eseguibili — l'applicazione `totum-desktop` e i cinque sidecar, file regolari eseguibili — a ogni pacchetto: il `.deb` li vuole in `usr/bin` e nessun altro file fuori dal file `.desktop` e dalle icone del bundler, col nome `Totum_<v>_amd64.deb`, e legge da `control` il pacchetto `totum`, la versione e l'architettura; l'AppImage, estratta con `--appimage-extract`, li vuole in `usr/bin` e nient'altro lì; `Totum.app` li vuole in `Contents/MacOS`, con la versione di `Info.plist`; la cartella d'installazione di Windows li vuole con `.exe`, accanto a `uninstall.exe`, e nient'altro. Il `.deb` si legge in Node — archivio `ar` e tar, decompresso da `zlib` — e `dpkg-deb` serve soltanto con `xz` e `bzip2`, che non sono la compressione predefinita.
- **La CI.** Tre job costruiscono i pacchetti come farebbe il rilascio, senza segreti e senza pubblicare nulla. `desktop-bundle (Linux)` controlla il `.deb` e l'AppImage estratta e interroga `totum --version` e `totum-daemon --version` presi dall'AppImage. `desktop-bundle (Windows)` installa in silenzio (`/S`, per l'utente corrente), controlla `%LOCALAPPDATA%\Totum`, interroga `totum.exe --version` e disinstalla in silenzio aspettando la scomparsa della cartella. `desktop-bundle (macOS)`, dietro `macos-gate`, monta il DMG in sola lettura, controlla `Totum.app`, verifica le due architetture di ogni binario con `lipo -verify_arch` e la firma con `codesign --verify --deep --strict`. La firma del job di macOS è ad hoc, chiesta con `APPLE_SIGNING_IDENTITY=-`: senza un'identità il bundler non firma affatto.

**Dipendenze.** Nessuna crate e nessun pacchetto npm: gli script usano Node (`node:fs`, `node:child_process`, `node:zlib`, `node:test`) e gli strumenti di sistema (`cargo`, `rustc`, `rustup`, `lipo`); i job soltanto pacchetti di sistema e le stesse action di primo livello della CI.

**Alternative scartate.** `externalBin` nella configurazione di base: avrebbe preteso i binari compilati a ogni compilazione. Una matrice unica per i tre job: i sistemi hanno tempi diversi e quello di macOS sta dietro `macos-gate`, mentre tre job espliciti danno a ciascuno il suo limite e restano leggibili come il resto della CI. `tauri-action`: è l'action del rilascio (DA7b), qui non carica nulla. Firmare il pacchetto locale, anche ad hoc: l'identità di firma è una scelta di DA7b. Un lettore TOML completo, oppure `cargo metadata`, per le versioni: il primo è una dipendenza da mantenere, il secondo esige la toolchain per un controllo che deve girare prima di qualunque comando di cargo; il minimo di TOML basta per i due file e dice quando non basta più. `dpkg-deb` per leggere il `.deb`: legarlo a Node lo fa girare su ogni sistema, e chi costruisce pacchetti con `xz` o `bzip2` ha comunque `dpkg`.

**Conseguenze.** Il pacchetto di macOS è universale e il workspace della radice compila per `x86_64-apple-darwin` (verificato il 18 dicembre 2026). `totum` finisce nel `PATH` soltanto con il `.deb`; su macOS e su Windows sta accanto all'applicazione e il `README` ne dà il percorso. I prodotti restano nel runner: nessun rilascio, nessuna firma con certificato, nessuna notarizzazione e nessun aggiornamento, che sono DA7b, DA7d e DA7e. Una risorsa futura nel `.deb` — le note di rilascio di DA7c — si aggiunge all'elenco di ciò che `check-package.mjs` ammette fuori da `usr/bin`, con la sua prova. Le prove sono 39 di Node in `apps/desktop/scripts/*.test.mjs` — le quattro versioni, anche sul repository vero; i nomi dei sidecar per ogni target, i file del target universale, gli argomenti di `cargo` e di `tauri build`, l'overlay e i comandi di `package.json`; i controlli sui quattro pacchetti e il lettore di `ar` e di tar su pacchetti che la prova scrive nei tre stili di `ar` — eseguite da `pnpm test` dopo Vitest e dal job `desktop`. I job `desktop-bundle` sono la prova sui pacchetti veri; i loro esiti si registrano in [ci-verification.md](ci-verification.md).

**Revisione.** Dalla specifica, implementando: `node --test` con una cartella non funziona su Node 24, quindi le prove sono un glob dentro `pnpm test`; il file del `.deb` si chiama `Totum_<v>_amd64.deb`, con il nome del prodotto, e l'eseguibile dell'applicazione è `totum-desktop`; il comando `pnpm package` ha bisogno di uno script suo, `package.mjs`, e il job di macOS della firma ad hoc. Senza `--target`, su macOS `pnpm package` è universale come l'Accettazione chiede. Il DMG locale non è firmato e non è in quarantena: si apre dal computer che l'ha costruito. Il secondo run rosso dei job `desktop-bundle` — [ci-verification.md](ci-verification.md) — ha corretto la regola dei controlli sui pacchetti Linux, che qui sopra non la contemplava: fuori da `usr/bin` il `.deb` ammette anche il plugin di GStreamer che `tauri-bundler` scrive da sé in `usr/lib/Totum/gstreamer-1.0/` — ammesso e non preteso, e nient'altro di `usr/lib` —, e l'AppImage, il cui controllo ora legge l'albero intero dell'immagine estratta, pretende lo scheletro che il bundler, linuxdeploy e `appimagetool` le danno e rifiuta, fuori da lì, soltanto ciò che è di Totum e non sta nelle regole: le librerie della macchina che ha costruito l'immagine non si elencano. Le note di revisione di DA7a in [desktop.md](desktop.md) dicono quale scheletro.

## AD-063 — Pagina «What's new» e note di rilascio nel pacchetto (DA7c)

**Data:** 19 dicembre 2026. **Stato:** autorizzata dal proprietario il 17 dicembre 2026 con la specifica di DA7, in attuazione. **Ambito:** `apps/desktop/src-tauri/resources/release-notes/`, `apps/desktop/src-tauri/tauri.conf.json`, il modulo `release_notes` e le modifiche a `settings`, `notifications`, `i18n`, `connections`, `tray` e `commands` del processo dell'applicazione, `apps/desktop/src/whatsnew/`, `apps/desktop/src/components/WhatsNew.tsx`, `apps/desktop/scripts/release-notes.mjs` con la logica in `scripts/lib/release-notes.mjs` e le modifiche a `check-package.mjs`, i file di lingua, specifica [desktop.md](desktop.md). Nessuna modifica in `crates/`, `Cargo.lock` della radice invariato. AD-062 è riservato a DA7b, il rilascio, che non è ancora registrato.

**Contesto.** DA7 è diviso in sei passi e What's new precede l'updater perché al riavvio dopo un aggiornamento l'applicazione apre proprio quella pagina. La bozza approvata prevede una finestra con le schede delle nuove integrazioni e funzioni, le note di rilascio a destra e un avviso dopo l'aggiornamento; DA4b ha reso «Looking for another tool? New integrations appear in What's new» una frase della pagina Agents che finora non portava da nessuna parte. Le note di una versione non possono stare nel pacchetto di cui descrivono l'aggiornamento: il «2 new» del popover della bozza resta a DA7d, che conosce la versione nuova; ciò che il pacchetto può dire è che cosa è arrivato fino alla versione che installa.

**Decisione.**

- **Le note sono risorse del pacchetto, un file per lingua.** `apps/desktop/src-tauri/resources/release-notes/en.json` e `it.json`, con lo schema 1 — `releases` in ordine di versione decrescente, ciascuna con `version`, `date`, `summary` e `items`, ogni voce con `kind` `integration`, `feature` o `fix`, `title`, `text` e, soltanto per un'integrazione, `agent` della tabella chiusa —, entrano nel pacchetto con `bundle.resources` di `tauri.conf.json` nella forma a mappa `{ "resources/release-notes": "release-notes" }`. Il processo Rust le legge con `resource_dir()` nella lingua dell'interfaccia — con ripiego sull'inglese — e dà alla webview una vista tipizzata: il file non la raggiunge mai. La stessa forma è controllata tre volte sugli stessi file: dal processo Rust (`release_notes::ReleaseNotes::parse`, con `deny_unknown_fields` e le regole che la forma non dice), dallo script di rilascio e dalle prove del frontend.
- **La pagina.** Nella barra laterale della finestra Connections, fra Agents e Diagnostics, col nome sul filo `whatsNew` e il titolo nativo dai file di lingua. Le novità si contano sulle versioni successive a quella vista la volta prima, fino a quella in esecuzione, confrontando le versioni con la precedenza di semver 2.0.0 — scritta nel modulo, senza una crate, perché i canali Beta portano pre-rilasci —; senza una versione precedente, o quando dopo quella vista non c'è nulla, la pagina mostra la versione installata. La scheda di un'integrazione riceve lo stato dalle righe degli agenti di DA4b — trovato con «Connect…», collegato, supportato — e «Connect…» riusa il foglio di DA4b: la conferma resta dell'utente. Nessun interruttore, niente «Tell me about new integrations»: non spegnerebbero nulla.
- **Che cosa ricorda `settings.json`.** Tre campi facoltativi, letti in modo tollerante e cambiati soltanto dai comandi loro: `knownVersion`, la versione le cui note sono state viste l'ultima volta, che una versione diversa da quella in esecuzione rende la pagina «non vista» — il puntino ambra sulla voce della barra laterale — finché `whats_new_seen` non la scrive; `installedVersion` e `installedAtMs`, la versione avviata su questo account e quando lo è stata la prima volta. La prima esecuzione in assoluto scrive soltanto. La vista delle preferenze porta `whatsNewUnseen`, così il puntino segue l'evento di sempre, `settings-changed`, in ogni finestra.
- **L'avviso, una volta per versione.** La prima esecuzione di una versione diversa da quella nota mostra la notifica «Totum <v> is installed» — «See what's new» — soltanto se quella versione ha le note; su macOS, dove l'attivazione dell'applicazione arriva come `RunEvent::Reopen`, un clic la apre attraverso `tray::FollowUp`, che la notifica imposta e l'attivazione consuma — `Reopen` non esiste sugli altri sistemi, come già per le notifiche di DA3, e lì resta il puntino sulla voce. `installedAtMs` è la data mostrata come «installed»: il giorno del primo avvio, non quello della prima apertura della pagina.
- **Il rilascio.** La prima voce di `releases` è la versione in esecuzione, con almeno una voce: lo esigono le prove sul contenuto vero, così la PR che cambia la versione scrive anche le note. `apps/desktop/scripts/release-notes.mjs` offre il controllo prima di un rilascio — `--check`, con `--version` anche nella forma del tag — e la sezione inglese in Markdown per il corpo della bozza — `--notes <versione>` —; il workflow di DA7b li chiama. `check-package.mjs` esige le note in ognuno dei quattro pacchetti, dove `resource_dir()` le cerca, e nient'altro accanto.

**Dipendenze.** Nessuna crate e nessun pacchetto npm: le risorse sono un meccanismo di Tauri, la precedenza fra versioni è scritta nel modulo e nello script, i testi vengono dai file di lingua.

**Alternative scartate.** Incorporare le note nel binario con `include_str!`, come i file di lingua: avrebbe garantito la presenza su ogni sistema senza dipendere dalla cartella delle risorse, ma le risorse sono il meccanismo dichiarato dalla specifica, e la loro posizione in ognuno dei quattro pacchetti è verificata sul sorgente di `tauri-build`, di `tauri-utils` e del bundler e ora controllata dai job `desktop-bundle`. I due soli campi della prima stesura, `knownVersion` e `knownVersionSince`: un istante senza la versione a cui si riferisce non distingue la prima esecuzione di una versione dalle successive, quindi la notifica si sarebbe ripetuta a ogni avvio finché la pagina non fosse aperta, e la data «installed» sarebbe stata quella della prima apertura. Ripetere la notifica a ogni avvio: l'applicazione parte all'accesso, e sarebbe un richiamo a ogni login. Una crate per semver: serve soltanto l'ordine di precedenza, che sta in poche righe ed è provato sull'elenco di semver 2.0.0 §11. Una notifica anche senza le note della versione: «See what's new» non deve portare a una pagina vuota. Il puntino come stato della pagina, con un evento suo: le preferenze hanno già un evento che raggiunge ogni finestra, e il fatto vive nello stesso documento.

**Conseguenze.** In sviluppo la pagina funziona con `pnpm tauri dev`: il build script di Tauri copia le risorse accanto al binario a ogni compilazione, e non fallisce come fa con i sidecar se un file manca — per questo la mappa sta nella configurazione di base e non nell'overlay di DA7a. Nei pacchetti le note stanno in `%LOCALAPPDATA%\\Totum\\release-notes\\`, in `Totum.app/Contents/Resources/release-notes/` e in `/usr/lib/Totum/release-notes/` del `.deb` e dell'AppImage: il disinstallatore di NSIS le toglie con la loro cartella. Un documento non valido vale come assente — la pagina lo dice e l'applicazione tira avanti — quindi sono le prove sul contenuto vero e lo script a impedire che ne esca uno. DA7d troverà `knownVersion` diversa dalla versione in esecuzione come segnino che la pagina aspetta, e il consumo di `update-pending.json` potrà aprire Connections su `Page::WhatsNew` prima che la notifica sia mostrata. Le prove sono 21 nuove di libreria nel processo — 16 in `release_notes`, 3 in `settings`, 1 in `notifications` e 1 nella radice — più quelle esistenti estese (`connections` e `i18n` sul nome e sui testi nativi della pagina e della notifica, `settings` sui nomi sul filo dei tre campi), 28 di Vitest in `whatsnew/format.test.ts`, `whatsnew/notes.test.ts` e `components/WhatsNew.test.tsx`, con le cinque prove della barra laterale aggiornate alle cinque pagine, e 10 di Node — 7 per lo script e 3 per le note nei pacchetti, AppImage compresa —.

**Revisione.** Dalla specifica, implementando: `knownVersionSince` diventa la coppia `installedVersion`/`installedAtMs`; la notifica è una volta per versione e soltanto con le note; la pagina si conta dalla versione vista soltanto quando dopo di lei c'è qualcosa, e altrimenti mostra la versione installata anche dopo essere stata vista; il clic sulla notifica apre la pagina su macOS soltanto, dove esiste `RunEvent::Reopen`; il workflow di DA7b non c'è su questo ramo, quindi DA7c fornisce lo script e la sezione di DA7b lo nomina. Implementando si è anche trovato un difetto degli script di DA7a: pnpm 9 consegna allo script il `--` che separa gli argomenti del comando, e `parseArguments` lo prendeva per il separatore di `tauri build`, così `pnpm package -- --target <triple>` e `pnpm package -- --debug` non arrivavano allo script — il target e il profilo restavano quelli predefiniti e `--target` partiva due volte, che ferma la CLI di Tauri, come avrebbe fatto il job `desktop-bundle (macOS)`. La correzione è quella di AD-061, scritta con le correzioni del primo run rosso dei job `desktop-bundle`: riapplicato sopra di loro, questo passo si adegua e non la rifà. Si è adeguato anche al controllo dell'AppImage, che ora legge l'albero intero dell'immagine estratta e rifiuta nelle cartelle del prodotto ciò che non sta nelle regole: le note di rilascio vi entrano come regola — in `usr/lib/Totum/release-notes/`, la cartella del `.deb`, da cui l'AppImage nasce — e le controlla `checkAppDir` con la stessa funzione di `checkDeb`, così lo script elenca l'albero e non le cerca a parte; la prova che la configurazione di Tauri dichiara le risorse che i controlli presumono pretende le note come sola risorsa. Verificato in locale sul `.app` costruito da `pnpm package`: le note in `Contents/Resources/release-notes/`, `check-package.mjs --app` e, con una `HOME` temporanea, l'avvio che annuncia una volta per versione e legge le note dal pacchetto (gli esiti in [ci-verification.md](ci-verification.md)). Restano la prova a mano dell'Accettazione — la pagina in entrambe le lingue, «Connect…» con il foglio di DA4b e il clic sulla notifica — e i pacchetti di Linux e di Windows, con le note al loro posto, dai job `desktop-bundle`.
