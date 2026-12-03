# Canale amministrativo su Windows (D5.3) — progetto

**Stato al 3 dicembre 2026: progetto registrato come [AD-024](decisions.md); nessun codice è stato scritto.** Il proprietario ha autorizzato il 3 dicembre 2026 l'estensione del canale a Windows e ha chiesto di progettarla e registrarla come decisione prima dell'implementazione. Questo documento descrive il backend Windows del modulo `admin`: named pipe con DACL esplicita, verifica del token del client da parte del server e verifica del processo server da parte del client. Non chiude P10/D3, non abilita release, installer o attivazione dell'avvio automatico e non aggiunge listener di rete.

Il canale resta quello di [admin.md](admin.md): un solo endpoint locale per account, una richiesta e una risposta, soltanto `getStatus` della superficie A, framing di 4 byte big-endian più JSON del crate `totum-contract`, scambio complessivo di 5 secondi e al massimo 8 connessioni servite. Cambia soltanto il trasporto.

## Differenze rispetto a macOS e Linux

| Aspetto | macOS e Linux | Windows (D5.3) |
| --- | --- | --- |
| Trasporto | Socket di dominio Unix con pathname nella radice verificata | Named pipe `\\.\pipe\totum-admin-<SID>`, namespace globale del sistema |
| Indirizzo | Percorso con limite `sun_path` di 103/107 byte | Nome derivato dal SID dell'utente, limite di 256 caratteri |
| Protezione | Voce 0600 verificata e ricontrollata per dispositivo e inode | DACL esplicita e protetta nel descrittore passato alla creazione |
| Residuo dopo un arresto | Voce sul filesystem con evidenza persistita | Nessuna: l'oggetto sparisce con l'ultimo handle, nessuna evidenza |
| Unicità | Lock `state.lock` e sonda del residuo | `FILE_FLAG_FIRST_PIPE_INSTANCE` sulla prima istanza |
| Identità del peer | `getpeereid`/`SO_PEERCRED`, nei due sensi | Token del client sul server; processo e token del server sul client |
| Scoperta del client | Calcolo del percorso, sola lettura | Derivazione del nome dal SID del token, sola lettura |

## Nome della pipe e collisione

La pipe vive nel namespace globale del sistema, non dentro la radice di stato: il nome è quindi per account e non per radice.

- **Derivazione.** Il daemon e la CLI leggono il SID dell'utente dal proprio token (`TokenUser`, già disponibile in `platform::windows` con `current_user_sid`). Il nome è `\\.\pipe\totum-admin-<SID>`, con il SID in forma `S-1-5-21-…`. La derivazione è una funzione pura e testabile; nessun ambiente o argomento può sovrascriverla.
- **Limite.** Il nome completo non può superare 256 caratteri: il controllo esplicito prima della creazione riporta la lunghezza e il limite, come `PathTooLong` su Unix, e nessun nome viene troncato o abbreviato.
- **Prima istanza.** La prima creazione usa `FILE_FLAG_FIRST_PIPE_INSTANCE`: se il nome esiste già, la chiamata fallisce con `ERROR_ACCESS_DENIED`. Il daemon si ferma con una diagnosi esplicita e non tenta di rimuovere, scollegare o terminare nulla: su Windows non esiste una voce da cancellare e l'oggetto non è mai di Totum se non l'ha creato Totum.
- **Istanze successive.** Il listener crea fino a 8 istanze dello stesso nome con la stessa DACL, senza il flag, per servire più connessioni; le istanze di un processo estraneo che si aggiungesse al nome sono respinte dalla verifica del server lato client, non dalla rimozione.
- **Recupero.** Un processo terminato lascia al massimo handle che il kernel chiude: non ci sono residui, evidenze o stati ambigui da riclassificare, e il riavvio non dipende da una sonda. La voce `admin.sock.evidence` e il suo formato non esistono su Windows.

## DACL esplicita

Il descrittore viene costruito con `ConvertStringSecurityDescriptorToSecurityDescriptorW` e passato in `SECURITY_ATTRIBUTES` a ogni `CreateNamedPipeW`; non esiste un percorso senza descrittore.

