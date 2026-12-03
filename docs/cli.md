# CLI, binari e avvio del daemon

**Ambito: D1, D3 P8, D4 e D5.1, 28 novembre 2026.** Descrive ciò che i due binari fanno oggi. `totum-daemon` senza argomenti inizializza lo stato per account, apre il journal e, su macOS, un solo endpoint amministrativo locale, poi resta residente. Hub operativo, rete, adapter, installer, pairing, crittografia e servizio di sistema non esistono: nessun comando li simula. L'avvio automatico esiste soltanto come API di libreria (`totum_daemon::autostart`) e non è collegato al binario né a un comando. Su Linux e Windows non esiste ancora un canale amministrativo: `totum status` resta lo scaffold descritto più sotto.

## Invocazioni

| Invocazione | Effetto | Codice |
| --- | --- | --- |
| `totum-daemon --version` | stampa `totum-daemon` e la versione del pacchetto; nessun accesso allo stato | 0 |
| `totum-daemon` | risolve, verifica, ancora e blocca la radice, inizializza o recupera lo stato sotto il lock, apre il journal e, su macOS, l'endpoint amministrativo, segnala l'esito su standard error e resta residente | 0 all'avvio riuscito; 1 se l'avvio è rifiutato |
| `totum --version` | stampa `totum` e la versione della CLI; non contatta il daemon | 0 |
| `totum status` | su macOS interroga il daemon in esecuzione e riporta versione e stato dell'identità; su Linux e Windows dichiara che il collegamento non è implementato | 0 solo dopo una risposta valida su macOS; 1 se il daemon non risponde; 0 sullo scaffold negli altri sistemi |
| argomenti non supportati | messaggio su standard error con l'argomento rifiutato e l'uso; nessun accesso allo stato | 2 |

Qualunque altra combinazione di argomenti è rifiutata prima di toccare il file system: opzioni sconosciute, comandi sconosciuti, argomenti in più dopo `--version` o dopo `status`, comando mancante per `totum`.

## Ordine di avvio

`totum-daemon` senza argomenti esegue, nello stesso ordine del piano D3:

1. risoluzione della radice di stato dell'account dalle variabili di profilo del sistema;
2. verifica degli antenati, rifiuto dell'esecuzione elevata, creazione protetta dei soli componenti mancanti e ancoraggio della radice;
3. acquisizione del lock esclusivo su `state.lock`, senza attesa; una seconda istanza è rifiutata con `AlreadyRunning`;
4. classificazione completa di identità, registro, configurazione e backup;
5. completamento dei soli file iniziali mancanti, prima `identity.json` e poi `controllers.json`, senza riscrivere quelli presenti;
6. riclassificazione della coerenza di identità e registro;
7. apertura di `config::Store` con la coerenza aggiornata: prima esecuzione a revisione 0, caricamento normale, recupero dal backup o migrazione in avanti;
8. apertura del journal `journal.redb`, con prima esecuzione, recupero del bootstrap interrotto, ripristino del motore o migrazione dello schema;
9. su macOS, creazione e protezione di `admin.sock` nella stessa radice, con recupero del solo residuo proprio; l'evidenza `admin.sock.evidence` viene scritta subito dopo il `bind` e rimossa insieme al socket;
10. verifica finale dello stato e prontezza.

Nessun documento viene letto o scritto prima dei controlli di percorso, elevazione, ancoraggio e lock. Un rifiuto non è mai seguito dalle scritture dei passi successivi e non produce la prontezza. Lo `Store`, il journal, la radice bloccata e l'eventuale endpoint restano vivi per tutta la durata del processo.

## Output

### Prima esecuzione

Standard error, nell'ordine:

```text
totum-daemon: prima esecuzione: creato identity.json
totum-daemon: prima esecuzione: creato controllers.json
totum-daemon: prima esecuzione: journal.redb creato
totum-daemon: prima esecuzione: config.json creato alla revisione 0
totum-daemon 0.1.0 pronto: radice di stato /Users/esempio/Library/Application Support/Totum; endpoint amministrativo /Users/esempio/Library/Application Support/Totum/admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

Il percorso mostrato è quello della piattaforma; l'esempio è macOS. Su Linux e Windows la riga di prontezza nomina soltanto la radice e non contiene né l'endpoint né il limite di connessioni, perché il canale amministrativo esiste solo su macOS. La riga di prontezza arriva anche dopo la creazione del journal e, su macOS, dell'endpoint; senza quelle operazioni riuscite non c'è prontezza.

### Endpoint amministrativo residuo

Dopo un arresto non ordinato il daemon può trovare `admin.sock` rimasto da un processo morto. Il recupero è consentito soltanto se la voce è un socket dell'utente a 0600, la sonda di connessione non trova un listener, esiste l'evidenza `admin.sock.evidence` persistita alla creazione e il dispositivo e inode della voce coincidono con quelli registrati; la rimozione ricontrolla infine l'identità del socket e quella del file di evidenza effettivamente letto, rimuove anche l'evidenza e l'avvio prosegue:

```text
totum-daemon: endpoint amministrativo residuo rimosso: /Users/esempio/Library/Application Support/Totum/admin.sock
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo .../admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

Un file regolare, un collegamento, un proprietario o una modalità diversi, un altro processo in ascolto, una sonda ambigua, un socket senza evidenza, un'evidenza non valida o un'identità discordante producono un rifiuto con codice 1 e nessuna rimozione. Un'evidenza rimasta senza socket viene rimossa solo dopo la stessa lettura protetta, il limite di 128 byte e la convalida del formato: un contenuto illeggibile o estraneo resta al suo posto e blocca l'avvio, mentre un'evidenza orfana valida consente il riavvio. I dettagli e i limiti sono in [admin.md](admin.md).

### Riavvio

Una riapertura senza scritture stampa soltanto la riga di prontezza:

```text
totum-daemon 0.1.0 pronto: radice di stato /Users/esempio/Library/Application Support/Totum; endpoint amministrativo /Users/esempio/Library/Application Support/Totum/admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

### Backup inutilizzabile

Con `config.json` valido e `config.json.prev` corrotto l'avvio è consentito: il principale resta la generazione corrente e il backup non viene letto ulteriormente, riscritto, rimosso o recuperato. Prima della prontezza viene segnalato:

```text
totum-daemon: config.json.prev inutilizzabile: principale valido e backup non interpretabile (<dettaglio>); il backup non viene riparato
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo .../admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

Il dettaglio proviene dalla classificazione già eseguita sul backup, senza una seconda lettura. Un backup assente, valido o con schema precedente riservato non produce l'avviso.

### Recupero e migrazione

```text
totum-daemon: recupero: config.json ripristinato dal backup alla revisione 3 (principale corrotto)
totum-daemon: copia del principale precedente conservata come config.corrupt.<epoch>.<contatore>
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo .../admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

```text
totum-daemon: migrazione: config.json trasformato dallo schema 0 alla revisione 1 (revisione precedente 0)
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo .../admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

### Durabilità non confermata

Dopo un commit la cui voce di directory non è stata sincronizzata, la riga di prontezza è preceduta da un avviso esplicito:

```text
totum-daemon: config.json pubblicato alla revisione 1 con commit effettuato ma durabilità non confermata: <dettaglio>; non è un errore e non viene ritentato
```

Il file è pubblicato: l'operazione non è fallita e non esiste un nuovo tentativo automatico. Lo stesso avviso esiste per un file iniziale di identità o registro.

### Errore di avvio

```text
totum-daemon: avvio non riuscito: schema 2 successivo a 1 in /Users/esempio/Library/Application Support/Totum/config.json: nessuna reinterpretazione
```

Il messaggio nomina il controllo fallito e, quando disponibile, il percorso e la causa di sistema. `totum-daemon` termina con codice 1 e non stampa la prontezza. La seconda istanza produce un messaggio che nomina `state.lock` e non modifica lo stato.

### Versione e uso non valido

`totum-daemon --version`:

```text
totum-daemon 0.1.0
```

`totum --version`:

```text
totum 0.1.0
```

`totum status` con il daemon in esecuzione, su macOS:

```text
Daemon: raggiungibile
Versione del daemon: 0.1.0
Identità: non inizializzata
```

La versione è quella del processo, non della CLI. Un'identità presente stamperebbe `Identità: presente, impronta <impronta>`. Con il daemon fermo l'uscita è 1 e lo standard error contiene, per esempio:

```text
totum: stato non disponibile: endpoint amministrativo assente o non in ascolto (/Users/esempio/Library/Application Support/Totum/admin.sock): il daemon non è in esecuzione
```

Su Linux e Windows `totum status` resta lo scaffold:

```text
totum 0.1.0
Collegamento al daemon: non implementato.
Nessun controllo di raggiungibilità è eseguito in questo scaffold.
```

`totum status --json` (argomento non supportato):

```text
totum: argomenti non supportati per "status": --json
Uso: totum <status | --version>
```

## Standard output e standard error

- `totum-daemon --version` scrive la versione su standard output e nulla su standard error.
- `totum-daemon` senza argomenti scrive su standard error le segnalazioni e la prontezza; **standard output resta vuoto**.
- `totum status` su macOS scrive lo stato su standard output soltanto dopo una risposta valida; gli errori vanno su standard error e lo standard output resta vuoto.
- Un uso non valido non scrive nulla su standard output: il messaggio e l'uso vanno su standard error.
- Il processo residente non legge lo standard input.

## Terminazione

`totum-daemon` non installa gestori di segnale e non stampa un messaggio di arresto.

- Su Unix la terminazione predefinita dei segnali (per esempio `SIGTERM` o `SIGINT`) chiude il processo; il sistema operativo rilascia il lock e `state.lock` non viene cancellato né riscritto. Su macOS il file `admin.sock` resta nel filesystem e viene recuperato dal riavvio soltanto se la voce è riconosciuta come propria e senza listener.
- Su Windows la chiusura della console o del processo ha lo stesso effetto; non esiste un percorso di arresto ordinato diverso.
- Un risveglio non richiesto dell'attesa non termina il processo: l'attesa riprende.

## Codici di uscita

| Codice | Significato |
| --- | --- |
| 0 | Versione stampata, avvio riuscito (prontezza raggiunta) oppure `totum status` macOS con risposta valida. Per il processo residente è il codice dell'eventuale uscita ordinaria, non della permanenza in esecuzione |
| 1 | Avvio rifiutato o fallito prima della prontezza (percorso, elevazione, lock, classificazione, inizializzazione, recupero, migrazione, journal o endpoint), oppure `totum status` senza risposta valida: daemon assente, endpoint non in ascolto, account diverso, versione incompatibile, correlazione errata o scadenza |
| 2 | Uso non valido: comando o argomento non supportato; nessun accesso allo stato |

Una terminazione per segnale non produce un codice di uscita del processo: è il segnale a essere riportato dal sistema.

## Versione

La versione stampata è quella dei pacchetti del workspace (`0.1.0` in questa fase), non una versione di protocollo o di prodotto. Per `totum status` è la versione del daemon che risponde, non quella della CLI. Il formato è `nome versione` seguito da un fine riga, come gli strumenti Unix abituali.

## Ciò che questi comandi non fanno

- `totum-daemon` non apre porte TCP o pipe, non avvia processi e non contatta la rete. Su macOS apre soltanto il socket locale `admin.sock` nella propria radice; su Linux e Windows non apre alcun canale.
- `totum-daemon` non si registra per l'avvio automatico, non si installa e non crea un servizio di sistema. Le primitive di `totum_daemon::autostart` non sono richiamate dal binario e non esiste un comando che le esponga.
- `totum status` non legge il journal e non modifica lo stato persistito: su macOS interroga il daemon in esecuzione, sugli altri sistemi dichiara che il collegamento non è implementato. Non crea directory o file e non avvia il daemon.
- Nessun comando di pairing, diagnostica, policy, controller o adapter è disponibile; non vengono aggiunti comandi per funzionalità future.
- I percorsi reali dell'account non vanno usati nelle prove: il percorso operativo si verifica soltanto con radici temporanee.
