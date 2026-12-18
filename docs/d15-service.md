# Avvio e arresto ordinato del daemon (D15)

**Specifica del 16 dicembre 2026, autorizzata dal proprietario lo stesso giorno** («andiamo avanti con lo sviluppo del daemon sul computer»). È il secondo passo verso il daemon installabile con un'applicazione desktop, dopo D14. Riferimenti: AD-051 (questa decisione), AD-011 (avvio automatico per account senza attivazione), AD-015 e AD-024 (canale amministrativo), AD-029 (unico proprietario del journal), [process-lifecycle.md](process-lifecycle.md).

## Contesto

Fino a D14 il daemon non ha un'uscita riuscita: il ciclo di accettazione del canale amministrativo non termina e l'arresto è la terminazione predefinita del sistema (SIGTERM su Unix, chiusura del processo su Windows). Il sistema rilascia il lock, ma il journal non viene chiuso, gli adapter supervisionati non vengono fermati in modo esplicito e `admin.sock` resta come residuo da recuperare all'avvio seguente. launchd e systemd fermano un servizio con SIGTERM e si aspettano un'uscita ordinata; un'applicazione desktop ha bisogno di un comando «Esci» e di un modo per avviare il daemon senza un terminale. Su Windows non esiste SIGTERM per un processo senza console: senza un messaggio dedicato non c'è un arresto pulito.

Il comando `totum autostart install` registra inoltre `std::env::current_exe()`, cioè il binario della CLI `totum`, e non `totum-daemon`: al login partirebbe la CLI senza argomenti. È un difetto di D10 che questo passo corregge.

## Perimetro

Dentro il passo, nel solo repository pubblico:

- **Arresto ordinato** del processo residente, con un unico percorso interno attivato da tre sorgenti: il messaggio `shutdown` del canale amministrativo (tutti i sistemi), SIGTERM, SIGINT e SIGHUP (macOS e Linux).
- **`shutdown` / `shutdownAccepted`** sulla superficie A.
- **CLI**: `totum daemon start`, `totum daemon stop`.
- **Correzione di `totum autostart install`**: registra il binario `totum-daemon` accanto alla CLI.

Fuori dal passo:

- caricamento o attivazione dell'avvio automatico (`launchctl bootstrap`, `systemctl --user enable --now`, avvio dal valore `Run`), `SMAppService`, installer e pacchetti: passo successivo;
- `KeepAlive`, riavvio automatico dopo un crash, servizio di sistema;
- applicazione desktop;
- gestione di `CTRL_C_EVENT`/`CTRL_CLOSE_EVENT` su Windows (richiederebbe una feature nuova di `windows-sys`): su Windows l'arresto ordinato passa soltanto dal canale amministrativo.

Nessuna dipendenza nuova. I segnali usano dichiarazioni `extern "C"` verso la libreria C del sistema, come `SO_PEERCRED` in D5.2.

## Messaggi

Superficie A, versione di lavoro 1.0, aggiunta additiva come in D14.

| Richiesta | Risposte | Correlazione |
| --- | --- | --- |
| `shutdown` (nessun campo) | `shutdownAccepted` (nessun campo) | obbligatoria nella risposta, vietata nella richiesta |

`shutdown` è servito a qualunque peer che superi la verifica dell'account già esistente (D5.1, D5.2, D5.3): non introduce una nuova autorizzazione, coerente con il limite dichiarato per i processi dello stesso account (Q31). La risposta è scritta e svuotata **prima** che l'arresto inizi a chiudere i listener. Un secondo `shutdown` che arriva mentre l'arresto è in corso riceve ancora `shutdownAccepted` se la connessione è già stata accettata; le connessioni nuove possono essere rifiutate. Entrambi i tipi rifiutano campi sconosciuti.

## Arresto ordinato

Un solo oggetto di processo (per esempio `Shutdown`, clonabile, con uno stato atomico e un meccanismo di risveglio) rappresenta la richiesta. La prima richiesta avvia la sequenza; le successive non la riavviano.

Sequenza, nell'ordine:

