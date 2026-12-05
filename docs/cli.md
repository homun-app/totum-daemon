# CLI, binari e avvio del daemon

**Ambito: D1, D3 P8, D4, D5.1, D5.2, D5.3 e D10, 3 dicembre 2026; hub residente dal 4 dicembre 2026 (M2.3, AD-030); controller di prova `local-test` dal 4 dicembre 2026 (M3.1).** Descrive ciò che i due binari fanno oggi. `totum-daemon` senza argomenti inizializza lo stato per account, apre il journal e un solo endpoint amministrativo locale — socket di dominio Unix su macOS e Linux, named pipe su Windows —, apre l'hub residente e poi resta residente. Rete, installer, pairing, crittografia e servizio di sistema non esistono: nessun comando li simula. `totum` espone `status` e, da D10, i comandi locali di amministrazione e diagnostica: `controllers`, `policy`, `agents`, `autostart` e `doctor`; da M3.1 `controllers` attiva e disattiva anche il controller di prova `local-test`. L'avvio automatico è esposto da `totum autostart`, che registra o rimuove la voce per account senza attivare la sessione corrente.

## Invocazioni

| Invocazione | Effetto | Codice |
| --- | --- | --- |
| `totum-daemon --version` | stampa `totum-daemon` e la versione del pacchetto; nessun accesso allo stato | 0 |
| `totum-daemon` | risolve, verifica, ancora e blocca la radice, inizializza o recupera lo stato sotto il lock, apre il journal e, su macOS e Linux, l'endpoint amministrativo, apre l'hub residente e avvia gli adapter elencati in `adapters.json`, segnala l'esito su standard error e resta residente | 0 all'avvio riuscito; 1 se l'avvio è rifiutato |
| `totum --version` | stampa `totum` e la versione della CLI; non contatta il daemon | 0 |
| `totum status` | interroga il daemon in esecuzione su macOS, Linux e Windows e riporta versione, stato dell'identità e riepilogo dell'hub; su Windows verifica processo e token del server prima di accettare la risposta | 0 solo dopo una risposta valida; 1 se il daemon non risponde o il server non è verificato |
| `totum controllers [list|rename|grants|revoke|local-test]` | elenca i controller oppure rinomina, cambia i grant o revoca una voce sotto il lock; `local-test enable [--confirm]` e `local-test disable` attivano e disattivano il controller di prova (M3.1) | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum policy [...]` | mostra la policy oppure ne cambia un'azione o un minimo; l'allentamento richiede `--confirm` | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum agents [...]` | elenca gli adapter configurati oppure abilita il riferimento sintetico con `--confirm` | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum autostart [status|install|remove]` | stato, registrazione o rimozione dell'avvio automatico per account, senza attivare la sessione | 0; 1 se rifiutato; 2 per uso non valido |
| `totum doctor` | controlli locali in sola lettura; non crea, non applica retention e non cancella nulla | 0 se nessun controllo è in errore; 1 se almeno un controllo è in errore |
| argomenti non supportati | messaggio su standard error con l'argomento rifiutato e l'uso; nessun accesso allo stato | 2 |

Qualunque altra combinazione di argomenti è rifiutata con uscita 2 prima di toccare il file system: opzioni sconosciute, comandi sconosciuti, argomenti in più dopo `--version`, `status` o `doctor`, valori fuori formato, comando mancante per `totum`. I comandi di lettura non acquisiscono il lock; quelli di modifica lo richiedono e vengono rifiutati con uscita 1 mentre il daemon è in esecuzione.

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
9. su macOS e Linux, creazione e protezione di `admin.sock` nella stessa radice, con recupero del solo residuo proprio; l'evidenza `admin.sock.evidence` viene scritta subito dopo il `bind` e rimossa insieme al socket;
10. lettura di `adapters.json` con il lettore di D10, una sola volta: un file assente non configura alcun adapter, un file illeggibile, malformato o con un adapter non ammesso ferma l'avvio con codice 1 e un messaggio che nomina il file;
11. apertura dell'hub sul journal, passaggio a `unknown` delle sessioni non concluse di una vita precedente, primo riepilogo pubblicato e avvio del thread dell'hub, che supervisiona gli adapter: un adapter che non parte non impedisce la prontezza;
12. prontezza, senza attendere gli adapter.

Nessun documento viene letto o scritto prima dei controlli di percorso, elevazione, ancoraggio e lock. Un rifiuto non è mai seguito dalle scritture dei passi successivi e non produce la prontezza. Lo `Store`, la radice bloccata e l'eventuale endpoint restano vivi per tutta la durata del processo; il journal appartiene all'hub residente, che lo trattiene sul thread dell'hub.

### Supervisione degli adapter

Gli adapter avviati dal daemon sono quelli elencati in `adapters.json`; oggi il solo ammesso è `reference`, l'adapter sintetico di D6. Il thread dell'hub è l'unico proprietario dell'hub (AD-029): legge gli adapter, li riavvia a attesa crescente — subito al primo tentativo, poi 1, 2, 4, 8, 16, 32 secondi e 60 secondi da sette fallimenti in poi — rifà la discovery ogni 30 secondi e azzera i fallimenti di un adapter pronto da 60 secondi. Un adapter che termina, o che tradisce il contratto, viene perso: le sue sessioni non concluse passano a `unknown` finché non ridichiara il loro stato. Se una scrittura sul journal fallisce, l'hub si blocca: gli adapter vengono fermati, il thread termina e `totum status` riporta `Hub: bloccato`, mentre il daemon continua a rispondere. Il dettaglio è in [m2-hub.md](m2-hub.md) e in [AD-030](decisions.md).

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

Il percorso mostrato è quello della piattaforma; l'esempio è macOS. Su Windows la riga di prontezza nomina la named pipe `\\.\pipe\totum-admin-<SID>` e lo stesso limite di connessioni. La riga di prontezza arriva anche dopo la creazione del journal e dell'endpoint; senza quelle operazioni riuscite non c'è prontezza.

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

Il messaggio nomina il controllo fallito e, quando disponibile, il percorso e la causa di sistema. `totum-daemon` termina con codice 1 e non stampa la prontezza. La seconda istanza produce un messaggio che nomina `state.lock` e non modifica lo stato. Un `adapters.json` non leggibile o non valido, o un hub che non si apre, fermano l'avvio allo stesso modo:

```text
totum-daemon: avvio non riuscito: lettura di adapters.json fallita: adapter non validi: <dettaglio del documento non valido>
```

### Versione e uso non valido

`totum-daemon --version`:

```text
totum-daemon 0.1.0
```

`totum --version`:

```text
totum 0.1.0
```

`totum status` con il daemon in esecuzione, su macOS, Linux e Windows:

```text
Daemon: raggiungibile
Versione del daemon: 0.1.0
Identità: non inizializzata
Hub: attivo
Adapter reference: pronto, generazione 1, fallimenti consecutivi 0
Sessioni: 3, concluse 0
Sessioni input: 3
```

La versione è quella del processo, non della CLI. Un'identità presente stamperebbe `Identità: presente, impronta <impronta>`. Le righe da `Hub:` in poi compaiono dal M2.3 soltanto se il rapporto porta il riepilogo dell'hub: `Hub: bloccato` quando una scrittura ha fermato l'hub, una riga per adapter con stato `in avvio`, `pronto` o `in attesa di riavvio`, il conteggio delle sessioni e una riga per ogni stato rappresentato. Un daemon senza adapter configurati stampa `Hub: attivo` e `Sessioni: 0, concluse 0`; un rapporto senza riepilogo non aggiunge righe. Con il daemon fermo l'uscita è 1 e lo standard error contiene, per esempio:

```text
totum: stato non disponibile: endpoint amministrativo assente o non in ascolto (/Users/esempio/Library/Application Support/Totum/admin.sock): il daemon non è in esecuzione
```

Su Windows con il daemon fermo la diagnosi nomina la pipe derivata dal SID:

```text
totum: stato non disponibile: endpoint amministrativo assente o non in ascolto (\\.\pipe\totum-admin-S-1-5-21-…): il daemon non è in esecuzione
```

`totum status --json` (argomento non supportato):

```text
totum: argomenti non supportati per "status": --json
Uso: totum <status | --version>
```

### Amministrazione e diagnostica (D10)

Gli esempi seguono l'ordine dei comandi e usano una radice con un controller
già presente, una policy conservativa e nessun adapter abilitato.

```text
$ totum controllers
ctrl-1 "Telefono" active rev=1 maxClass=medium kinds=approval,input destinations=hub
```

```text
$ totum controllers grants ctrl-1 --max-class high --destinations hub --kinds approval,input
totum: conferma esplicita richiesta per l'ampliamento dei grant
$ echo $?
1
$ totum controllers grants ctrl-1 --max-class high --destinations hub --kinds approval,input --confirm
grant: controller ctrl-1 con revisione 2.
```

Un rifiuto non modifica il registro e non pubblica eventi; ogni modifica
applicata pubblica `controllerChanged` nel journal della radice. La revoca non
richiede conferma:

```text
$ totum controllers revoke ctrl-1
revoca: controller ctrl-1 con revisione 3.
```

Il controller di prova `local-test` (M3.1) ha nome e grant fissi: si attiva e
si disattiva, non si rinomina e non si cambia. L'abilitazione è un ampliamento
e richiede `--confirm`:

```text
$ totum controllers local-test enable
totum: conferma esplicita richiesta per l'abilitazione del controller local-test
$ totum controllers local-test enable --confirm
abilitazione: controller local-test con revisione 1.
$ totum controllers
local-test "Prova locale" active rev=1 maxClass=high kinds=approval,input destinations=hub
$ totum controllers local-test enable
abilitazione: nessuna modifica per local-test.
$ totum controllers local-test disable
disabilitazione: controller local-test con revisione 2.
$ totum controllers local-test enable --confirm
abilitazione: controller local-test con revisione 3.
$ totum controllers grants local-test --max-class low --confirm
totum: i grant di local-test sono fissi: si abilita e si disabilita con `totum controllers local-test`
```

La voce, una volta disabilitata, torna attiva soltanto con `enable`; è
l'unico controller per cui è consentito, perché la sua identità è l'account
stesso. `controllers revoke local-test` equivale a `disable`. Le due voci
seguono la regola di D10: daemon fermo e stato inizializzato.

```text
$ totum policy
policy.json:
minimo approvazioni: high
minimo input: high
$ totum policy --minimum approval --class low
totum: conferma esplicita richiesta per l'allentamento della policy
$ totum policy --minimum approval --class low --confirm
Policy aggiornata.
$ totum policy --minimum approval --class high
Policy aggiornata.
$ totum policy --minimum approval --class high
Policy invariata.
```

```text
$ totum agents
Nessun adapter configurato.
linked e controllable non sono disponibili in D10.
$ totum agents --enable-adapter /percorso/totum-reference-adapter
totum: conferma esplicita richiesta per l'abilitazione di un adapter
$ totum agents --enable-adapter /percorso/totum-reference-adapter --confirm
Adapter reference abilitato, revisione 1.
$ totum agents
reference configured program=/percorso/totum-reference-adapter
linked e controllable non sono disponibili in D10.
```

```text
$ totum autostart status
Absent
$ totum autostart install
Avvio automatico registrato verso /percorso/del/binario/totum.
Durabilità: Synced
$ totum autostart remove
Avvio automatico rimosso.
Durabilità: Synced
```

`install` non attiva la sessione: la presenza della registrazione non dimostra
che il daemon sia attivo o che partirà. Su un sistema senza systemd lo stato è
`Unavailable` e la registrazione è rifiutata.

```text
$ totum doctor
[ok] radice: modo: 700
[ok] state.lock: modo: 600
[ok] identity.json: modo: 600
[ok] controllers.json: modo: 600
[ok] journal.redb: modo: 600
[nota] admin.sock: assente
[nota] log: 0 file, 0 byte
[nota] avvio automatico: non registrato
[nota] archivio: nessun archivio delle chiavi in D10: la verifica appartiene a D11
```

Il referto non acquisisce il lock e non scrive nulla: può essere eseguito
mentre il daemon è in esecuzione. Un controllo in `errore` produce uscita 1. La
descrizione completa dei formati, delle conferme e degli eventi è in
[administration.md](administration.md).

## Standard output e standard error

- `totum-daemon --version` scrive la versione su standard output e nulla su standard error.
- `totum-daemon` senza argomenti scrive su standard error le segnalazioni e la prontezza; **standard output resta vuoto**.
- `totum status` su macOS, Linux e Windows scrive lo stato su standard output soltanto dopo una risposta valida; gli errori vanno su standard error e lo standard output resta vuoto.
- Un uso non valido non scrive nulla su standard output: il messaggio e l'uso vanno su standard error.
- Il processo residente non legge lo standard input.
- I comandi di D10 scrivono l'esito o il referto su standard output; le diagnosi di rifiuto vanno su standard error. `doctor` scrive il referto su standard output anche quando contiene controlli in errore, e in quel caso esce con 1.

## Terminazione

`totum-daemon` non installa gestori di segnale e non stampa un messaggio di arresto.

- Su Unix la terminazione predefinita dei segnali (per esempio `SIGTERM` o `SIGINT`) chiude il processo; il sistema operativo rilascia il lock e `state.lock` non viene cancellato né riscritto. Su macOS e Linux il file `admin.sock` resta nel filesystem e viene recuperato dal riavvio soltanto se la voce è riconosciuta come propria e senza listener.
- Su Windows la chiusura della console o del processo ha lo stesso effetto; non esiste un percorso di arresto ordinato diverso.
- Gli adapter avviati dal daemon non ricevono un arresto ordinato: alla morte del daemon vedono chiudersi il proprio canale. Al riavvio le loro sessioni non concluse passano a `unknown` finché l'adapter non ne ridichiara lo stato.
- Un risveglio non richiesto dell'attesa non termina il processo: l'attesa riprende.

## Codici di uscita

| Codice | Significato |
| --- | --- |
| 0 | Versione stampata, avvio riuscito (prontezza raggiunta), `totum status` con risposta valida oppure un comando D10 applicato o invariato. Per il processo residente è il codice dell'eventuale uscita ordinaria, non della permanenza in esecuzione |
| 1 | Avvio rifiutato o fallito prima della prontezza (percorso, elevazione, lock, classificazione, inizializzazione, recupero, migrazione, journal, endpoint, `adapters.json` o hub), `totum status` senza risposta valida oppure un comando D10 rifiutato: lock occupato dal daemon, conferma mancante, documento invalido, schema futuro o errore di scrittura. `totum doctor` esce con 1 se almeno un controllo è in errore |
| 2 | Uso non valido: comando o argomento non supportato, valore fuori formato o conferma senza modifica; nessun accesso allo stato |

Una terminazione per segnale non produce un codice di uscita del processo: è il segnale a essere riportato dal sistema.

## Versione

La versione stampata è quella dei pacchetti del workspace (`0.1.0` in questa fase), non una versione di protocollo o di prodotto. Per `totum status` è la versione del daemon che risponde, non quella della CLI. Il formato è `nome versione` seguito da un fine riga, come gli strumenti Unix abituali.

## Ciò che questi comandi non fanno

- `totum-daemon` non apre porte TCP e non contatta la rete. Su macOS e Linux apre soltanto il socket locale `admin.sock` nella propria radice; su Windows soltanto la named pipe locale derivata dal SID. Avvia come processi figli soltanto gli adapter elencati in `adapters.json`, con la sola `SystemRoot` nell'ambiente su Windows e senza shell.
- `totum-daemon` non si registra per l'avvio automatico, non si installa e non crea un servizio di sistema. Le primitive di `totum_daemon::autostart` non sono richiamate dal binario e non esiste un comando che le esponga.
- `totum status` non legge il journal e non modifica lo stato persistito: interroga il daemon in esecuzione su tutte e tre le piattaforme. Non crea directory o file e non avvia il daemon.
- `totum controllers`, `policy` e `agents` leggono o modificano soltanto il registro, la policy e gli adapter elencati nella radice dell'account; non aggiungono controller associati, non abilitano adapter di prodotto e non aprono canali. L'unica voce che `controllers` crea è il controller di prova `local-test`, a nome e grant fissi. Le modifiche richiedono che il daemon sia fermo.
- `totum autostart` scrive o rimuove soltanto la voce di avvio automatico per account; non attiva la sessione, non esegue strumenti di sistema e non avvia il daemon.
- `totum doctor` è in sola lettura: non crea file, non applica retention, non cancella log e non ripara nulla.
- Pairing, identità crittografica, chiavi e cancellazione legata all'identità non hanno comandi; non vengono aggiunti comandi per funzionalità future.
- I percorsi reali dell'account non vanno usati nelle prove: il percorso operativo si verifica soltanto con radici temporanee.
