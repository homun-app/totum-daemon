# Endpoint di pairing nel daemon residente (D12 P6, esteso da D12 P7)

**Specifica del 13 dicembre 2026, autorizzata dal proprietario lo stesso giorno.** Estende D12 (record, cerimonia SPAKE2+, commit) con la finestra di pairing servita dal processo residente su una rete locale: endpoint di rete, QR scansionabile e codice breve, senza mai mettere il `longCode` sul filo. D12 P7, autorizzato lo stesso giorno, aggiunge la sola porta del canale TLS al QR. Riferimenti: AD-040 (record e stati), AD-042 (schemi), AD-043 (primo collegamento), AD-045 (ascolto del canale nel residente), AD-046 (finestra nel residente), AD-047 (porta del canale nel QR); lato client, la specifica C1 del monorepo privato con il formato `totum://pair/1`.

## Contesto

Oggi la cerimonia esiste soltanto nel comando `totum pair` a stdio: il comando tiene il lock esclusivo della radice per tutta la cerimonia e il daemon residente non può girare nello stesso momento ([d12-pairing.md](d12-pairing.md), «Limiti noti»). Un controller reale non ha un endpoint di rete da contattare, e il QR è esplicitamente fuori da D12. Questo passo chiude quel vuoto: il daemon residente — già proprietario della radice, dell'identità, del registro e del journal — apre una finestra di pairing su richiesta dell'amministrazione locale, la serve sulla rete di casa, e il comando `totum pair` diventa il suo console.

## Perimetro

Dentro il passo, nel solo repository pubblico:

- **Finestra nel residente.** Un servizio di pairing creato all'avvio, senza porte in ascolto finché un comando non apre la finestra; al massimo una finestra viva per radice, 120 secondi e 5 tentativi come in D12.
- **Due porte effimere per finestra.** La porta QR serve il percorso che invia subito `share` e non riceve mai `window`; la porta manuale invia prima `window` senza codici e serve il percorso con il codice breve. Il client C1 rifiuta un `window` inatteso, quindi i due percorsi non possono condividere la stessa porta.
- **QR `totum://pair/1`** con `id`, `code` (codice lungo), `salt`, `exp`, `pin`, `name` e uno o più `addr=host:porta`, esattamente come lo decodifica il client C1. Il codice lungo non compare mai in un messaggio di rete: sta soltanto nel QR, che è il canale fuori banda.
- **Console amministrativa.** Il comando `totum pair` apre la finestra sul residente attraverso il canale amministrativo locale, stampa QR, URI, indirizzi e codice breve, mostra la porta del canale quando il QR la contiene (altrimenti l'avviso `totum channel enable`), mostra il codice di verifica di 8 cifre quando il controller lo presenta e chiede la conferma locale. Con il daemon fermo il comando resta quello a stdio di D12.
- **Commit nel thread dell'hub.** Il commit del pairing usa il journal dell'hub, del quale il thread dell'hub resta l'unico proprietario (AD-029): la cerimonia manda un lavoro al thread dell'hub e attende l'esito. La riconciliazione di un record `committing` residuo passa dallo stesso percorso.
- **Prove**: contratto, servizio con un controller simulato sulle due porte, percorso reale dal processo con un controller Rust, console CLI, perimetro delle dipendenze, compilazione Windows.

Fuori dal passo:

- la porta del canale TLS nel QR è l'estensione D12 P7 qui sotto; il collegamento del client al canale è C2 e il proseguimento di D13;
- discovery dei computer, pairing attraverso il relay, rotazione della credenziale;
- la revoca dell'associazione e la gestione dei grant (ADR-035: il pairing non concede nulla e il controller parte senza grant);
- modifiche al client Flutter.

## Formato del QR

La stringa è quella della specifica C1, con la sola aggiunta opzionale del canale prevista da D12 P7:

```
totum://pair/1?id=<32 hex>&code=<64 hex>&salt=<32 hex>&exp=<ms>
  &pin=<64 hex>&name=<nome>[&tls=<porta>]&addr=<host:porta>[&addr=...]
```

- `id`, `code` e `salt` sono i valori del record di D12 (16, 32 e 16 byte, esadecimali minuscoli).
- `exp` è `expiresAtMs`; il client accetta soltanto una scadenza futura entro i 120 secondi.
- `pin` è l'impronta SHA-256 del DER del certificato dell'hub (`channel::cert::load_or_create`), la stessa che il canale TLS presenterà e che C2 fisserà.
- `name` è il nome visualizzato del computer: il nome host del sistema, ripulito dai caratteri di controllo e troncato a 64 caratteri; se il nome host non è leggibile, `totum`.
- `tls` è la porta del canale TLS del residente (D12 P7): compare solo quando `channel.json` è abilitato e il listener è già in ascolto; è canonica, 1024–65535, senza zeri iniziali. Il servizio di pairing non apre né chiude quel listener.
- `addr` compare una volta per ogni famiglia con un indirizzo non di loopback. L'indirizzo primario si ottiene con un socket UDP connesso verso una rete di documentazione (`192.0.2.1:9`, `2001:db8::1:9`): `connect` non invia pacchetti e `local_addr` riporta l'interfaccia che il sistema userebbe. Nessuna nuova dipendenza per l'enumerazione; senza indirizzi non di loopback la finestra resta apribile con `127.0.0.1` e la console lo dichiara.
- IPv6 va fra parentesi quadre; la porta non ha zeri iniziali ed è nell'intervallo `1024..=65535`.

## Messaggi amministrativi (superficie A)

Tre richieste e una risposta di errore, versione 1.0 come il resto della superficie:

| Richiesta | Risposta | Campi |
| --- | --- | --- |
| `openPairing` | `pairingOpened` | `pairingId`, `qr`, `manual` (indirizzi della porta manuale), `shortCode` (6 cifre), `expiresAtMs` |
| `pairingStatus` | `pairingStatusReport` | `phase`, `pairingId`, `expiresAtMs`, `pending` facoltativo `{code, name, fingerprint, controllerId}`, `reason` facoltativo, `conflict` facoltativo `{controllerId, name}` (AD-070) |
| `pairingConfirm` | `pairingDecision` | `accepted`, `reason` facoltativo; la richiesta porta `grants {maxClass, destinations, kinds, actions}` con `accepted: true` e non li porta col rifiuto (AD-071) |
| `cancelPairing` (AD-070) | `pairingStatusReport` | nessun campo: è la finestra che il rapporto dichiara |

`phase` è uno fra `inactive`, `listening`, `awaitingConfirmation`, `committing`, `confirmed`, `cancelled`, `failed`, `expired`. `reason` è uno fra `alreadyOpen`, `unavailable`, `noWindow`, `wrongPhase`, `pairingMismatch`, `expired`, `localConfirmation`, `controller`, `attempts`, `linkLost`, `internal`, `alreadyPaired` e `cancelled` (AD-070). `conflict` compare soltanto con `reason: "alreadyPaired"`. Ogni richiesta non ammessa riceve `pairingError {code, detail}` con la stessa correlazione; il client chiude e il listener resta in servizio, come oggi.

La risposta `openPairing` arriva entro lo scambio di 5 secondi: il bind delle due porte è immediato e l'accettazione avviene su thread propri. La console interroga `pairingStatus` ogni 500 ms; ogni richiesta è una connessione breve, senza connessioni lunghe e senza cambiare la cornice.

## Comportamento del servizio

1. **Apertura.** `openPairing` rifiuta con `alreadyOpen` se una finestra è viva, con `unavailable` se manca il canale verso l'hub o l'identità non è inizializzata. Riconcilia un record `committing` residuo attraverso il thread dell'hub, rifiuta un record `open` o `proposed` di una vita precedente ancora valido (`alreadyOpen`) e sostituisce un record terminale. Crea il record `Record::start(now)`, lo persiste, carica o crea il certificato dell'hub per il `pin`, bind due socket dual-stack con `socket2` (`IPV6_V6ONLY=0`, come il canale, con ripiego IPv4), avvia i thread di accettazione e restituisce la finestra.
2. **Accettazione.** Ogni porta accetta al massimo una connessione entro la scadenza; la prima vince e l'altra viene chiusa. La porta QR parla senza `window`, la porta manuale invia `window` senza `longCode` né `shortCode` e poi attende `share`. Un secondo client sulla porta socchiusa è chiuso senza messaggi.
3. **Cerimonia.** Il thread della connessione guida il flusso di D12 (NDJSON, schema 1, 64 KiB per riga) con l'aiuto condiviso di `pairing::flow`, senza duplicare la macchina: `shareV`, `refused`, `cancelled` e `error` sono quelli esistenti.
4. **Conferma locale.** Al `payload` valido il servizio passa in `awaitingConfirmation` con il codice di verifica di 8 cifre e i dati del controller; `pairingConfirm` con il `pairingId` corrente risolve la conferma. Un rifiuto locale cancella il record e risponde `cancelled` con `localConfirmation`. La decisione deve arrivare entro la scadenza della finestra.
5. **Commit.** Accettata la conferma, la cerimonia invia il lavoro di commit al thread dell'hub, che registra il controller — dal 22 dicembre 2026 (AD-070, AD-071) come voce `pending` con i grant della conferma —, pubblica `controllerChanged` e persiste il record `confirmed`; il filo riceve `confirmed` con nonce e MAC. La fase diventa `confirmed` e resta osservabile fino alla finestra successiva.
6. **Scadenza e guasti.** Alla scadenza il record diventa `expired`, il filo riceve `error: expired` se connesso, le porte si chiudono e la fase è `expired`. La caduta della connessione prima del commit cancella il record e porta `cancelled` con `linkLost`; un guasto del commit è `failed` con `internal`, senza inventare un'associazione.

Il record resta quello di D12 — dal 22 dicembre 2026 nello schema 3, coi grant della conferma ([d12-pairing.md](d12-pairing.md)). Il primo contatto TLS (D13 P3) lo chiude come oggi.

## Sicurezza

- Il `longCode` non attraversa mai la rete: `window` sulla porta manuale non lo porta, `share` dichiara solo il tipo di codice. Il QR è il canale fuori banda.
- La cerimonia è protetta dal PAKE e dal canale provvisorio di D12: senza il codice del QR un interlocutore non completa la verifica, e il `share` falsificato conta come tentativo fallito (5 al massimo).
- La finestra è chiusa per default, dura 120 secondi, accetta una connessione per porta e non è riapribile con lo stesso codice.
- L'apertura e la conferma richiedono un processo dello stesso account: valgono la protezione 0600 del socket, la DACL della pipe e le verifiche di D5.1–D5.3. Il codice di verifica è mostrato solo alla console locale.
- Nessun segreto nei log o nei messaggi di errore: QR, codice lungo, sale, chiavi e MAC restano fuori da `Debug`, log e diagnostica.
- Il pairing stabilisce l'identità e nulla di più (ADR-035): il controller entra nel registro senza grant e senza ruolo.

## Porta del canale TLS nel QR (D12 P7)

Il residente riceve da `resident::start` la porta effimera del listener TLS (`channel.json` abilitato e bind riuscito) e la passa a `pairing::endpoint::Service`; senza canale il servizio riceve `None`. `build_qr` aggiunge **un solo** parametro, in coda dopo `name` e prima degli `addr`: `...&pin=<64 hex>&name=<nome>&tls=<porta>&addr=<host:porta>…`. La porta è canonica per costruzione (`u16`): 1024–65535, senza zeri iniziali.

- Senza canale il QR resta quello di D12 P6, senza `tls`, e `openPairing` non cambia esito: la finestra resta utilizzabile anche senza canale. Il client C2 rifiuta quel QR prima della cerimonia; il client C1 lo accetta e resta al percorso di C1.
- Il contratto `PairingOpened` non cambia: `qr` resta una stringa entro 2048 byte; il valore `tls` è documentazione del formato, non un campo della superficie A.
- `totum pair` stampa `Canale TLS: porta <n>` quando il QR la contiene, altrimenti `Canale TLS: non abilitato (totum channel enable)`.
- Compatibilità: un client C1 distribuito rifiuterebbe `tls` come parametro sconosciuto. Finché il client C2 non è distribuito, client e daemon si aggiornano insieme; il QR con canale non è leggibile dalle build C1.

| Prova | Verifica |
| --- | --- |
| P7-01 | `build_qr` con `Some(porta)` produce `&tls=<porta>` canonico fra `name` e il primo `addr`, una sola volta; con `None` il QR è identico a P6 |
| P7-02 | processo: residente con `channel.json` abilitato → il QR di `openPairing` porta la porta del listener (la porta risponde TCP); senza canale non porta `tls` |
| P7-03 | regressione: le prove di `d12_p6_endpoint`, le prove di processo e quelle di CLI restano verdi; `PairingOpened` resta valido e il QR entro 2048 byte |
| P7-04 | CLI: la console stampa la porta quando presente e l'avviso quando assente |

## Prove

| Prova | Verifica |
| --- | --- |
| P6-01 | contratto: i sette tipi nuovi, round-trip, campi sconosciuti e valori fuori intervallo rifiutati, superficie A rispettata |
| P6-02 | QR: la stringa generata soddisfa le regole del client C1 (esadecimali, scadenza entro 120 s, impronta di 64 esadecimali, indirizzi canonici, nome valido) e il parser Rust la rilegge |
| P6-03 | servizio: apertura, `alreadyOpen`, `unavailable` senza committer, fase `listening`, scadenza senza connessione |
| P6-04 | percorso QR: controller simulato sulla porta QR senza `window`, verifica, conferma locale accettata, commit via hub, `confirmed` con MAC verificato dal controller |
| P6-05 | percorso manuale: `window` senza codici prima di `share`, codice breve, verifica e commit |
| P6-06 | rifiuti: codice errato contato e `refused`, cinque tentativi poi `cancelled`, conferma locale rifiutata, connessione caduta, `pairingConfirm` con identificativo o fase errati |
| P6-07 | admin: `openPairing`/`pairingStatus`/`pairingConfirm` sul canale reale, correlazione e rifiuti; il listener resta in servizio |
| P6-08 | processo: il residente apre la finestra su richiesta, il controller Rust completa il pairing e il registro contiene la voce senza grant; nessun `longCode` nei byte di rete |
| P6-09 | CLI: console con daemon presente (QR, codice breve, conferma su `/dev/tty`, esito) e comando invariato a stdio con daemon fermo |
| P6-10 | perimetro e compilazione: `qrcodegen` ammesso con zero dipendenze transitive; il workspace compila su Windows |

## Dipendenze

Unica dipendenza nuova: **`qrcodegen = "1.8.0"`** (MIT, di Project Nayuki, zero dipendenze transitive), nel solo crate `totum-cli`, per generare la matrice QR che la console disegna a blocchi UTF-8. La decisione è del proprietario il 13 dicembre 2026; il test di perimetro la ammette insieme al suo grafo vuoto.

## Limiti dichiarati

- Un solo indirizzo per famiglia nel QR; reti con più interfacce possono richiedere la digitazione manuale dell'indirizzo.
- Le due porte ascoltano su tutte le interfacce (`::` dual-stack, con ripiego su `0.0.0.0`): chiunque raggiunga la macchina sulla rete locale può occupare l'unica connessione di una porta e impedire quella del controller legittimo fino alla scadenza. Senza il codice la cerimonia non si completa, e i cinque tentativi limitano le prove, ma il primo arrivato consuma la porta.
- Il firewall di Windows può chiedere l'autorizzazione alla prima finestra.
- Con il canale spento il QR non porta `tls` e il client C2 rifiuterà l'accoppiamento: il canale va abilitato con `totum channel` e il QR rigenerato.
- La console `totum pair` non annulla una finestra che nessun controller ha ancora contattato: attende la scadenza o chiude con `Ctrl-C` lasciando scadere la finestra. L'amministrazione può, con `cancelPairing` (AD-070).

## Dal 22 dicembre 2026: finestra ripresa o sostituita, conflitto esplicito, permessi nella conferma (AD-070, AD-071)

Le regole in cima al modulo cambiano così:

- **Una finestra aperta non blocca mai.** `openPairing` su una finestra viva in `listening` restituisce **la stessa** finestra — stesso `pairingId`, stesso QR e stesso codice breve, le stesse porte in ascolto —: chi la chiede la riprende. Il benvenuto e «Pair a phone» mostrano lo stesso codice, e un'applicazione riavviata ritrova quella dell'esecuzione precedente. Su una finestra in `awaitingConfirmation` o `committing` rifiuta con `alreadyOpen`; l'applicazione riprende quella che segue e, per una che non segue, offre `cancelPairing` e una finestra nuova.
- **Il QR è quello della finestra davvero aperta**: le porte degli `addr` sono quelle dei listener correnti, e dopo un riavvio del daemon la finestra di prima non c'è più — le sue porte sono chiuse — e l'apertura dà un codice nuovo. Lo prova `apps/desktop/src-tauri/tests/pairing_flow.rs`.
- **`cancelPairing`** chiude la finestra corrente: in `listening` ferma il thread di accettazione, chiude le porte e annulla il record con il motivo `cancelled`; in `awaitingConfirmation` vale «Decline» — il telefono riceve `cancelled` con `localConfirmation` — e l'annullamento attende che la cerimonia lo registri, entro 3 secondi; in `committing` non può nulla. Risponde con il rapporto dopo l'annullamento.
- **Il conflitto è esplicito.** Un telefono che porta la chiave di una voce `active` riceve `cancelled` con `alreadyPaired`, il record è annullato (`Record::abandon` se il registro lo rifiuta anche all'inserimento) e la fase va a `failed` con quel motivo; il rapporto porta `conflict` con l'identificativo e il nome della voce attiva. La finestra successiva si apre.
- **La conferma porta i permessi.** `pairingConfirm` con `accepted: true` porta `grants`: il daemon non ne inventa uno, e senza è rifiutato in decodifica. Il clic di conferma è la conferma esplicita dell'ampliamento (ADR-035); i grant entrano nella voce — che nasce `pending` — nello stesso commit che la crea.
- **Scritture sotto il lock della finestra** (revisione di sicurezza): ogni scrittura di `pairing.json` passa dal lock dello stato della finestra e avviene soltanto se il thread è ancora quello della finestra corrente; `openPairing` cambia il token prima di toccare il record; il thread della cerimonia legge l'annullamento a ogni giro e prima di ogni riga.

Le prove: `crates/totum-daemon/tests/pairing_lifecycle.rs` (sei scenari col binario vero), `d12_p6_endpoint.rs` (la seconda apertura restituisce la stessa finestra, `cancelPairing`, il conflitto), le unitarie di `pairing/endpoint.rs` (`a_ceremony_of_a_replaced_window_cannot_write_the_record`, `a_halted_channel_closes_even_with_a_line_waiting`) e del contratto in `crates/totum-contract/tests/ad070_acceptance.rs`.