1. **Riga di avvio dell'arresto** su standard error con la sorgente: `totum-daemon: arresto ordinato richiesto (<sorgente>)`, dove la sorgente è `canale amministrativo`, `SIGTERM`, `SIGINT` o `SIGHUP`.
2. **Il canale amministrativo smette di accettare** connessioni nuove. Le connessioni in corso possono concludersi entro il limite di scambio già esistente (5 secondi) e comunque entro la scadenza complessiva.
3. **Il thread dell'hub esce dal ciclo di supervisione** (`resident::supervise`): non avvia nuovi adapter, ferma quelli supervisionati — prima la chiusura dello standard input, poi un'attesa breve (al massimo 2 secondi), infine `kill` e `wait` — e chiude il journal attraverso il percorso esistente (`Supervisor::close`). Il journal resta di proprietà esclusiva del thread dell'hub fino alla chiusura (AD-029).
4. **Listener chiusi**: endpoint del controller (`controller.sock` o la pipe del controller) e canale TLS, se aperti; le connessioni attive vengono chiuse.
5. **`admin.sock` e `admin.sock.evidence` rimossi** su macOS e Linux, soltanto se la voce è ancora quella creata da questo processo (dispositivo e inode ricontrollati come nel recupero del residuo). Una voce diversa non viene toccata e produce una riga di diagnosi, non un errore d'uscita. Su Windows la pipe sparisce con l'ultimo handle.
6. **Rilascio dello stato**: `Startup` (store, radice, lock) viene distrutto in modo esplicito.
7. **Riga finale** `totum-daemon: arresto ordinato completato` e uscita con codice **0**.

Scadenza complessiva: **10 secondi** dall'avvio dell'arresto. Oltre la scadenza il processo scrive `totum-daemon: arresto non completato entro 10 secondi` ed esce con codice **1**; il sistema rilascia il lock e la prossima esecuzione recupera il residuo come oggi. Un secondo segnale ricevuto durante l'arresto termina subito con codice 1.

Un errore in un passo non salta i passi successivi: lo si riporta su standard error e l'uscita diventa 1, ma i passi seguenti vengono comunque tentati.

### Segnali su macOS e Linux

- All'inizio di `main`, **prima di creare qualunque thread**, il processo blocca SIGTERM, SIGINT e SIGHUP con `pthread_sigmask`; tutti i thread creati dopo ereditano la maschera.
- Un thread dedicato chiama `sigwait` sullo stesso insieme e, alla prima consegna, attiva `Shutdown` con la sorgente corrispondente; alla seconda esce con codice 1. Nessun gestore asincrono, nessuna operazione non sicura in un contesto di segnale.
- `sigset_t` è trattato come un buffer opaco abbastanza grande per tutte le piattaforme supportate (almeno 128 byte, allineato a 8), manipolato soltanto con `sigemptyset` e `sigaddset`.
- Gli adapter figli **non devono ereditare** la maschera bloccata. La libreria standard non la azzera nel figlio: l'host la azzera esplicitamente con `pre_exec`, fra `fork` ed `exec` — il percorso di avvio passa da `fork`+`exec`, non da `posix_spawn` —; una prova lo verifica (un adapter avviato dal daemon deve terminare con SIGTERM).
- Prima della prontezza (durante `start()`) i segnali restano bloccati e il thread di `sigwait` è già attivo: un SIGTERM ricevuto durante l'avvio porta a un'uscita ordinata con codice 0 senza dichiarare la prontezza, oppure, se l'avvio non ha ancora prodotto stato da chiudere, direttamente all'uscita 0.

### Windows

Il server della named pipe deve poter uscire dal ciclo di accettazione bloccato in `ConnectNamedPipe`: per esempio il thread che attiva `Shutdown` apre una connessione a vuoto verso la propria pipe, oppure si usa l'I/O sovrapposto già disponibile con `Win32_System_IO`. La scelta va motivata nel codice. Le stesse fasi 2–4, 6 e 7 si applicano.

## CLI

### `totum daemon start`

1. Se il daemon risponde a `getStatus`: stampa `Il daemon è già in esecuzione.` ed esce con 0.
2. Individua `totum-daemon` (`totum-daemon.exe` su Windows) **nella stessa directory** di `std::env::current_exe()`, risolta senza seguire variabili d'ambiente o `PATH`. Se manca: errore esplicito con il percorso cercato, uscita 1.
3. Avvia il processo staccato dal terminale: standard input, output ed errore su null; su Unix in un nuovo gruppo di processi (`CommandExt::process_group(0)`), così Ctrl-C nel terminale non lo raggiunge; su Windows con `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`. Nessun argomento.
4. Attende la prontezza interrogando `getStatus` ogni 100 ms fino a **15 secondi**. Se il figlio esce prima, riporta il codice d'uscita e suggerisce di eseguire `totum-daemon` in primo piano o `totum doctor` per la diagnosi; uscita 1. Se la scadenza passa senza risposta: uscita 1, il processo avviato non viene ucciso.
5. Successo: `Daemon avviato (pid N).`, uscita 0.

