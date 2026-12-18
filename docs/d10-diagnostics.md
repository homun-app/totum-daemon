# Log redatti e diagnostica (D10)

`totum_daemon::diagnostics` realizza la parte dei log di AD-021 (Q23) e prepara
la diagnostica di D10: file strutturati locali, per account, nella radice già
verificata, con protezione 0600 e senza alcun campo di contenuto. Il modulo è
una libreria testabile, non apre canali, non invia nulla in rete e non
aggiunge dipendenze esterne; dal D16 (AD-058) il binario residente lo usa per
scrivere i propri eventi, attraverso il modulo [`events`](../crates/totum-daemon/src/diagnostics/events.rs)
descritto in [d16-log.md](d16-log.md).

## Record

Ogni riga è un documento JSON con schema 1 e i soli campi:

- `schemaVersion`, `timestampMs`, `level` (`error`, `warn`, `info`, `debug`);
- `code`, un codice stabile in minuscolo con lettere, cifre, `.`, `-` e `_`,
  lungo al massimo 64 caratteri;
- al più cinque identificativi opachi — `session`, `request`, `controller`,
  `adapter`, `project` — con lo stesso alfabeto degli identificativi di D9 e
  lunghezza massima 128.

Non esistono campi per prompt, transcript, payload, percorsi, token o impronte:
un documento che li contenesse viene rifiutato dalla deserializzazione
(`deny_unknown_fields`), quindi non esiste una modalità che catturi contenuti.
Un record codificato non può superare 1024 byte; un record più grande è
rifiutato con `RecordTooLarge` prima di toccare il file.

Il tempo è quello dell'hub, passato dal chiamante a ogni scrittura e
all'apertura; il modulo non legge l'orologio di sistema.

## File e rotazione

I log sono file piatti nella radice verificata, con i nomi riservati
`daemon.log` (corrente) e `daemon.log.1` … `daemon.log.7` (generazioni ruotate,
dalla più recente alla più vecchia). Ogni file viene creato o aperto con le
primitive di `platform`, che impongono e verificano 0600, rifiutano collegamenti
simbolici e reparse point e controllano proprietario e protezioni effettive; un
oggetto estraneo che occupa un nome riservato non viene mai cancellato e
l'apertura fallisce con l'errore di piattaforma corrispondente.

Un record che porterebbe il file corrente oltre 1 MiB causa una rotazione prima
della scrittura: `.7` viene rimosso, le generazioni slittano di uno, il corrente
diventa `.1` e il nuovo corrente nasce vuoto. Con al massimo otto file, il tetto
complessivo è 8 MiB per account.

## Retention

La retention è applicata all'apertura e a ogni rotazione, con il tempo fornito
dal chiamante:

- un file il cui record più recente ha più di 14 giorni viene rimosso; la
  soglia esatta di 14 giorni è ancora conservata;
- un file ruotato vuoto viene rimosso;
- finché i file superano otto o i byte superano 8 MiB si cancella sempre il file
  più vecchio, cioè la generazione con l'indice più alto; il corrente non viene
  mai eliminato dalla retention.

I limiti sono il tetto dichiarato di AD-021: rivedibili con una nuova decisione
dopo le misure, non una promessa di spazio su disco né un tetto rigido del
filesystem. Il modulo non comprime, non cifra e non tronca i file.

## Lettura ed esportazione

`read(limit)` restituisce gli ultimi record conservati, dal più vecchio al più
recente; `export()` restituisce tutti i record conservati come sorgente di
un'esportazione esplicita. In entrambi i casi una riga parziale, un documento
estraneo o un documento con schema futuro viene scartato senza inventare un
record, mentre un file illeggibile o con protezioni errate produce un errore
esplicito. Il chiamante decide se e dove esportare, con la stessa redazione
della scrittura.

`stats()` riporta soltanto file, byte e intervallo temporale dei log conservati.
Nessun contenuto viene interpretato o restituito oltre ai campi del record.

## Componente e concorrenza

`Diagnostics::open` richiede uno `SharedRoot` e occupa lo slot `Consumer::
Diagnostics` della radice, che impedisce una seconda istanza dei log sulla stessa
radice prima di toccare i file, mentre configurazione, journal e diagnostica
coesistono in slot distinti. Il file corrente viene aperto e chiuso a ogni
scrittura: nessun handle resta aperto fra un record e l'altro. Nel residente lo
slot è tenuto per tutta la vita del processo dal thread che possiede
l'oggetto; con il daemon fermo lo prende chi apre il log — la CLI per
`totum log`, la libreria dopo una modifica amministrativa — e lo rilascia
subito.

## Prove

`crates/totum-daemon/tests/d10_diagnostics.rs` copre:

- TB-15: i log contengono soltanto codici e identificativi opachi; un documento
  forgiato con un segreto viene scartato in lettura e `LogCode`/`Id` rifiutano i
  contenuti;
- rotazione entro 1 MiB e conteggio dei record conservati;
- tetti di otto file e 8 MiB con cancellazione dal più vecchio;
- retention di età a 14 giorni, con la soglia esatta conservata;
- righe parziali, documenti estranei e schemi futuri ignorati;
- rifiuto della seconda istanza sulla stessa radice;
- statistiche sull'intervallo conservato e lettura limitata agli ultimi record.

## Diagnostica

`totum doctor` legge i log con `diagnostics::inspect`, senza aprire il modulo in
scrittura, senza acquisire il lock e senza applicare retention: riporta numero
di file e byte e segnala come `attenzione` un superamento dei tetti, senza
cancellare nulla. Il registro dei controller, la policy, gli adapter e gli altri
comandi della stessa fase sono descritti in
[administration.md](administration.md).

## Limiti

- Dal D16 (AD-058) il modulo è collegato all'avvio del daemon: il residente
  apre il log dopo il lock, scrive i propri eventi attraverso
  [`events`](../crates/totum-daemon/src/diagnostics/events.rs) — un canale
  verso il thread che possiede l'oggetto — e il canale amministrativo legge
  con `readLog`; la cancellazione legata all'identità è di D11. `totum doctor`
  non cancella log. Con più scrittori possibili — il residente, e a daemon
  fermo la CLI e l'applicazione dopo una modifica — una lettura concorrente
  tollera un file che sparisce fra l'elenco dei nomi e l'apertura per una
  rotazione in corso.
- Non esiste durabilità per record: non c'è una sincronizzazione dopo ogni
  scrittura e una caduta può lasciare l'ultima riga incompleta, che la lettura
  scarta. L'ultimo record di un arresto ordinato è scritto e atteso prima che
  lo stato sia rilasciato; un processo ucciso non lascia `daemon.stopped`, ed
  è ciò che l'avvio seguente legge come arresto inatteso.
- La cancellazione legata all'azzeramento dell'identità arriva con D11; qui i
  log restano finché la retention non li rimuove. La rimozione manuale dei file
  `daemon.log*` nella radice di stato è ammessa e documentata da questo limite.
- Il percorso è piatto su tutte le piattaforme perché Windows non offre le
  primitive di sottodirectory di `platform`.
