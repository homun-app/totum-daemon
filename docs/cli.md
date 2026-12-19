# CLI, binari e avvio del daemon

**Ambito: D1, D3 P8, D4, D5.1, D5.2, D5.3 e D10, 3 dicembre 2026; hub residente dal 4 dicembre 2026 (M2.3, AD-030); controller di prova `local-test` dal 4 dicembre 2026 (M3.1); endpoint del controller dal 5 dicembre 2026 (M3.2, AD-032), su Windows dal 5 dicembre 2026 (M3.3, AD-033); archivio delle chiavi e azzeramento dell'identità dall'11 dicembre 2026 (D11, AD-039); trasporto del canale del controller dall'11 dicembre 2026 (D13 P1, AD-041); ascolto del canale nel residente dal 12 dicembre 2026 (D13 P5, AD-045); finestra di pairing nel residente dal 13 dicembre 2026 (D12 P6, AD-046); porta del canale TLS nel QR dal 13 dicembre 2026 (D12 P7, AD-047); avvio e arresto ordinato dal 16 dicembre 2026 (D15, AD-051); log del daemon dal 18 dicembre 2026 (D16, AD-058); progetti consentiti e azioni dei controller dal 18 dicembre 2026 (N2, AD-059).** Descrive ciò che i due binari fanno oggi. `totum-daemon` senza argomenti inizializza lo stato per account, apre il journal e un solo endpoint amministrativo locale — socket di dominio Unix su macOS e Linux, named pipe su Windows —, apre l'hub residente e poi resta residente; se il controller di prova `local-test` è attivo con i grant fissi, apre anche l'endpoint del controller — `controller.sock` su macOS e Linux, la named pipe `\\.\pipe\totum-controller-<SID>` su Windows —. Rete persistente, installer, pairing su rete non locale, client mobile, prova di possesso e servizio di sistema non esistono: nessun comando li simula; durante una finestra di pairing aperta il residente ascolta due porte effimere per il controller (D12 P6). Il canale del controller è collegato al residente da D13 P5: il daemon legge `channel.json` all'avvio e apre il listener TLS soltanto se il canale è acceso, altrimenti non apre porte; la finestra di pairing di D12 P6 è l'unica altra eccezione e dura al massimo 120 secondi. `totum` espone `status` e, da D10, i comandi locali di amministrazione e diagnostica: `controllers`, `policy`, `agents`, `autostart` e `doctor`; da D15 `daemon start` avvia il daemon staccato dal terminale e `daemon stop` ne chiede l'arresto ordinato; da D16 `log` legge il log del daemon, dal canale amministrativo con il daemon acceso e dalla radice quando è fermo; da M3.1 `controllers` attiva e disattiva anche il controller di prova `local-test`; da M3.2 `watch`, `decide` e `reply` parlano con quel controller sull'endpoint locale, su macOS e Linux, e dal M3.3 anche su Windows. L'avvio automatico è esposto da `totum autostart`, che registra — da D15 `totum-daemon`, non più la CLI — o rimuove la voce per account senza attivare la sessione corrente; da D13 P1 `totum channel` legge, accende e spegne la configurazione dell'ascolto, che vale dal prossimo avvio; da N2 `totum projects` legge e modifica l'elenco delle cartelle in cui un telefono può avviare un agente e `controllers grants --actions` concede l'azione `startSession`.

## Invocazioni