Il processo figlio non viene atteso dopo l'uscita della CLI. Su Unix il figlio orfano viene adottato dal sistema.

### `totum daemon stop`

1. Se il daemon non risponde (radice o endpoint assenti, come in `totum status`): `Il daemon non è in esecuzione.`, uscita 0.
2. Invia `shutdown` e attende `shutdownAccepted`.
3. Attende che l'endpoint smetta di rispondere, interrogando ogni 100 ms fino a **15 secondi**: `Daemon fermato.` e uscita 0; altrimenti uscita 1 con diagnosi.

### `totum autostart install`

Registra il percorso di `totum-daemon` nella stessa directory della CLI, con la stessa ricerca di `daemon start`; se manca, errore prima di qualunque scrittura. Il messaggio nomina il percorso del daemon registrato. `status` e `remove` sono invariati.

## Prove richieste

Contratto (`crates/totum-contract`): fixture valide `admin-shutdown.json` e `admin-shutdown-accepted.json`, nomi sul filo, correlazione vietata nella richiesta e obbligatoria nella risposta, campi sconosciuti rifiutati.

Processo (`crates/totum-daemon/tests/d15_shutdown.rs`, Unix, radici temporanee sotto `/tmp`, mai il profilo reale):

- **s01** `shutdown` dal canale: risposta `shutdownAccepted` con correlazione, uscita 0, righe di inizio e fine su standard error, `admin.sock` ed evidenza assenti, un secondo daemon sulla stessa radice parte e diventa pronto senza recupero del residuo.
- **s02** SIGTERM e **s03** SIGINT: stesse verifiche, sorgente corretta nella riga.
- **s04** adapter di riferimento abilitato: dopo l'arresto nessun processo dell'adapter è ancora vivo (verifica con un identificativo di processo affidabile, non con un `sleep`), e un adapter figlio non eredita la maschera bloccata.
- **s05** journal: dopo l'arresto ordinato il daemon riparte senza la riga di ripristino del motore redb.
- **s06** un `shutdown` durante una connessione del canale TLS acceso chiude la connessione e il processo esce con 0.

Windows (`crates/totum-daemon/tests/admin_windows.rs` o un file nuovo eseguito da `windows-non-elevated`): `shutdown` sulla pipe con uscita 0 e pipe non più raggiungibile.

CLI (`crates/totum-cli/tests/d15_daemon.rs`, Unix, `HOME` temporanea): `daemon start` avvia e riporta il pid, un secondo `start` dice già in esecuzione, `daemon stop` ferma, un secondo `stop` dice non in esecuzione, `autostart install` con `HOME` temporanea scrive un Launch Agent (macOS) o un'unità (Linux) che punta a `totum-daemon` e non a `totum`. Le prove della CLI non toccano mai `$HOME/Library/LaunchAgents` o `~/.config/systemd` reali.

Le prove esistenti che si aspettano la morte per segnale vanno aggiornate:

- `.github/scripts/process-lifecycle.py`: i casi `baseline` e `restored` si aspettano ora l'uscita **0** dopo SIGTERM con la riga di arresto completato; il caso `ignored` resta il controllo negativo sulla perdita dello stato. [process-lifecycle.md](process-lifecycle.md) va aggiornato di conseguenza.
- Le prove che usano `Child::kill` (SIGKILL) restano valide: un arresto non ordinato deve continuare a essere recuperato all'avvio seguente.

## Documentazione

- [admin.md](admin.md): sezione D15 con i due messaggi.
- [cli.md](cli.md): `totum daemon start|stop` e la correzione di `autostart install`.
- [autostart.md](autostart.md): il programma registrato è `totum-daemon`.
- [process-lifecycle.md](process-lifecycle.md): esito atteso 0.
- `crates/totum-contract/tests/fixtures/valid/README.md`: le due fixture.