- **Contenuto.** SDDL `O:<SID>D:P(A;;FA;;;<SID>)`: proprietario esplicito l'utente, DACL protetta (`P`, nessuna ereditarietà) e un solo controllo di accesso consentito, completo (`FA`), per il SID dell'utente. Il SID proviene dal token del processo, non dall'ambiente o dal percorso utente.
- **Perché esplicito.** Il default di `CreateNamedPipeW` senza descrittore concede accesso al gruppo `Everyone` o `Users` secondo la policy del sistema: sarebbe un canale condiviso fra account. Il descrittore esplicito è l'unico modo per garantire l'accesso al solo utente.
- **Limiti dichiarati.** Amministratori e `SYSTEM` possono assumere la proprietà di qualunque oggetto del sistema: la DACL delimita gli altri account standard, non i privilegi amministrativi, come su macOS e Linux per `root`. La DACL non viene allentata, riparata o sostituita in alcun percorso di errore: se la creazione non riesce, il daemon si ferma.
- **Accesso remoto.** La pipe è aperta come `\\.\pipe\…` locale; un accesso via SMB da un altro account è negato dalla DACL. Il canale resta per costruzione locale e non è un endpoint di rete di Totum.

## Autenticazione del server (lato client)

Una DACL impedisce agli altri account di connettersi al server, ma non autentica il server nei confronti del client: un processo dello stesso utente, o un processo estraneo che ha creato il nome per primo, potrebbe rispondere. `totum status` verifica quindi il processo dall'altra parte.

1. La CLI apre la pipe con `CreateFileW`, aggiungendo `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`: il server può impersonare il client al più al livello di identificazione, sufficiente per leggere l'utente e insufficiente per agire come il client.
2. `GetNamedPipeServerProcessId` fornisce il PID del processo server dell'istanza connessa.
3. Con `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` e `OpenProcessToken(TOKEN_QUERY)` la CLI legge `TokenUser` e richiede che il SID coincida con quello corrente.
4. `QueryFullProcessImageNameW` fornisce il percorso dell'eseguibile del server: deve coincidere, senza distinzione fra maiuscole e minuscole, con il percorso atteso di `totum-daemon.exe` accanto al binario `totum` in esecuzione.
5. Qualunque passo fallisca — apertura del processo, token, SID diverso, percorso diverso, errore di sistema — chiude la connessione e produce un errore esplicito (`UnverifiedServer`), mai una risposta valida.

Restano dichiarati due limiti: la finestra fra `GetNamedPipeServerProcessId` e `OpenProcess` in cui il PID potrebbe essere riassegnato — la verifica di SID e percorso immagine resta obbligatoria, e un processo riassegnato dello stesso account con lo stesso eseguibile rientra nel limite già noto degli altri sistemi; e l'assenza di verifica della firma dell'eseguibile, rinviata e resa esplicita nella decisione. Due processi dello stesso account restano indistinguibili, come su macOS e Linux.

## Autenticazione del client (lato server)

Il server verifica il SID del client con l'impersonazione della pipe, non con il PID: la documentazione Microsoft precisa che `ImpersonateNamedPipeClient` impersona il contesto di sicurezza dell'ultimo messaggio letto e che l'impersonazione è consentita senza `SeImpersonatePrivilege` quando l'identità autenticata coincide con quella del chiamante — il caso del client dello stesso account — mentre per un'altra identità fallisce. L'ordine delle operazioni è quindi:

1. Il worker legge prima i soli 4 byte del prefisso di lunghezza, con scadenza e senza allocare il corpo.
2. Chiama `ImpersonateNamedPipeClient`. Se fallisce, chiude soltanto quella connessione senza rispondere: la documentazione avverte che, dopo un fallimento, le richieste verrebbero eseguite nel contesto del daemon, e questo percorso non esiste nel codice.
3. Con `OpenThreadToken(TOKEN_QUERY)` legge `TokenUser` e richiede che il SID coincida con quello del daemon; un SID diverso o un token non leggibile chiude soltanto quella connessione.
4. In ogni caso chiama `RevertToSelf` prima di proseguire, anche quando la verifica fallisce.
5. Solo dopo la verifica legge e valida il corpo: lunghezza zero e oltre 64 KiB sono rifiutati prima dell'allocazione, come su Unix, e un frame malformato chiude la connessione senza risposta.

Su macOS e Linux il peer viene verificato prima di leggere; su Windows l'API impone che un messaggio sia stato letto. Leggere prima soltanto il prefisso fisso mantiene il rifiuto prima di qualunque allocazione dipendente dalla lunghezza. Il server non verifica il percorso dell'eseguibile del client: come sugli altri sistemi, l'identità del canale è dell'account, non dell'eseguibile.

## Framing, scadenze e concorrenza

Restano quelli di [admin.md](admin.md), byte per byte:

- pipe in modalità byte (`PIPE_TYPE_BYTE | PIPE_READMODE_BYTE`), così il framing condiviso è lo stesso dei socket e il codice di decodifica non si duplica;
- prefisso di 4 byte big-endian più documento JSON di `totum_contract`, `MAX_MESSAGE_BYTES` invariato, zero e oltre limite rifiutati prima dell'allocazione;
- scambio complessivo di [`EXCHANGE_TIMEOUT`](../crates/totum-daemon/src/admin/mod.rs) (5 secondi) con I/O sovrapposto, `WaitForSingleObject` sul completamento e `CancelIoEx` alla scadenza; un client lento o malformato chiude solo la propria connessione;
- fino a [`MAX_CONNECTIONS`](../crates/totum-daemon/src/admin/mod.rs) (8) istanze e un thread lavoratore per connessione, con la stessa coda limitata dei socket;
- solo `getStatus` della superficie A è servito; l'eventuale risposta è identica a quella degli altri sistemi.

## Scoperta e comandi

- `status_endpoint` su Windows restituisce il nome derivato dal SID, senza aprire la pipe, senza creare file e senza leggere la radice di stato.
- `totum status` su Windows interroga davvero il daemon e applica la verifica del server; il ramo scaffold sparisce e i test CLI non hanno più una variante senza canale su alcuna piattaforma supportata.
- `doctor` mostra il nome della pipe e la derivazione in sola lettura; non crea istanze.
- La riga di prontezza del daemon nomina la pipe e il limite di connessioni anche su Windows; `startup` crea l'endpoint dopo lock, identità, configurazione e journal e prima della prontezza, come sugli altri sistemi.

## Dipendenze

Nessuna nuova crate. `windows-sys` 0.61.2 rimane la sola dipendenza Windows e si aggiungono le sole feature `Win32_System_Pipes` (`CreateNamedPipe`, `ConnectNamedPipe`, `DisconnectNamedPipe`, `GetNamedPipeClientProcessId`, `GetNamedPipeServerProcessId`, `ImpersonateNamedPipeClient`) e `Win32_System_IO` (`OVERLAPPED`, `CancelIoEx`, `GetOverlappedResult`); il resto usa le feature già ammesse — token, SID, descrittori in `Win32_Security`/`Win32_Security_Authorization`, processi e attese in `Win32_System_Threading`, file e handle in `Win32_Storage_FileSystem`. L'aggiunta delle feature va registrata nel perimetro delle dipendenze nella stessa modifica che introduce il codice, e il controllo di perimetro va aggiornato, non aggirato.

## Prove previste

Le presenti prove sono un piano, non un risultato. In CI richiedono un job Windows con token non elevato, perché il canale presuppone un avvio non elevato e una radice temporanea; estenderanno o affiancheranno `windows-non-elevated` con le suite `admin`, `startup` e `status` eseguite dai binari compilati.

| Prova | Copertura |
| --- | --- |
| Unità | Derivazione del nome dal SID e limite di 256 caratteri; testo SDDL con proprietario, DACL protetta e solo il SID utente; confronto non sensibile alle maiuscole del percorso immagine; framing invariato |
| Pipe reale | Prima istanza con `FILE_FLAG_FIRST_PIPE_INSTANCE`; seconda istanza dello stesso nome accettata con lo stesso descrittore; seconda creazione "prima istanza" rifiutata; DACL interrogata (`GetSecurityInfo`) con proprietario e DACL protetta corrispondenti e nessun altro controllo consentito |
| Scambio | Richiesta/risposta completa, frame frammentato, prefisso zero, oltre limite, JSON non valido, due frame; client lento non blocca un client valido; scadenza rispettata |
| Server fittizio | Un processo di prova che crea lo stesso nome con il proprio eseguibile viene respinto da `totum status` con `UnverifiedServer`; il daemon legittimo non viene toccato |
| Client estraneo | Un client di un altro account non supera la DACL; l'impersonazione senza privilegio fallisce per un'identità diversa e la connessione è chiusa senza risposta (prova manuale o con secondo account in CI, come TB-08) |
| Startup | Prontezza solo dopo la creazione della pipe; uscita senza residui; `totum status` reale su Windows; nessuno scaffold |
| Perimetro | Nessuna crate nuova, feature ammesse aggiornate, nessun listener di rete, nessuna attivazione dell'avvio automatico |

## Limiti e decisioni non prese

- L'isolamento fra due account reali per questo canale non è automatizzato: la DACL e il fallimento dell'impersonazione sono verificabili, una connessione reale di un altro account richiede un secondo contesto di autenticazione (come TB-08 su Linux).
- La verifica della firma dell'eseguibile del server non è inclusa; il confronto di SID e percorso immagine è il confine dichiarato.
- La durabilità alla perdita di alimentazione, la saturazione reale delle otto istanze e l'interruzione esattamente fra creazione della pipe e prima lettura restano fuori copertura, come per gli altri sistemi.
- P10/D3 restano aperti; questa estensione non li chiude e non abilita release, installer o attivazione dell'avvio automatico.