| Invocazione | Effetto | Codice |
| --- | --- | --- |
| `totum-daemon --version` | stampa `totum-daemon` e la versione del pacchetto; nessun accesso allo stato | 0 |
| `totum-daemon` | risolve, verifica, ancora e blocca la radice, inizializza o recupera lo stato sotto il lock, apre il journal e l'endpoint amministrativo e — con `local-test` attivo e con i grant fissi — l'endpoint del controller, apre l'hub residente e avvia gli adapter elencati in `adapters.json`, segnala l'esito su standard error e resta residente | 0 all'avvio riuscito; 1 se l'avvio è rifiutato |
| `totum --version` | stampa `totum` e la versione della CLI; non contatta il daemon | 0 |
| `totum status` | interroga il daemon in esecuzione su macOS, Linux e Windows e riporta versione, stato dell'identità e riepilogo dell'hub; su Windows verifica processo e token del server prima di accettare la risposta | 0 solo dopo una risposta valida; 1 se il daemon non risponde o il server non è verificato |
| `totum daemon start` | se un daemon risponde a `getStatus` dichiara che è già in esecuzione; altrimenti avvia `totum-daemon` dalla stessa directory della CLI, senza `PATH` né variabili d'ambiente, staccato dal terminale e ne attende la prontezza con `getStatus` (D15) | 0 se il daemon è già in esecuzione o risponde entro 15 secondi; 1 se `totum-daemon` manca accanto alla CLI, il processo esce prima della prontezza, la scadenza passa o l'endpoint dà una risposta non valida; 2 per uso non valido |
| `totum daemon stop` | se nessun daemon risponde dichiara che non è in esecuzione; altrimenti invia `shutdown`, attende `shutdownAccepted` e poi che l'endpoint smetta di rispondere (D15) | 0 se nessun daemon era in esecuzione oppure l'endpoint smette di rispondere entro 15 secondi; 1 se l'endpoint dà una risposta non valida, l'arresto non è accettato o il daemon risponde ancora dopo 15 secondi; 2 per uso non valido |
| `totum identity [status]` | mostra stato dell'identità, archivio delle chiavi e protezione ridotta; non crea né modifica nulla (D11) | 0; 1 se identità o archivio sono inutilizzabili; 2 per uso non valido |
| `totum identity reset --confirm` | azzera l'identità sotto il lock esclusivo: registro vuoto, nuova epoca del journal, log cancellati, chiave nuova (D11) | 0 se applicato; 1 se rifiutato (conferma, lock occupato, identità mai inizializzata, stato inutilizzabile); 2 per uso non valido |
| `totum controllers [list|rename|grants|revoke|local-test]` | elenca i controller — con le azioni concesse, dal N2 — oppure rinomina, cambia i grant o revoca una voce sotto il lock; `grants --actions startSession` concede un'azione e richiede `--confirm` (N2); `local-test enable [--confirm]` e `local-test disable` attivano e disattivano il controller di prova (M3.1) | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum pair [cancel|recover --pairing-id <hex> --nonce <hex>]` | apre la finestra di pairing sul daemon residente e la serve come console (QR, codice breve, conferma su `/dev/tty`); con il daemon fermo guida la cerimonia a stdio di D12; `cancel` annulla una finestra aperta e `recover` serve l'esito in sola lettura | 0 se confermato, annullato o servito; 1 se rifiutato, scaduto o in errore; 2 per uso non valido |
| `totum channel [status]` | mostra la configurazione dell'ascolto del canale, in sola lettura e senza creare la radice (D13 P1) | 0; 1 se il documento è inutilizzabile; 2 per uso non valido |
| `totum channel enable --confirm [--port <n>]` | accende l'ascolto sotto il lock esclusivo, con porta 1024–65535 e valore corrente conservato se `--port` manca (D13 P1) | 0 se applicato; 1 se rifiutato; 2 per uso non valido |
| `totum channel disable` | spegne l'ascolto sotto il lock esclusivo, conservando la porta (D13 P1) | 0 se applicato; 1 se rifiutato; 2 per uso non valido |
| `totum watch [--json] [--once]` | sessioni e richieste del controller di prova: lo snapshot e poi lo stream dal vivo (M3.2, M3.3) | 0; 2 uso errato; 3 daemon non raggiungibile o `local-test` non abilitato |
| `totum decide <sessione> <richiesta> approve|reject [--reason <testo>] [--confirm]` | decide una richiesta di approvazione (M3.2, M3.3) | 0 riuscito; 1 rifiutato o negato; 2 uso errato; 3 non raggiungibile; 4 esito sconosciuto |
| `totum reply <sessione> <richiesta> <testo> [--confirm]` | risponde a una richiesta di input (M3.2, M3.3) | 0 riuscito; 1 rifiutato o negato; 2 uso errato; 3 non raggiungibile; 4 esito sconosciuto |
| `totum projects [list]` | elenca le cartelle in cui un telefono con l'azione `startSession` può avviare un agente, con identificativo, etichetta e percorso; dal daemon in esecuzione (N7) oppure, da fermo, con una lettura senza lock che non crea nulla (N2) | 0; 1 se il documento è inutilizzabile o il daemon rifiuta; 2 per uso non valido |
| `totum projects add <percorso> [--label <testo>] [--confirm]` | aggiunge una cartella assoluta ed esistente, salvata col percorso canonico; è un ampliamento e richiede `--confirm`; con il daemon in esecuzione ha effetto subito (N7), altrimenti vale dal prossimo avvio (N2) | 0 se applicato o già presente; 1 se rifiutato (conferma, lock occupato, cartella o etichetta non valide); 2 per uso non valido |
| `totum projects remove <projectId>` | toglie una cartella dall'elenco senza conferma; un identificativo assente non è un errore; con il daemon in esecuzione ha effetto subito (N7) | 0 se applicato o assente; 1 se rifiutato; 2 per uso non valido |
| `totum policy [...]` | mostra la policy oppure ne cambia un'azione o un minimo; l'allentamento richiede `--confirm` | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum agents [...]` | elenca gli adapter configurati oppure abilita `reference` (schema 1) oppure `claude-code`, `zcode` o `gemini-cli` (schema 2, `agents enable`) con `--confirm`; `agents disable <nome>` toglie una voce senza conferma (AD-054) | 0 se applicato o invariato; 1 se rifiutato; 2 per uso non valido |
| `totum autostart [status|install|remove]` | stato, registrazione o rimozione dell'avvio automatico per account, senza attivare la sessione; `install` registra `totum-daemon` dalla stessa directory della CLI (D15) | 0; 1 se rifiutato oppure se `totum-daemon` manca accanto alla CLI; 2 per uso non valido |
| `totum doctor` | controlli locali in sola lettura; non crea, non applica retention e non cancella nulla | 0 se nessun controllo è in errore; 1 se almeno un controllo è in errore |
| `totum log [--limit <n>] [--level info\|warn\|error] [--json]` | legge il log del daemon (D16): dal canale amministrativo con `readLog` quando il daemon risponde, altrimenti dalla radice di stato sotto il lock esclusivo | 0 se il log è letto, anche vuoto; 1 se il log non è disponibile o leggibile, se il daemon risponde senza una risposta valida o se il lock è occupato; 2 per uso non valido |
| argomenti non supportati | messaggio su standard error con l'argomento rifiutato e l'uso; nessun accesso allo stato | 2 |

Qualunque altra combinazione di argomenti è rifiutata con uscita 2 prima di toccare il file system: opzioni sconosciute, comandi sconosciuti, argomenti in più dopo `--version`, `status` o `doctor`, qualunque cosa diversa da `start` e `stop` dopo `daemon`, valori fuori formato, comando mancante per `totum`. Per `decide` e `reply` sono usi errati anche un argomento posizionale in più o in meno, `--reason` senza `reject`, un'opzione ripetuta e un motivo o un testo fuori dai limiti del contratto; per `log` sono usi errati `--limit` fuori da 1–500, `--level` diverso da `info`, `warn` ed `error` e `--json` con un valore. I comandi di lettura non acquisiscono il lock; fanno eccezione `log` con il daemon fermo, che legge sotto il lock esclusivo come una modifica, e quelli di modifica lo richiedono e vengono rifiutati con uscita 1 mentre il daemon è in esecuzione, salvo `controllers revoke`, che da D14 passa dal daemon. Ogni modifica applicata a daemon fermo è scritta nel log del daemon come `admin.changed` (D16). Con il daemon fermo `pair` e `pair cancel` acquisiscono il lock esclusivo per l'intera cerimonia o per l'annullamento, mentre `pair recover` è una lettura senza lock e senza transizioni; con il residente vivo `pair` parla soltanto il canale amministrativo e non prende il lock. `watch`, `decide` e `reply` hanno gli stessi messaggi e codici di uscita sui tre sistemi.

## Ordine di avvio

`totum-daemon` senza argomenti esegue, nello stesso ordine del piano D3:

1. risoluzione della radice di stato dell'account dalle variabili di profilo del sistema;
2. verifica degli antenati, rifiuto dell'esecuzione elevata, creazione protetta dei soli componenti mancanti e ancoraggio della radice;
3. acquisizione del lock esclusivo su `state.lock`, senza attesa; una seconda istanza è rifiutata con `AlreadyRunning`;
4. classificazione completa di identità, registro, configurazione e backup;
5. completamento dei soli file iniziali mancanti, nell'ordine `keys.json`, `identity.json` e `controllers.json`, senza riscrivere quelli presenti; l'identità schema 1 viene migrata a schema 2 e un'identità schema 2 senza archivio è un rifiuto, mai una rigenerazione;
6. riclassificazione della coerenza di identità e registro;
7. apertura di `config::Store` con la coerenza aggiornata: prima esecuzione a revisione 0, caricamento normale, recupero dal backup o migrazione in avanti;
8. apertura del log `daemon.log` (D16): la retention di AD-021 è applicata, l'arresto inatteso dell'esecuzione precedente — l'ultimo record del daemon non è `daemon.stopped` — è scritto come `daemon.unclean_stop` e un thread dedicato prende il log per tutta la vita del processo. Un'apertura che fallisce — un oggetto estraneo con un nome riservato, protezioni errate — non ferma l'avvio: il daemon gira senza log, lo dichiara su standard error prima della prontezza e `totum status` e `totum log` lo riportano;
9. apertura del journal `journal.redb`, con prima esecuzione, recupero del bootstrap interrotto, ripristino del motore o migrazione dello schema;
10. creazione e protezione dell'endpoint amministrativo: su macOS e Linux `admin.sock` nella stessa radice, con recupero del solo residuo proprio e con l'evidenza `admin.sock.evidence` scritta subito dopo il `bind` e rimossa insieme al socket; su Windows la prima istanza della named pipe `\\.\pipe\totum-admin-<SID>`, esclusiva e con la DACL protetta dell'account (D5.3);
11. lettura di `controllers.json` una sola volta (M3.2, M3.3): se la voce `local-test` è attiva con nome e grant fissi, creazione e protezione dell'endpoint del controller con le stesse primitive — `controller.sock` e la sua evidenza `controller.sock.evidence` su macOS e Linux, la prima istanza della named pipe `\\.\pipe\totum-controller-<SID>` su Windows —; altrimenti nessun endpoint del controller, e una voce attiva ma alterata è soltanto segnalata su standard error. Un registro illeggibile o un endpoint del controller non creato fermano l'avvio con codice 1;
12. lettura di `adapters.json` con il lettore di D10, una sola volta: un file assente non configura alcun adapter, un file illeggibile, malformato o con un adapter non ammesso ferma l'avvio con codice 1 e un messaggio che nomina il file; da N2 (AD-059) `projects.json` è letto subito dopo, con lo stesso lettore dell'amministrazione e la stessa regola: un file assente è un elenco vuoto, un documento presente ma inutilizzabile o di schema futuro ferma l'avvio con codice 1 e un messaggio che nomina il file, e nulla viene riparato;
13. apertura dell'hub sul journal, registrazione di `local-test` nell'hub se l'endpoint del controller esiste, passaggio a `unknown` delle sessioni non concluse di una vita precedente, primo riepilogo pubblicato, avvio del thread dell'hub, che supervisiona gli adapter e serve le richieste dell'endpoint del controller sui tre sistemi, e del servizio dell'endpoint del controller — su Windows con la creazione delle altre istanze della pipe, che se fallisce ferma l'avvio con codice 1 —: un adapter che non parte non impedisce la prontezza;
14. prontezza, senza attendere gli adapter: `daemon.started` è scritto nel log come primo record dell'esecuzione, subito prima della riga di prontezza, e da lì il thread dell'hub comincia a supervisionare.

Nessun documento viene letto o scritto prima dei controlli di percorso, elevazione, ancoraggio e lock. Un rifiuto non è mai seguito dalle scritture dei passi successivi e non produce la prontezza. Lo `Store`, la radice bloccata e gli endpoint restano vivi per tutta la durata del processo; il journal appartiene all'hub residente, che lo trattiene sul thread dell'hub; il log appartiene al processo e si chiude con lui.

### Supervisione degli adapter

Gli adapter avviati dal daemon sono quelli elencati in `adapters.json` con un nome ammesso: `reference`, l'adapter sintetico di D6, dal M7.1 (schema 2) `claude-code` e da AD-049 `zcode`, i cui sorgenti restano privati, e dal N4 (AD-059) `gemini-cli`, l'adapter ACP di AD-056 che avvia sessioni per conto di un controller. Il thread dell'hub è l'unico proprietario dell'hub (AD-029): legge gli adapter, li riavvia a attesa crescente — subito al primo tentativo, poi 1, 2, 4, 8, 16, 32 secondi e 60 secondi da sette fallimenti in poi — rifà la discovery ogni 30 secondi e azzera i fallimenti di un adapter pronto da 60 secondi. Un adapter che termina, o che tradisce il contratto, viene perso: le sue sessioni non concluse passano a `unknown` finché non ridichiara il loro stato. Se una scrittura sul journal fallisce, l'hub si blocca: gli adapter vengono fermati, il thread termina e `totum status` riporta `Hub: bloccato`, mentre il daemon continua a rispondere. Il dettaglio è in [m2-hub.md](m2-hub.md) e in [AD-030](decisions.md).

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

### Endpoint del controller (M3.2, M3.3)

Se la voce `local-test` del registro è attiva con nome e grant fissi, l'avvio crea l'endpoint del controller e lo dichiara prima della riga di prontezza. Su macOS e Linux è `controller.sock` con la sua evidenza, nella stessa radice e subito dopo `admin.sock`:

```text
totum-daemon: endpoint del controller /Users/esempio/Library/Application Support/Totum/controller.sock (al massimo 4 connessioni contemporanee); controller local-test attivo
totum-daemon 0.1.0 pronto: radice di stato ...; endpoint amministrativo .../admin.sock (al massimo 8 connessioni contemporanee); nessun listener di rete
```

Su Windows (M3.3) è la named pipe `\\.\pipe\totum-controller-<SID>`, con lo stesso formato di riga; la riga di prontezza nomina la pipe amministrativa:

```text
totum-daemon: endpoint del controller \\.\pipe\totum-controller-S-1-5-21-… (al massimo 4 connessioni contemporanee); controller local-test attivo
totum-daemon 0.1.0 pronto: radice di stato C:\Users\esempio\AppData\Local\TotumDaemon; endpoint amministrativo \\.\pipe\totum-admin-S-1-5-21-… (al massimo 8 connessioni contemporanee); nessun listener di rete
```

Sui tre sistemi una voce `local-test` attiva ma con nome o grant diversi da quelli fissi non crea l'endpoint ed è segnalata con la stessa riga. Su Windows un nome della pipe già occupato — un altro daemon dello stesso account con `local-test` attivo — ferma l'avvio con codice 1, senza prontezza e senza rimuovere nulla, come per la pipe amministrativa. Il resto di questa sezione vale per i socket di macOS e Linux.

Il residuo di un arresto non ordinato si recupera con la stessa regola dell'endpoint amministrativo, ciascuno con la propria evidenza:

```text
totum-daemon: endpoint del controller residuo rimosso: /Users/esempio/Library/Application Support/Totum/controller.sock
```

Una voce `local-test` attiva ma con nome o grant diversi da quelli fissi — si ottiene soltanto scrivendo `controllers.json` a mano — non crea l'endpoint ed è segnalata; il daemon parte e resta utilizzabile:

```text
totum-daemon: controller local-test: grant diversi da quelli fissi nel registro; l'endpoint del controller non è creato; ripristina la voce con `totum controllers local-test enable --confirm` e riavvia il daemon
```

Una voce estranea al posto di `controller.sock`, un socket senza evidenza o con un'evidenza non riconoscibile fermano l'avvio con codice 1 e nessuna prontezza, senza rimozione:

```text
totum-daemon: avvio non riuscito: apertura dell'endpoint del controller fallita: endpoint del controller inatteso (/Users/esempio/Library/Application Support/Totum/controller.sock): tipo della voce Regular, atteso un socket locale; nessuna rimozione
```

Con `local-test` disabilitato la voce estranea non ferma il daemon, perché l'endpoint del controller non viene creato.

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

Il messaggio nomina il controllo fallito e, quando disponibile, il percorso e la causa di sistema. `totum-daemon` termina con codice 1 e non stampa la prontezza. La seconda istanza produce un messaggio che nomina `state.lock` e non modifica lo stato. Un `adapters.json` non leggibile o non valido, un `projects.json` inutilizzabile o di schema futuro (N2) o un hub che non si apre, fermano l'avvio allo stesso modo:

```text
totum-daemon: avvio non riuscito: lettura di adapters.json fallita: adapter non validi: <dettaglio del documento non valido>
```

```text
totum-daemon: avvio non riuscito: lettura di projects.json fallita: progetti non validi: <dettaglio del documento non valido>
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
Identità: presente, impronta 0123456789abcdef
Hub: attivo
Adapter reference: pronto, generazione 1, fallimenti consecutivi 0
Sessioni: 3, concluse 0
Sessioni input: 3
```

La versione è quella del processo, non della CLI. Dal D11 la prima esecuzione crea l'archivio delle chiavi, quindi il daemon reale stampa `Identità: presente, impronta <impronta>`; `Identità: non inizializzata` compare soltanto per un daemon con identità assente o schema 1 senza archivio. Le righe da `Hub:` in poi compaiono dal M2.3 soltanto se il rapporto porta il riepilogo dell'hub: `Hub: bloccato` quando una scrittura ha fermato l'hub, una riga per adapter con stato `in avvio`, `pronto` o `in attesa di riavvio`, il conteggio delle sessioni e una riga per ogni stato rappresentato. Un daemon senza adapter configurati stampa `Hub: attivo` e `Sessioni: 0, concluse 0`; un rapporto senza riepilogo non aggiunge righe. Con il daemon fermo l'uscita è 1 e lo standard error contiene, per esempio:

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

### Avvio e arresto del daemon (D15)

`totum daemon start` e `totum daemon stop` parlano con il daemon come `totum status`, sul canale amministrativo dei tre sistemi:

```text
$ totum daemon start
Daemon avviato (pid 4242).
$ totum daemon start
Il daemon è già in esecuzione.
$ totum daemon stop
Daemon fermato.
$ totum daemon stop
Il daemon non è in esecuzione.
```

`start` avvia soltanto `totum-daemon` (`totum-daemon.exe` su Windows) dalla stessa directory di questo eseguibile: il percorso nasce da `current_exe()`, e nessuna variabile d'ambiente, nessun `PATH` e nessuna directory di lavoro entra nella ricerca. Il processo è avviato senza argomenti, con i tre flussi su null e staccato dal terminale — su Unix in un nuovo gruppo di processi, così Ctrl-C nella CLI non lo raggiunge; su Windows con `DETACHED_PROCESS` e `CREATE_NEW_PROCESS_GROUP` — e la prontezza è attesa interrogando `getStatus` ogni 100 millisecondi fino a 15 secondi. Dopo l'uscita della CLI il processo non è atteso: su Unix l'orfano è adottato dal sistema. Se `totum-daemon` manca, nulla è avviato:

```text
$ totum daemon start
totum: totum-daemon non trovato accanto a questo eseguibile: cercato /percorso/del/binario/totum-daemon (nessun PATH né variabile d'ambiente è consultato)
```

Se il processo avviato esce prima di rispondere, il comando ne riporta il codice d'uscita e come avere la diagnosi: lo standard error del daemon è su null e non passa alla CLI, mentre `totum doctor` legge lo stesso stato:

```text
$ totum daemon start
totum: /percorso/del/binario/totum-daemon è terminato prima di diventare pronto (codice 1); per la diagnosi esegui `/percorso/del/binario/totum-daemon` in primo piano oppure `totum doctor`
```

Oltre i 15 secondi l'uscita è 1 e il processo avviato non viene ucciso:

```text
$ totum daemon start
totum: totum-daemon (pid 4242) non risponde a `getStatus` entro 15 secondi ed è lasciato in esecuzione; controlla con `totum status` oppure `totum doctor`
```

`stop` invia `shutdown` al daemon che risponde, attende `shutdownAccepted` e poi che l'endpoint smetta di rispondere, interrogandolo ogni 100 millisecondi fino a 15 secondi. Un endpoint che c'è ma non dà una risposta valida — un'altra versione, un processo estraneo, una scadenza — non è né un daemon in esecuzione né un daemon fermo: entrambi i comandi escono con 1 e la diagnosi, senza avviare né fermare nulla, perché in quello stato sarebbe il daemon stesso a rifiutare l'avvio:

```text
$ totum daemon stop
totum: canale amministrativo non disponibile: correlazione della risposta assente o diversa
```

Se dopo `shutdownAccepted` l'endpoint risponde ancora a `getStatus` oltre 15 secondi, l'uscita è 1 e la diagnosi lo dichiara. L'arresto ordinato del processo è descritto in [d15-service.md](d15-service.md).

### Log del daemon (D16)

Da D16 ([AD-058](decisions.md#ad-056--log-del-daemon-residente-d16)) il daemon residente scrive i propri eventi nel log redatto di D10 — `daemon.log` nella radice di stato, con la retention di AD-021 — e `totum log` lo legge. Specifica e tabella dei codici: [d16-log.md](d16-log.md).

```text
$ totum log
09:12:01 UTC  info  daemon.started
09:12:01 UTC  info  adapter.started  adapter=reference
09:12:01 UTC  info  adapter.ready  adapter=reference
09:12:39 UTC  warn  adapter.exited  adapter=reference
09:12:39 UTC  warn  adapter.backoff  adapter=reference
09:12:40 UTC  info  adapter.started  adapter=reference
09:12:40 UTC  info  adapter.ready  adapter=reference
$ totum log --level warn
09:12:39 UTC  warn  adapter.exited  adapter=reference
09:12:39 UTC  warn  adapter.backoff  adapter=reference
$ totum log --limit 2
09:12:40 UTC  info  adapter.started  adapter=reference
09:12:40 UTC  info  adapter.ready  adapter=reference
Elenco accorciato: il log conserva altri record.
$ totum log --json
{"records":[{"timestampMs":1766034721000,"level":"info","code":"daemon.started"}],"truncated":false}
```

- Una riga per record: l'ora in **UTC** — il fuso locale richiederebbe una libreria o primitive di sistema fuori perimetro, e `--json` porta il tempo esatto in millisecondi —, il livello, il codice e gli identificativi opachi come `nome=valore` (`adapter`, `controller`, `session`, `request`, `project`), separati da spazi. Un log vuoto stampa `Nessun record.`; `--json` stampa il corpo `logRecords` del contratto, con `records` e `truncated`;
- `--limit` è da 1 a 500 e vale 200: sono gli ultimi record. `--level` è `info`, `warn` oppure `error` e vale `info`: il filtro è applicato prima del limite. Quando il log conserva altri record che non sono stati elencati, il formato testo lo dichiara con `Elenco accorciato: il log conserva altri record.` e il JSON con `truncated` vero;
- con il daemon in esecuzione la lettura passa dal canale amministrativo (`readLog`, [admin.md](admin.md#lettura-del-log-d16)); quando il daemon non risponde, la CLI apre il log sotto il lock esclusivo della radice e lo chiude, come una modifica. Se un altro processo detiene il lock, l'uscita è 1 con `log non leggibile: radice non disponibile: … (il daemon è in esecuzione?)`. Senza radice di stato non viene creato nulla;
- se il daemon gira senza log — un oggetto estraneo occupa il nome riservato `daemon.log` — `totum log` esce con 1 e `log non disponibile (logUnavailable): …`, `totum status` riporta `log` `unavailable` nel rapporto e il daemon scrive `totum-daemon: log non disponibile: …` su standard error prima della prontezza. A daemon fermo lo stesso oggetto rende la lettura impossibile, con uscita 1, e non viene mai toccato;
- ogni modifica applicata a daemon fermo da `controllers`, `policy`, `agents`, `projects` e `channel` è scritta nello stesso log come `admin.changed`, con l'identificativo dell'adapter, del controller o — da N2 — del progetto quando c'è: una traccia di chi ha cambiato cosa, senza percorsi né contenuti. Una modifica identica a quella già in vigore non lascia traccia; una scrittura del log che fallisce è segnalata su standard error e non cambia l'esito del comando, che resta applicato. `pair` a stdio con il daemon fermo non è una modifica amministrativa e non lascia record: nel log compaiono soltanto gli eventi della finestra servita dal residente;
- il log non contiene testo libero, percorsi, nomi di telefono, porte né impronte: ogni record ha un livello, un codice della tabella di D16 e al più un identificativo opaco della tabella chiusa degli adapter o del registro dei controller. `totum doctor` continua a non scrivere né cancellare nulla e la sua riga `log` resta com'è.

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

Da D14 (AD-050, [d14-admin.md](d14-admin.md)) `totum controllers [list]` e
`totum controllers revoke <id>` parlano con il daemon quando è in esecuzione,
sul canale amministrativo: l'elenco aggiunge l'impronta della chiave fissata
dal pairing e la revoca chiude entro circa un secondo la connessione del
controller sul canale TLS. Con il daemon fermo i due comandi leggono e scrivono
il registro su disco come prima. Rinomina, grant e `local-test` restano comandi
a daemon fermo; `controllers revoke local-test` con il daemon acceso è rifiutato
con `Unsupported`.

```text
$ totum controllers
1f2e3d4c5b6a79881f2e3d4c5b6a7988 "Telefono" active rev=0 maxClass=high kinds=approval,input destinations=hub fingerprint=0123456789abcdef
$ totum controllers revoke 1f2e3d4c5b6a79881f2e3d4c5b6a7988
revoca: controller 1f2e3d4c5b6a79881f2e3d4c5b6a7988 con revisione 1.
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
reference configured program=/percorso/totum-reference-adapter product=reference surface=synthetic arguments=0
linked e controllable non sono disponibili in D10.
```

```text
$ totum agents enable claude-code --program /percorso/adapter-claude-code \
    --product claude-code --surface cli \
    --arg --claude --arg /percorso/claude \
    --arg --observe-root --arg /percorso/progetto --confirm
Adapter claude-code abilitato, revisione 1.
$ totum agents
claude-code detected, configured program=/percorso/adapter-claude-code product=claude-code surface=cli arguments=4
linked e controllable non sono disponibili in D10.
```

Prodotto e superficie sono impliciti nel nome (`reference` dichiara
`reference`/`synthetic`, `claude-code` dichiara `claude-code`/`cli`, `zcode` dichiara `zcode`/`app-server`, `gemini-cli` dichiara `gemini-cli`/`acp`); se
indicati devono coincidere, altrimenti il comando esce con 2. Gli argomenti
sono ripetuti con `--arg` e passano al programma verbatim, virgole comprese.

`totum agents disable <nome>` (AD-054) è l'inverso: toglie la voce da
`adapters.json` senza chiedere conferma, perché toglie capacità, e pubblica un
evento `adapterChanged` con la revisione che la voce aveva più uno. Non prende
opzioni; un nome fuori dalla tabella esce con 2 e un adapter che non era
configurato non è un errore. Lo schema del documento non torna indietro.

```text
$ totum agents disable claude-code
Adapter claude-code disabilitato, revisione 2.
$ totum agents disable claude-code
Adapter claude-code non era configurato.
```

```text
$ totum autostart status
Absent
$ totum autostart install
Avvio automatico registrato verso /percorso/del/binario/totum-daemon.
Durabilità: Confirmed
$ totum autostart remove
Avvio automatico rimosso.
Durabilità: Confirmed
```

Dal D15 il programma registrato è `totum-daemon`, cercato accanto alla CLI
con la stessa regola di `daemon start`: fino al D14 `install` registrava la
CLI stessa, che al login sarebbe partita senza argomenti. Se `totum-daemon`
manca, il comando esce con 1 nominando il percorso cercato, prima di qualunque
scrittura. `install` non attiva la sessione: la presenza della registrazione
non dimostra che il daemon sia attivo o che partirà. Su un sistema senza
systemd lo stato è `Unavailable` e la registrazione è rifiutata.

```text
$ totum identity
Identità: inizializzata
Archivio delle chiavi: presente, impronta 0123456789abcdef
Protezione: ridotta (file 0600 dell'account, nessun keystore o TPM)
$ totum identity status
Identità: inizializzata
Archivio delle chiavi: presente, impronta 0123456789abcdef
Protezione: ridotta (file 0600 dell'account, nessun keystore o TPM)
```

`identity status` è in sola lettura: senza radice di stato stampa `Identità:
non inizializzata (radice di stato assente)` e non crea nulla; un'identità
schema 1 stampa `Identità: non inizializzata (schema 1)` e `Archivio delle
chiavi: assente (keys.json)`.

```text
$ totum identity reset
totum: l'azzeramento revoca ogni associazione: serve la conferma esplicita (--confirm)
$ totum identity reset --confirm
Identità precedente: impronta 0123456789abcdef
Identità nuova: impronta fedcba9876543210
Journal: epoca 4
Log cancellati: 2
Ogni associazione precedente dei controller è revocata.
```

Senza conferma nulla viene letto né scritto e l'uscita è 1. Con `--confirm` il
comando richiede il lock esclusivo: se il daemon è in esecuzione esce con 1 e
`radice non disponibile: ... (il daemon è in esecuzione?)` senza attendere; su
un'identità mai inizializzata esce con 1 e `identità mai inizializzata`.
L'azzeramento revoca ogni associazione dei controller, cancella tutti i log e
apre una nuova epoca del journal, quindi i cursori precedenti non riprendono il
flusso. Dettagli e limiti in [d11-key-archive.md](d11-key-archive.md).

```text
$ totum doctor
[ok] radice: /Users/<utente>/Library/Application Support/Totum
[ok] radice: modo: 700
[ok] state.lock: modo: 600
[ok] identity.json: modo: 600
[ok] controllers.json: modo: 600
[ok] keys.json: modo: 600
[ok] journal.redb: modo: 600
[ok] keys.json: presente, impronta 0123456789abcdef; protezione ridotta (file 0600 dell'account, nessun keystore o TPM)
[nota] admin.sock: assente
[nota] controller.sock: assente
[nota] log: 0 file, 0 byte
[nota] avvio automatico: non registrato
```

Il referto non acquisisce il lock e non scrive nulla: può essere eseguito
mentre il daemon è in esecuzione, anche su Windows, dove dal 5 dicembre 2026 la
radice è aperta in sola lettura come su macOS e Linux. `controller.sock` è
assente quando `local-test` non è abilitato e, di norma, a daemon fermo; su
Windows al posto delle due voci dei socket compaiono `[nota] canale
amministrativo: named pipe \\.\pipe\totum-admin-S-1-5-21-… derivata dal SID;
nessuna sonda e nessuna creazione` e `[nota] endpoint del controller: named pipe
\\.\pipe\totum-controller-S-1-5-21-… derivata dal SID; nessuna sonda e nessuna
creazione`, entrambe senza aprire la pipe. Un controllo in `errore` produce
uscita 1. La descrizione completa dei formati, delle conferme e degli eventi è
in [administration.md](administration.md).

La riga `radice` nomina il percorso così come lo nomina il daemon nella riga di
prontezza, che è la forma con cui il daemon apre la radice: su Windows è il
percorso nominale ricostruito dai suoi componenti — separatori di sistema,
nessun prefisso verbatim, per esempio `C:\Users\<utente>\AppData\Local\TotumDaemon` —;
su macOS e Linux è il percorso canonicalizzato. `doctor` non lo riscrive.

Senza radice di stato — la prima esecuzione — il referto si riduce alla riga
della radice e agli endpoint locali, tutti `nota`, ed esce con 0:

```text
$ totum doctor
[nota] radice: assente, prima esecuzione
[nota] admin.sock: assente
[nota] controller.sock: assente
```

Su Windows le ultime due righe sono quelle delle due named pipe, identiche a
quelle del referto completo: i nomi derivano dal SID del token e non dalla
radice, quindi `totum doctor` li nomina fin dalla prima esecuzione. Fino al 5
dicembre 2026 la riga della radice era `! radice: assente, prima esecuzione`,
da sola, e su Windows `doctor`, `controllers`, `policy` e `agents` dichiaravano
lo stato assente anche con il daemon in esecuzione, perché l'apertura in sola
lettura della radice esisteva soltanto per Unix.

### Controller di prova: `watch`, `decide` e `reply` (M3.2, M3.3)

I tre comandi parlano con l'endpoint del controller, che esiste soltanto con `local-test` attivo e con i grant fissi e un daemon in esecuzione. Usano il client della libreria del daemon: la CLI non acquisisce una dipendenza dai documenti JSON. Hanno gli stessi messaggi e codici di uscita su macOS, Linux e Windows: cambia il trasporto, socket di dominio Unix o named pipe. Con l'adapter di riferimento in modalità `requests` e una policy conservativa, che porta ogni richiesta a `high`:

```text
$ totum watch --once
sessione totum.session.1 approval reference proj.one rev=1
sessione totum.session.2 input reference proj.two rev=1
sessione totum.session.3 input reference proj.two rev=1
richiesta totum.session.1 req.approval.one approval high pending rev=1 Run the synthetic test command
richiesta totum.session.2 req.input.two input high pending rev=1 Answer the synthetic runtime question
Snapshot: 3 sessioni, 2 richieste aperte
```

Ogni sessione e ogni richiesta in stato `pending` compare una volta, con l'ultima revisione; i valori sono quelli della rete. `--json` stampa ogni messaggio ricevuto dall'hub, uno per riga e senza altro testo: le parti dello snapshot, poi le consegne e i battiti. Senza `--once` il comando resta in ascolto e stampa dal vivo la riga di ogni documento consegnato; se la connessione cade, o tace per trenta secondi, riconnette con l'ultimo cursore per al massimo trenta secondi, poi esce con 3. Dopo `resyncRequired` stampa `Risincronizzazione: <motivo>` e poi lo snapshot nuovo: i cursori non sopravvivono a un riavvio del daemon, e il motivo è `invalidCursor`.

```text
$ totum decide totum.session.1 req.approval.one approve
totum: conferma esplicita richiesta: la richiesta req.approval.one della sessione totum.session.1 è di classe high; ripeti con --confirm
$ echo $?
1
$ totum decide totum.session.1 req.approval.one approve --confirm
Comando cmd-1796459939981-18061-1: succeeded
$ totum reply totum.session.2 req.input.two "risposta sintetica" --confirm
Comando cmd-1796459940028-18065-1: succeeded
```

`decide` e `reply` aprono uno snapshot, cercano l'ultimo `requestUpdate` della coppia e decidono prima di inviare nulla: una richiesta sconosciuta, una non più decidibile o di tipo diverso da quello del comando escono con 1 e il messaggio dice quale delle tre; una classe `high` senza `--confirm` esce con 1 senza inviare nulla. Il comando porta la revisione e l'impronta dello snapshot e un `commandId` nuovo nella forma `cmd-<unix_ms>-<pid>-<n>`; l'esito è `Comando <commandId>: <stato>`, con ` (<codice>)` quando c'è un errore. Se la ricevuta non è definitiva il comando interroga l'hub ogni 200 ms per al massimo dieci secondi. Un identificatore di sessione o di richiesta fuori formato — vuoto, oltre 128 byte o con caratteri fuori da `[A-Za-z0-9._:-]` — non è una richiesta sconosciuta ma un uso errato: uscita 2, decisa prima dello stato e della rete, quindi anche con il daemon fermo.

Senza endpoint — daemon fermo o `local-test` non abilitato — la diagnosi nomina il comando che serve:

```text
totum: endpoint del controller assente o non in ascolto (/Users/esempio/Library/Application Support/Totum/controller.sock): il daemon non è in esecuzione oppure local-test non è abilitato; per abilitare il controller di prova: `totum controllers local-test enable --confirm`, poi riavvia il daemon
```

L'abilitazione e la disabilitazione richiedono che il daemon sia fermo, e l'endpoint nasce o sparisce al riavvio successivo.

Su Windows la diagnosi nomina la pipe: `totum: endpoint del controller assente o non in ascolto (\\.\pipe\totum-controller-S-1-5-21-…): il daemon non è in esecuzione oppure local-test non è abilitato; …`. Come `totum status`, anche i tre comandi verificano il processo server prima di inviare qualunque cosa — SID corrente e immagine `totum-daemon.exe` accanto a `totum` ([windows-pipe.md](windows-pipe.md)) —; un server che non corrisponde è un endpoint non raggiungibile, con uscita 3 e la diagnosi `processo server dell'endpoint del controller non verificato: …; risposta rifiutata`. Se tutte e quattro le istanze della pipe sono connesse, il client vede la pipe occupata (`tutte le istanze sono occupate`): al primo collegamento `watch`, `decide` e `reply` escono con 3, e nelle riconnessioni `watch` riprova per la finestra di riconnessione.

L'adapter di riferimento, su Windows, non può essere avvolto in uno script che passi la modalità: `totum-reference-adapter-<modalità>` (con o senza `.exe`) è la modalità indicata dal nome, `totum-reference-adapter` senza suffisso resta `normal` e un suffisso sconosciuto esce con 2 prima dell'hello. Un argomento esplicito prevale sul nome. Per abilitarlo in modalità `requests` si copia il binario come `totum-reference-adapter-requests.exe` e si dà quel percorso a `totum agents --enable-adapter`.

## Standard output e standard error

- `totum-daemon --version` scrive la versione su standard output e nulla su standard error.
- `totum-daemon` senza argomenti scrive su standard error le segnalazioni e la prontezza; **standard output resta vuoto**.
- `totum status` su macOS, Linux e Windows scrive lo stato su standard output soltanto dopo una risposta valida; gli errori vanno su standard error e lo standard output resta vuoto.
- Un uso non valido non scrive nulla su standard output: il messaggio e l'uso vanno su standard error.
- Il processo residente non legge lo standard input.
- I comandi di D10 scrivono l'esito o il referto su standard output; le diagnosi di rifiuto vanno su standard error. `doctor` scrive il referto su standard output anche quando contiene controlli in errore, e in quel caso esce con 1.
- `totum log` scrive i record su standard output, una riga per record, oppure il corpo `logRecords` con `--json` e nient'altro; le diagnosi vanno su standard error con uscita 1 e lo standard output resta vuoto.
- `totum channel` scrive su standard output la configurazione letta o applicata; i rifiuti e le diagnosi vanno su standard error. Lo stato stampa una sola riga.
- `totum daemon` scrive su standard output una sola riga — `Daemon avviato (pid N).`, `Il daemon è già in esecuzione.`, `Daemon fermato.` oppure `Il daemon non è in esecuzione.` — con uscita 0; le diagnosi vanno su standard error con uscita 1 e lo standard output resta vuoto. Il daemon avviato da `start` ha i tre flussi su null: le sue righe non passano alla CLI.
- `totum watch` scrive le righe dello snapshot e delle consegne su standard output, svuotato a ogni riga; con `--json` soltanto i messaggi ricevuti, uno per riga, e nient'altro. Le cadute della connessione e le riconnessioni sono segnalate su standard error. `totum decide` e `totum reply` scrivono su standard output soltanto la riga dell'esito; i rifiuti decisi prima di inviare e le diagnosi vanno su standard error.

### Pairing (D12)

Con il daemon residente, `totum pair` apre la finestra sul canale amministrativo e resta la console: stampa la matrice QR, l'URI `totum://pair/1?...`, gli indirizzi della porta manuale, la porta del canale TLS quando il QR la contiene (`Canale TLS: porta <n>`, altrimenti l'avviso `Canale TLS: non abilitato (totum channel enable)`) e il codice breve, interroga lo stato ogni mezzo secondo, mostra il codice di verifica di otto cifre quando un controller lo presenta, chiede la conferma su `/dev/tty` e termina con `Pairing confermato.` oppure con la diagnosi della fase terminale (uscita 1). Il codice lungo non compare mai sullo standard output: sta soltanto nel QR.

Con il daemon fermo resta la cerimonia a stdio di D12:

```text
$ totum pair < messaggi-del-controller.jsonl
{"schemaVersion":1,"kind":"window","pairingId":"<hex>","longCode":"<hex>","shortCode":"123456","salt":"<hex>","expiresAtMs":1765450000000}
{"schemaVersion":1,"kind":"verify","pairingId":"<hex>","hubPublicKey":"<hex>","code":"12345678","name":"Pixel","fingerprint":"<hex>","controllerId":"<hex>"}
{"schemaVersion":1,"kind":"confirmed","pairingId":"<hex>","nonce":"<hex>","state":"confirmed","mac":"<hex>"}

$ totum pair recover --pairing-id <hex> --nonce <hex>
{"pairingId":"<hex>","nonce":"<hex>","state":"confirmed","mac":"<hex>"}
```

La conferma locale non passa dai flussi JSON né dal canale del controller: `totum pair` la chiede sulla console del terminale (`/dev/tty` su Unix, `CONIN$`/`CONOUT$` su Windows), elencando nome, identificativo e impronta del controller e il codice di verifica. Senza una risposta affermativa il record passa a `cancelled` e nessuna associazione viene scritta. La specifica della finestra è in [pairing-endpoint.md](pairing-endpoint.md).

### Progetti consentiti e azioni dei controller (N2)

```text
$ totum projects
Nessun progetto configurato.
$ totum projects add ~/totum-daemon --label "Totum daemon" --confirm
totum: progetti non validi: il percorso del progetto deve essere assoluto
$ totum projects add /Users/esempio/totum-daemon --label "Totum daemon"
totum: conferma esplicita richiesta per l'aggiunta di un progetto
$ totum projects add /Users/esempio/totum-daemon --label "Totum daemon" --confirm
Progetto prj.5e1d9c4b7a3028f6 aggiunto, revisione 1; vale dal prossimo avvio del daemon.
$ totum projects list
prj.5e1d9c4b7a3028f6 label=Totum daemon path=/Users/esempio/totum-daemon
$ totum projects remove prj.5e1d9c4b7a3028f6
Progetto prj.5e1d9c4b7a3028f6 rimosso, revisione 2; vale dal prossimo avvio del daemon.
$ totum projects remove prj.5e1d9c4b7a3028f6
Progetto prj.5e1d9c4b7a3028f6 non era configurato.
```

L'elenco è quello di [administration.md](administration.md#progetti-consentiti-schema-1): la cartella dev'essere assoluta — la shell espande `~`, la CLI no — ed esistente, ed è salvata col percorso canonico; l'identificativo è `prj.` più 16 esadecimali ricavati dal percorso. Dal N7 (AD-059), come `controllers list` e `controllers revoke` (D14), i tre comandi passano dal daemon quando risponde — `listLocalProjects`, `addProject` e `removeProject` sul canale amministrativo, serviti dal thread dell'hub con le funzioni della libreria — e la modifica ha effetto subito, senza riavvio: la riga lo dice (`ha effetto subito`); la cartella è verificata dalla libreria prima di chiedere al daemon, con lo stesso rifiuto di `totum projects add` a daemon fermo. Quando il daemon è fermo `list` è una lettura senza lock e `add` e `remove` richiedono la radice libera, come ogni modifica, e valgono dal prossimo avvio. `totum projects list` è l'unica sede in cui il percorso della cartella compare: eventi, log e superficie B portano il solo identificativo.

```text
$ totum controllers grants 1f2e3d4c5b6a79881f2e3d4c5b6a7988 --max-class high --destinations hub --kinds approval,input --actions startSession
totum: conferma esplicita richiesta per l'ampliamento dei grant
$ totum controllers grants 1f2e3d4c5b6a79881f2e3d4c5b6a7988 --max-class high --destinations hub --kinds approval,input --actions startSession --confirm
grant: controller 1f2e3d4c5b6a79881f2e3d4c5b6a7988 con revisione 5.
$ totum controllers
1f2e3d4c5b6a79881f2e3d4c5b6a7988 "Telefono di prova" active rev=5 maxClass=high kinds=approval,input actions=startSession destinations=hub fingerprint=0123456789abcdef
```

`--actions` concede le azioni che non sono decisioni su una richiesta dell'agente, oggi il solo `startSession`: è un ampliamento e richiede `--confirm`; ometterla in un comando successivo toglie ogni azione, senza conferma, perché è una riduzione; un nome sconosciuto è un uso non valido. L'elenco mostra `actions=` soltanto per i controller che ne hanno. I grant fissi di `local-test` non cambiano: la voce non riceve azioni e `grants local-test … --actions` è rifiutata come ogni altro cambio dei suoi grant. Concedere l'azione è ciò che consente a un telefono di avviare una sessione: dal N3 (19 dicembre 2026) l'hub accetta `startSession` e `listProjects` sul canale del controller per le voci che hanno l'azione, con l'elenco dei progetti e la conferma esplicita ([new-session.md](new-session.md)). Dalla CLI locale non si avvia nulla: i grant fissi di `local-test` non hanno l'azione e non esiste un `totum start`.

### Canale del controller (D13 P1)

```text
$ totum channel
Canale del controller: spento (channel.json assente)
$ totum channel enable
totum: channel enable configura l'ascolto sulla rete locale: serve --confirm
$ echo $?
2
$ totum channel enable --confirm --port 8443
Canale del controller: acceso, porta 8443; ascolto dal prossimo avvio.
$ totum channel status
Canale del controller: acceso, porta 8443
$ totum channel disable
Canale del controller: spento dal prossimo avvio.
```

Lo stato è in sola lettura, non richiede il lock e non crea la radice; su una radice assente stampa `Canale del controller: non configurato (radice di stato assente)`. L'accensione e lo spegnimento scrivono `channel.json` sotto il lock esclusivo e sono quindi rifiutati con uscita 1 mentre il daemon è in esecuzione. La configurazione vale dal prossimo avvio, e in D13 P1 e P2 il daemon non la legge: nessuna porta viene aperta. Un documento con schema futuro, campi sconosciuti, tipi errati o porta fuori intervallo è un rifiuto sia per la lettura sia per la modifica, e il file non viene né riparato né sostituito. Se il file non esiste, `enable --confirm` usa la porta 7777; se esiste, `--port` mancante conserva la porta corrente. Formato, certificato e trasporto sono in [controller-channel.md](controller-channel.md).

## Terminazione

Dal D15 ([AD-051](decisions.md#ad-051--avvio-e-arresto-ordinato-del-daemon-d15)) `totum-daemon` ha un percorso di arresto ordinato, attivato dal messaggio `shutdown` del canale amministrativo su tutti i sistemi e da SIGTERM, SIGINT e SIGHUP su macOS e Linux. La sequenza è in [d15-service.md](d15-service.md) e i messaggi in [admin.md](admin.md#arresto-ordinato-d15). `totum daemon stop` è il lato CLI del messaggio: chiede l'arresto e attende che l'endpoint smetta di rispondere; `totum daemon start` avvia il processo staccato dal terminale e ne attende la prontezza. Il processo non installa gestori di segnale asincroni: i tre segnali sono bloccati all'avvio e letti con `sigwait` da un thread dedicato.

- Con l'arresto ordinato il canale smette di accettare, il thread dell'hub ferma gli adapter e chiude il journal, i listener si chiudono, `admin.sock` e la sua evidenza sono rimossi — soltanto se sono ancora le voci create dal processo — e lo stato è rilasciato. Standard error riporta `totum-daemon: arresto ordinato richiesto (<sorgente>)` e `totum-daemon: arresto ordinato completato`, con uscita 0. Oltre 10 secondi l'uscita è 1 con `totum-daemon: arresto non completato entro 10 secondi`; un secondo segnale durante l'arresto esce subito con 1; un errore in un passo è riportato e l'uscita è 1, ma i passi successivi sono tentati. Dal D16 nel log l'arresto ordinato lascia `daemon.stop_requested` e poi `daemon.stopped` come ultimo record del processo.
- Un arresto non ordinato — `SIGKILL`, un crash, una scadenza o un secondo segnale — rilascia il lock con la morte del processo e `state.lock` non viene cancellato né riscritto. Su macOS e Linux i file `admin.sock` e, se esisteva, `controller.sock` restano nel filesystem con le loro evidenze e vengono recuperati dal riavvio soltanto se la voce è riconosciuta come propria e senza listener. Dal D16 l'avvio seguente trova l'ultimo record diverso da `daemon.stopped` e scrive `daemon.unclean_stop` come primo record della nuova esecuzione, prima di `daemon.started`; un'uscita per errore dopo la prontezza scrive `daemon.fatal` come ultimo record e un listener del canale che non si apre `channel.bind_failed`.
- Su Windows un processo senza console non riceve segnali di arresto: l'arresto ordinato passa soltanto dal canale amministrativo. La chiusura della console o la terminazione del processo non è un arresto ordinato.
- Gli adapter avviati dal daemon ricevono il messaggio `shutdown` della superficie C e la chiusura del proprio standard input; se non escono entro due secondi vengono terminati. Alla morte non ordinata del daemon vedono chiudersi il proprio canale. Al riavvio le loro sessioni non concluse passano a `unknown` finché l'adapter non ne ridichiara lo stato.

## Codici di uscita

| Codice | Significato |
| --- | --- |
| 0 | Versione stampata, avvio riuscito (prontezza raggiunta), arresto ordinato del processo residente completato (D15), `totum status` con risposta valida, `totum daemon start` con il daemon già in esecuzione o pronto entro 15 secondi, `totum daemon stop` con nessun daemon in esecuzione o con l'endpoint che smette di rispondere entro 15 secondi, un comando D10 applicato o invariato, `totum log` che ha letto il log, anche vuoto (D16), `totum watch` concluso o un `decide` e `reply` riuscito |
| 1 | Avvio rifiutato o fallito prima della prontezza (percorso, elevazione, lock, classificazione, inizializzazione, recupero, migrazione, journal, endpoint, `adapters.json`, `projects.json` o hub), arresto ordinato non completato entro 10 secondi, interrotto da un secondo segnale o con un passo fallito (D15), `totum status` senza risposta valida oppure un comando D10 o `channel enable|disable` rifiutato: lock occupato dal daemon, conferma mancante, documento invalido, schema futuro o errore di scrittura. `totum daemon start` esce con 1 anche se `totum-daemon` manca accanto alla CLI, se il processo avviato esce prima della prontezza, se non risponde entro 15 secondi o se l'endpoint dà una risposta non valida; `totum daemon stop` se l'endpoint dà una risposta non valida, l'arresto non è accettato o il daemon risponde ancora dopo 15 secondi. `totum autostart install` esce con 1 se `totum-daemon` manca accanto alla CLI, prima di qualunque scrittura. Anche `totum channel [status]` esce con 1 per un `channel.json` inutilizzabile. `totum identity reset` esce con 1 anche per un'identità mai inizializzata o inutilizzabile. `totum doctor` esce con 1 se almeno un controllo è in errore. `totum log` esce con 1 se il log non è disponibile o leggibile — anche perché il lock è occupato —, se il daemon risponde al canale senza una risposta valida o se la radice non si risolve (D16). `totum decide` e `totum reply` escono con 1 per una richiesta sconosciuta, non più decidibile o di un altro tipo, per una classe `high` senza `--confirm` e per un comando `rejected`, `failed` o `expired`; un server di un altro account è `negato` |
| 2 | Uso non valido: comando o argomento non supportato — per `daemon` qualunque cosa diversa da `start` e `stop`, per `log` un limite fuori da 1–500, un livello diverso da `info`, `warn` ed `error` o `--json` con un valore —, valore fuori formato o conferma senza modifica; nessun accesso allo stato |
| 3 | `watch`, `decide` e `reply`: daemon non raggiungibile, radice o endpoint assente, `local-test` non abilitato, connessione caduta senza riconnessione, server che non dà una conversazione valida oppure — su Windows — processo server non verificato |
| 4 | `decide` e `reply`: esito sconosciuto — `outcomeUnknown`, oppure nessun esito entro dieci secondi o una connessione caduta dopo l'invio. Il comando non si ripete |

Un arresto non ordinato per segnale — `SIGKILL`, o su macOS e Linux un segnale diverso da SIGTERM, SIGINT e SIGHUP — non produce un codice di uscita del processo: è il segnale a essere riportato dal sistema.

## Versione

La versione stampata è quella dei pacchetti del workspace (`0.1.0` in questa fase), non una versione di protocollo o di prodotto. Per `totum status` è la versione del daemon che risponde, non quella della CLI. Il formato è `nome versione` seguito da un fine riga, come gli strumenti Unix abituali.

## Ciò che questi comandi non fanno

- `totum-daemon` non apre porte TCP e non contatta la rete. Su macOS e Linux apre soltanto il socket locale `admin.sock` nella propria radice e, con `local-test` attivo e con i grant fissi, il socket locale `controller.sock` nella stessa radice; su Windows soltanto le named pipe locali derivate dal SID, quella amministrativa e, con `local-test` attivo e con i grant fissi, quella del controller. Avvia come processi figli soltanto gli adapter elencati in `adapters.json`, con la sola `SystemRoot` nell'ambiente su Windows e senza shell.
- `totum-daemon` non si registra per l'avvio automatico, non si installa e non crea un servizio di sistema. Le primitive di `totum_daemon::autostart` non sono richiamate dal binario: le espone `totum autostart`.
- `totum status` non legge il journal e non modifica lo stato persistito: interroga il daemon in esecuzione su tutte e tre le piattaforme. Non crea directory o file e non avvia il daemon.
- `totum daemon start` avvia soltanto `totum-daemon` dalla stessa directory della CLI, con i tre flussi su null: non lo cerca nel `PATH` né nelle variabili d'ambiente, non installa nulla, non registra l'avvio automatico e, dopo la prontezza, non attende la fine del processo. Un processo che non risponde entro 15 secondi resta vivo: `totum daemon stop` e i segnali di D15 restano i modi per fermarlo. `totum daemon stop` chiede soltanto l'arresto ordinato sul canale amministrativo: non invia segnali, non termina processi e non tocca i file della radice.
- `totum controllers`, `policy`, `agents` e `projects` leggono o modificano soltanto il registro, la policy, gli adapter e l'elenco dei progetti nella radice dell'account; non aggiungono controller associati, non abilitano adapter fuori dai nomi dichiarati e non aprono canali di rete. L'unica voce che `controllers` crea è il controller di prova `local-test`, a nome e grant fissi. Le modifiche richiedono che il daemon sia fermo, tranne `controllers revoke` e `projects add|remove`, che passano dal daemon quando è in esecuzione.
- `totum watch`, `decide` e `reply` non leggono il journal e non modificano lo stato persistito: parlano con l'endpoint del controller, come `status` con quello amministrativo, e non aprono alcun canale di rete. Ogni processo dello stesso account parla come `local-test`: non esiste un controller remoto né una sua identità.
- `totum autostart` scrive o rimuove soltanto la voce di avvio automatico per account; non attiva la sessione, non esegue strumenti di sistema e non avvia il daemon. Il programma registrato è `totum-daemon`, accanto alla CLI: se manca, nulla è scritto.
- `totum identity status` è in sola lettura e non crea la radice; `totum identity reset --confirm` è l'unico comando D11 che scrive, revoca le associazioni, cancella i log e sostituisce la chiave, e richiede il lock esclusivo, quindi il daemon fermo. Rotazione e prova di possesso non hanno comandi; il pairing ha i soli `totum pair`, `pair cancel` e `pair recover`.
- `totum doctor` è in sola lettura: non crea file, non applica retention, non cancella log e non ripara nulla.
- `totum log` legge soltanto i file `daemon.log*` della radice dell'account — dal canale amministrativo con il daemon acceso, oppure aprendo il log sotto lock con il daemon fermo — e non scrive record: non cancella log, non li ruota a richiesta e non invia nulla in rete. Con il daemon fermo l'apertura applica la retention di AD-021, come l'avvio del daemon.
- `totum channel` legge o scrive soltanto `channel.json` nella radice dell'account: non apre porte, non genera il certificato dell'hub e non collega il canale al daemon. Dal D13 P5 il binario residente legge la configurazione all'avvio e apre il listener TLS soltanto se il canale è acceso; il pairing di rete locale ha la finestra di D12 P6 e dal D12 P7 il QR dichiara la porta del canale; il client reale resta C2.
- Il trasporto cifrato verso il controller, la prova di possesso e l'identità crittografica dei controller non hanno comandi; il pairing ha soltanto `totum pair`, che usa la finestra del residente con due porte effimere oppure, con il daemon fermo, il canale stdio; client mobile e pairing su rete non locale non esistono, e non vengono aggiunti comandi per funzionalità future.
- I percorsi reali dell'account non vanno usati nelle prove: il percorso operativo si verifica soltanto con radici temporanee.
