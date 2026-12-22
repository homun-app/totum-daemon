# Pairing dell'hub con un controller (D12)

Stato al 13 dicembre 2026: **P1 (record e persistenza), P2 (cerimonia SPAKE2+), P3 (commit, recupero e `totum pair`) e P6 (finestra nel processo residente e console) sono in `main` (P6 con `81d2765`, PR #34); P7 (porta del canale TLS nel QR) è implementato sul branch `d12-p7-channel-port-in-qr`, in attesa di revisione e del merge del proprietario**. Le decisioni di prodotto sono ADR-022 (SPAKE2+), ADR-033 (chiave software vincolata al dispositivo), ADR-034 (nessuna rotazione in banda) e ADR-035 (nessun grant predefinito al pairing); la decisione tecnica del daemon è [AD-040](decisions.md), quella di P6 è AD-046 e quella di P7 è AD-047 ([pairing-endpoint.md](pairing-endpoint.md)). Le prove della cerimonia e del recupero vengono dallo spike E2 del monorepo privato; D12 ne trasporta il modello nel daemon, con il canale di rete locale di P6 e senza client mobile. Il record è poi passato allo **schema 2** con D13 P2 (AD-042): la chiave pubblica del controller entra nel commit e `closed` diventa uno stato terminale.

## Perimetro e punto di stop

D12 associa un controller all'hub con una cerimonia locale: una challenge monouso, un codice lungo per il QR e uno breve per l'inserimento manuale, uno scambio SPAKE2+, un canale provvisorio cifrato per le chiavi pubbliche di identità, un codice di verifica mostrato su entrambe le parti, una conferma locale sul computer e il commit di un'associazione nel registro. Fuori da D12 restano:

- il canale del controller e la prova di possesso (D13);
- la credenziale del relay e il pairing su rete non locale (D13, Q05 e Q22);
- il client mobile e l'interfaccia di conferma grafica: P6 genera il QR e serve le due porte effimere, ma nessun telefono reale partecipa;
- le azioni amministrative dallo stesso account (Q31).

**Ruolo predefinito su Q21.** L'11 dicembre 2026 il proprietario ha deciso la parte del ruolo predefinito (ADR-035 del monorepo): un controller appena accoppiato non ha alcun grant — tipo `paired`, [`ControllerGrants::none()`](../crates/totum-daemon/src/controller_registry.rs), classe massima `h`, nessuna destinazione e nessun tipo ammesso, quindi nessuna visibilità — e i permessi si assegnano soltanto dopo dall'amministrazione locale con conferma esplicita, mai dal pairing. Restano aperti il requisito di sblocco recente del telefono, la matrice delle operazioni e il ripiego sul codice del dispositivo; ADR-033 decide soltanto che la chiave del controller è protetta dall'autenticazione biometrica del telefono, e D12 non anticipa nulla del resto.

## Incrementi

| Passo | Contenuto | Stato |
| --- | --- | --- |
| P1 | record `pairing.json` schema 1, macchina degli stati, scadenza, tentativi, persistenza atomica | implementato |
| P2 | challenge e codici, rafforzamento PBKDF2, SPAKE2+ con `pakery-spake2plus`, canale provvisorio AES-256-GCM, codice di verifica, confine di conferma | implementato |
| P3 | commit dell'associazione nel registro, esito `confirmed` con nonce e MAC, recupero, `totum pair` | implementato |
| P6 | finestra nel processo residente con due porte effimere, QR `totum://pair/1`, console amministrativa di `totum pair` | implementato |
| P7 | porta del canale TLS (`tls=<porta>`) nel QR quando il canale è abilitato; riga nella console | implementato |

P1 non contiene crittografia: non genera chiavi, non deriva chiavi e non verifica MAC. Persiste gli stessi campi che la cerimonia userà. Il registro PAKE del verifier (`w0`, `L`) non è un campo del file: `pakery-spake2plus` lo rappresenta come scalare e punto, e P2 lo ricalcola deterministicamente dal codice e dal `salt` persistiti, sia all'apertura sia dopo un riavvio. La protezione non cambia: chi legge il file legge già la challenge, equivalente per la finestra di pairing, e il confine resta quello dell'account.

## Formato `pairing.json`

Il file vive nella radice già verificata, protetto 0600, limitato a 64 KiB come gli altri documenti amministrati, e termina con un solo a capo.

```json
{
  "schemaVersion": 2,
  "pairingId": "<32 cifre esadecimali minuscole>",
  "state": "open",
  "challenge": "<64 cifre esadecimali minuscole>",
  "salt": "<32 cifre esadecimali minuscole>",
  "expiresAtMs": 1765450000000,
  "attempts": 0,
  "controller": null,
  "outcome": null
}
```

- `pairingId` è 16 byte casuali; identifica la cerimonia e lega esito e recupero. `challenge` sono 32 byte casuali: il codice lungo del QR e il codice breve derivano da qui. `salt` sono 16 byte casuali per il rafforzamento della password PAKE.
- `expiresAtMs` è l'istante di scadenza in millisecondi dall'epoca Unix, calcolato all'apertura; non è mai zero.
- `attempts` conta gli scambi e le conferme fallite; non supera [`MAX_ATTEMPTS`](../crates/totum-daemon/src/pairing/mod.rs).
- `controller`, presente da `proposed` in poi, è `{"id","name","fingerprint","publicKey"}`: identificativo opaco di 32 esadecimali minuscoli scelto dall'hub, nome stampabile di al massimo 64 caratteri, impronta della chiave pubblica del controller in 16 esadecimali minuscoli e la chiave pubblica P-256 compressa in 66 esadecimali minuscoli. La chiave è quella presentata nel payload cifrato della cerimonia; un record schema 1 di D12 ne è privo e la omette finché una nuova cerimonia non lo sostituisce.
- `outcome`, presente soltanto in `confirmed` e `closed`, è `{"nonce","mac"}`: nonce di 16 byte e MAC HMAC-SHA256 di 32 byte, entrambi esadecimali minuscoli. In P1 è persistito e validato nella forma; il calcolo e la verifica appartengono a P3.
- Campi sconosciuti, duplicati, valori con maiuscole, lunghezze diverse o stati incoerenti con la presenza di `controller` e `outcome` rendono il documento inutilizzabile. La versione corrente è 2; un documento schema 1 è letto e trattato come la versione corrente, con `publicKey` assente, e viene riscritto in schema 2 soltanto quando il flusso salva il record. Una `schemaVersion` diversa da 1 e 2 è uno schema futuro: non viene migrata e non viene riscritta.
- Il documento non contiene chiavi private, `K_shared`, password PAKE né codici in chiaro oltre alla materiale casuale della challenge, che è pubblica per costruzione.

## Macchina degli stati

| Stato | Significato | Transizioni ammesse |
| --- | --- | --- |
| assente | nessun pairing, o file rimosso dall'amministrazione | apertura di un pairing |
| `open` | challenge emessa, in attesa del primo scambio | `proposed`, `expired`, `cancelled`, conteggio di un tentativo fallito |
| `proposed` | scambio riuscito, controller descritto, in attesa della conferma locale | `committing`, `expired`, `cancelled`, conteggio di un tentativo fallito |
| `committing` | conferma locale acquisita, esito pronto, associazione in scrittura | `confirmed` |
| `confirmed` | associazione scritta, esito servito con nonce e MAC | nessuna: un nuovo pairing sostituisce il record |
| `closed` | primo collegamento concluso; la chiave è caricata e il record è chiuso | nessuna: un nuovo pairing sostituisce il record |
| `expired` | finestra scaduta senza commit | nessuna: un nuovo pairing sostituisce il record |
| `cancelled` | annullamento locale o tentativi esauriti | nessuna: un nuovo pairing sostituisce il record |

- Una nuova apertura è ammessa soltanto da assente o da uno stato terminale; con `open`, `proposed` o `committing` il rifiuto è `notOpen`. La sostituzione di un record terminale conserva l'esito servito fino a quel momento soltanto nella risposta già consegnata, non nel nuovo file.
- `expire_if_due` agisce su `open` e `proposed` e non su `committing`: una volta acquisita la conferma, la scadenza è valutata nel passo che apre il commit e non può più interromperlo. È lo stesso ordine dello spike (G6): vince chi arriva primo fra commit e scadenza.
- `confirmed` non scade con il tempo: l'esito resta servito entro la conservazione del record.
- Terminale significa `confirmed`, `closed`, `expired` o `cancelled`. Una seconda conferma o un annullamento su un terminale riceve `alreadyResolved` con lo stato corrente; non è un errore di trasporto.
- `closed` è raggiunto oggi soltanto da D13 P3: `Record::close` porta a `closed` un record `confirmed` quando la prima consegna sul canale ha persistito `firstContact`; un record già `closed` non cambia, e ogni altro stato è un rifiuto che non tocca il record. La cerimonia stdio di D12 non chiude il record.

## Scadenza e tentativi

- La finestra dura 120 secondi dall'apertura. Una challenge scaduta non torna valida nemmeno dopo il riavvio del daemon, perché la scadenza è persistita e verificata a ogni transizione.
- Al massimo 5 tentativi per finestra. Ogni scambio o conferma fallita è contata e persistita prima di rispondere; il quinto tentativo fallito porta il record a `cancelled`. Il conteggio non si azzera.
- La scadenza è controllata nella stessa chiamata che decide la transizione, prima di applicarla; se è dovuta, il record passa a `expired` ed è salvato, e la transizione richiesta non avviene.

## Commit dell'associazione (P3)

Il registro dei controller resta in `controllers.json`, il record del pairing in `pairing.json`: due file, quindi due scritture. L'ordine è fissato per non perdere né duplicare un'associazione:

1. `proposed` → `committing`, con `outcome` già calcolato e persistito; questa scrittura è il punto di non ritorno della conferma locale.
2. inserimento nel registro con la voce descritta (`insert_paired(id, name, publicKey)` e grant `none`): identificativo, nome e chiave pubblica P-256 compressa finiscono in `controllers.json` (dallo schema 3 di D13 P2; da N2 il documento è scritto nello schema 4); **questa scrittura è il punto di commit dell'associazione**.
3. `committing` → `confirmed`.

Con D13 P2 la chiave del controller è persistita dal commit: la stessa chiave è anche nel blocco `controller` di `pairing.json`, e serve alla prova di possesso del canale. Un'associazione creata prima di questo passo non ha chiave e non può autenticarsi sul canale: serve un nuovo pairing. La voce senza chiave resta nel registro, non autenticabile, finché l'amministrazione locale non la revoca.

All'apertura, un record `committing` viene riconciliato in avanti: se il registro contiene l'identificativo, il passo 2 era avvenuto e il record passa a `confirmed` senza riscrivere il registro; se non lo contiene, il passo 2 può essere ripetuto con lo stesso identificativo (l'inserimento è idempotente per identificativo) e poi il record passa a `confirmed`. Non esiste un ritorno a `proposed`: la conferma locale è già avvenuta e non viene chiesta due volte. Una scadenza sopraggiunta dopo il passo 1 non interrompe il commit.

L'evento `controllerChanged` e la revisione dei grant seguono il percorso dell'amministrazione (D10): grant `none` non ampliano nulla e non richiedono una seconda conferma oltre a quella della cerimonia.

## Cerimonia e codici (P2)

Parametri fissati dallo spike e da ADR-022, da attuare nel passo P2:

- suite SPAKE2+ P-256-SHA256-HKDF-SHA256-HMAC-SHA256 di RFC 9383, con `pakery-spake2plus` 0.6.2 (checksum `7cc5b0ab63faeb66b6ad1e152f2322baf04756f89dbfbf67ab3ad20410b48bf7`);
- rafforzamento della password PAKE con PBKDF2-HMAC-SHA256, 1000 iterazioni e il sale della challenge;
- chiavi derivate da `K_shared` con HKDF-SHA256 senza sale e le etichette `totum-e2/v1/pairing-channel/aead-key`, `totum-e2/v1/recovery/mac-key`, `totum-e2/v1/verify/mac-key`;
- canale provvisorio AES-256-GCM con la chiave del canale; entro il canale viaggiano le chiavi pubbliche di identità e i nomi, mai la password;
- codice di verifica di 8 cifre: HMAC-SHA256 con la chiave di verifica su chiave pubblica hub ‖ chiave pubblica controller ‖ digest del transcript, troncamento dinamico come in RFC 4226 sezione 5.3;
- esito e recupero senza cifratura né segreti: pairing ID, nonce, stato e MAC; una risposta a una richiesta di recupero deve riportare il pairing ID e la nonce di quella richiesta ed è respinta prima di qualunque transizione se riferita a una richiesta diversa;
- nessuna associazione senza la conferma locale esplicita; un intermediario che conosce il codice produce due codici di verifica diversi e la richiesta di conferma mostra il nome e l'impronta dell'attaccante.

Lo spike persisteva il registro PAKE (`w0`, `L`) nel file di pairing. Il daemon non aggiunge quei campi: `pakery-spake2plus` riceve `w0` e `L` all'inizio dello scambio, ma entrambi derivano in modo deterministico dal codice rafforzato con PBKDF2 e dal `salt`; `challenge` contiene già il materiale da cui il codice lungo e quello corto si calcolano. Ricalcolare il verifier all'apertura e dopo un riavvio produce lo stesso risultato senza persistere altro materiale, e nessun esito lo conserva. Il QR trasporta il codice lungo e l'inserimento manuale il codice corto (security.md, cerimonia): i due codici sono password diverse dello stesso protocollo. `ProverState` di `pakery-spake2plus` non è clonabile, quindi un client non può tentare due `shareP` sulla stessa finestra: il controller dichiara con `CodeChoice` quale codice ha usato e l'hub deriva soltanto quel verifier. La dichiarazione rivela il tipo del codice, non il codice; un verifier che non conferma è un tentativo fallito contato, come nello spike.

Le dipendenze nuove ammesse da P2 sono `pakery-spake2plus` 0.6.2 e, per le primitive, `hmac` 0.13.0, `hkdf` 0.13.0, `pbkdf2` 0.13.0 e `aes-gcm` 0.11.1, compatibili con `sha2` 0.11 e `digest` 0.11 già presenti; completano il grafo `pakery-core` e `pakery-crypto` 0.6.2 (suite P-256 e `CpaceGroup`), `rand_core` 0.10.1 per il generatore richiesto dai crate e `zeroize` 1.9.1 per cancellare il materiale transitorio. Nessun'altra crate entra senza una decisione registrata; il test del perimetro delle dipendenze è aggiornato, non disattivato, e ammette il grafo esatto risolto da `cargo metadata`.

## Attuazione di P2

Il modulo `pairing::ceremony` è una libreria senza trasporto: il ruolo dell'hub è il `Verifier` di SPAKE2+ e il controller è il `Prover`, simulato dai test. Il confine è esplicito:

- `codes(&Record)` deriva i due codici dalla challenge: il lungo è la challenge in esadecimale minuscolo (`LONG_CODE_CHARS` = 64, per il QR), il breve è di 6 cifre e vale `HMAC-SHA256(challenge, "totum-e2/v1/pairing/short-code")[..8]` interpretato in big-endian modulo 10⁶.
- `password_scalars(code, salt)` compone l'ingresso come RFC 9383 §3.2 — lunghezze a 8 byte little-endian e le identità fisse `totum-controller` e `totum-hub` — e applica PBKDF2-HMAC-SHA256 con 1000 iterazioni e il sale del record; le due metà da 40 byte dell'uscita (80 byte in totale) sono ridotte con `scalar_from_wide_bytes` dopo il riempimento a 64 byte. Il verifier `(w0, L)` si ricalcola da qui e non viene mai persistito.
- `start(&mut Record, now, choice, shareP)` verifica la scadenza e lo stato `open`, deriva il solo verifier del codice dichiarato e restituisce `shareV` e `confirmV`. Una conferma che non verifica produce `CeremonyError::ConfirmationFailed`; il conteggio dei tentativi resta al chiamante con `Record::refuse`.
- `Waiting::finish(confirmP)` deriva dal segreto condiviso, con HKDF-SHA256 senza sale e le etichette `totum-e2/v1/pairing-channel/aead-key`, `totum-e2/v1/recovery/mac-key` e `totum-e2/v1/verify/mac-key`, la chiave AES-256-GCM del canale, quella di recupero di P3 e quella del codice di verifica.
- La `Session` cifra e decifra il canale provvisorio (nonce di 12 byte in testa e AAD uguale al contesto `totum-e2/v1/pairing;id=<pairingId>`), apre la descrizione del controller — schema 1, nome stampabile fino a 64 caratteri, chiave pubblica P-256 compressa di 33 byte verificata sul gruppo e non identità — e produce il codice di verifica di 8 cifre con il troncamento dinamico di RFC 4226 §5.3.
- Il codice di verifica lega `chiave pubblica hub ‖ chiave pubblica controller ‖ K_shared`. È una deviazione da E2, che usava il digest del transcript: `pakery-spake2plus` non espone il transcript, e `K_shared` lo impegna per costruzione. Un cambio di una delle due chiavi cambia il codice.

Il generatore della cerimonia (`PlatformRng`) riempie un buffer di 512 byte da `platform::random_bytes` e implementa `Rng`/`TryCryptoRng` con errore `Infallible`, come richiedono `Prover::start` e `Verifier::start`; esaurire il buffer è un errore di programmazione e interrompe con un panic, ammesso dal contratto di `rand_core` per i generatori infallibili. Nessuna chiave privata, `K_shared` o password PAKE viene scritta su file.

## Prove (P2)

Le prove d'integrazione in `crates/totum-daemon/tests/d12_ceremony.rs` usano un controller simulato con `pakery_spake2plus::Prover` e ripetono **in modo indipendente** le etichette HKDF e il troncamento RFC 4226, così un'etichetta o un limite cambiato nel modulo rompe la prova. Coprono: cerimonia completa con il codice lungo e con il breve; codice sbagliato e conferma alterata rifiutati e conteggiati con `Record::refuse`; canale che rifiuta messaggi alterati e sessioni di un'altra finestra; payload non canonico (schema futuro, nome vuoto, carattere di controllo, nome oltre 64 caratteri, chiave di 32 byte, esadecimale non valido, codifica non SEC1, campo sconosciuto) rifiutato come `Payload`; codice di verifica uguale sui due lati e diverso quando cambia una delle due chiavi pubbliche; impronta e proposta del controller; scadenza e stato non aperto rifiutati da `start`. Le 5 prove di libreria coprono codici, determinismo e separazione di dominio della password, materiale malformato, contesto legato al pairing e il confine di stato di `start`.

## Prove (P1)

Le prove d'integrazione in `crates/totum-daemon/tests/d12_pairing.rs` usano radici temporanee sotto `target/` e coprono: apertura e forma canonica del documento; transizioni ammesse e rifiuti `notOpen`, `alreadyResolved`; scadenza persistita e non reversibile nemmeno dopo il ricaricamento; conteggio dei tentativi fino a `cancelled`; incoerenze fra stato, `controller` e `outcome`; schema futuro; documento oltre il limite; scrittura atomica con temporaneo protetto e sostituzione; ricaricamento di `open`, `proposed` e `confirmed`; assenza del file come stato iniziale e nessuna scrittura durante una lettura.

## Attuazione di P3

`pairing::commit` contiene commit e recupero. L'esito `{nonce, mac}` è calcolato una sola volta prima del commit: la nonce è la `recoveryNonce` scelta dal controller nel payload cifrato e il MAC è `HMAC-SHA256` con la chiave di recupero derivata dalla cerimonia sui soli valori noti a entrambe le parti — etichetta `totum-e2/v1/recovery/outcome`, identificativo del pairing, nonce e impronta della chiave del controller, tutti in esadecimale minuscolo. L'hub conserva il MAC e non lo ricalcola: la chiave di recupero non è persistita, quindi `recover` è una lettura che serve soltanto una richiesta esatta `{pairingId, nonce}` e non cambia stato.

Il commit segue l'ordine fissato: `prepare` porta il record a `committing` con l'esito persistito — punto di non ritorno della conferma locale —, `register` inserisce la voce con `ControllerGrants::none()` — punto di commit — e `confirm_and_save` porta il record a `confirmed`; la durabilità riportata è la peggiore fra le due scritture del record. L'inserimento è idempotente per identificativo: una voce già attiva con lo stesso nome e grant vuoti non riscrive il registro e non pubblica un secondo evento, mentre una voce con lo stesso identificativo ma contenuto diverso è un conflitto esplicito. `reconcile` porta in avanti un record `committing` trovato all'apertura con lo stesso identificativo, senza chiedere una seconda conferma; un secondo `reconcile` non fa nulla.

`pairing::flow` guida la cerimonia su standard input e output, una riga JSON per messaggio. Non è il canale del controller: è il canale locale di prova di `totum pair`, e QR, client mobile e rete restano fuori da D12. L'hub emette `window` (`pairingId`, `longCode`, `shortCode`, `salt`, `expiresAtMs`), `shareV`, `refused`, `verify`, `confirmed`, `cancelled` ed `error`; il controller invia `share`, `confirm`, `payload` e `cancel`. Ogni riga porta `schemaVersion` 1, i campi sconosciuti rifiutano il messaggio senza cambiare stato e una riga oltre 64 KiB chiude il canale. `window.salt` è necessario perché il controller deriva la password PAKE dal codice e dal sale: è materiale pubblico, già presente in `pairing.json`. Prima di aprire una nuova finestra un record `committing` viene riconciliato in avanti e un record `open` o `proposed` vivo impedisce l'apertura; un record scaduto viene salvato come `expired`.

`totum pair` tiene il lock esclusivo per l'intera cerimonia e chiede la conferma dalla console del terminale, mai dal canale: un controller che conosce il codice non può confermare al posto dell'utente. `totum pair cancel` annulla una finestra ancora aperta e `totum pair recover --pairing-id <hex> --nonce <hex>` serve l'esito in sola lettura, senza lock, stampando `{pairingId, nonce, state, mac}`.

## Prove (P3)

Le 5 prove d'integrazione in `crates/totum-daemon/tests/d12_pair.rs` collegano un controller `Prover` a `pairing::flow` con una coppia di socket in memoria e ripetono in modo indipendente codici, etichette HKDF e MAC. Coprono: cerimonia completa con commit, voce attiva con grant vuoti, evento `paired` e recupero; conferma locale rifiutata che non lascia associazioni e chiude il record `cancelled`; `committing` riconciliato in avanti dopo una caduta fra intento e registro, con secondo `reconcile` inerte e MAC verificato dopo il riavvio; finestra aperta che rifiuta una seconda cerimonia, annullamento idempotente e recupero di sola lettura con `NotFound`, `NotConfirmed`, `Mismatch` e `InvalidRequest`; canale che conta un rifiuto e rifiuta un tipo, un campo o un codice sconosciuto. La prova del payload in `d12_ceremony.rs` verifica anche che nonce e chiave in maiuscolo siano rifiutati.

## Vettori dorati per il client (12 dicembre 2026)

L'incremento di sole prove del 12 dicembre 2026 aggiunge `crates/totum-daemon/tests/d12_golden_vectors.rs` e il file `crates/totum-daemon/tests/fixtures/d12-pairing-vectors-v1.json`, destinati al passo C1.2 del client mobile privato. Non cambia il comportamento del daemon, non aggiunge dipendenze e non attiva la feature `test-utils` di `pakery`: gli ephemeri del prover e del verifier sono fissati da un generatore deterministico passato alle API pubbliche `Prover::start` e `Verifier::start`.

Il vettore contiene i due codici, `w0`, `w1` e il punto `L` per entrambi, `shareP`, `shareV`, `confirmV`, `confirmP`, `K_shared`, le tre chiavi HKDF, il codice di verifica di 8 cifre, l'impronta del controller, il MAC dell'esito e il testo cifrato del canale con la sua AAD. Tutti i valori sono sintetici: nessuna chiave reale e nessun segreto di una cerimonia vera. La seconda prova completa una cerimonia con il percorso reale dell'hub e confronta codice di verifica, chiave di recupero, canale e MAC dell'esito (via `pairing::commit::outcome`) con le derivazioni ripetute nel test, così il vettore non dipende soltanto dalle formule del client.

Per rigenerare il file, soltanto quando il protocollo cambia:

```bash
cargo test -p totum-daemon --test d12_golden_vectors -- --ignored regenerate_golden_vectors
```

Il test `the_committed_vectors_match_the_ceremony` fallisce se il file non coincide con la cerimonia, quindi una modifica del protocollo o del vettore non può passare inosservata. Il repository privato del client copia il file e ne registra l'impronta nel proprio manifest delle fixture.

## Finestra nel residente (P6, 13 dicembre 2026)

Il proprietario ha autorizzato il 13 dicembre 2026 l'incremento «finestra di pairing nel processo residente, endpoint di rete e QR, senza `longCode` in rete», registrato come AD-046 e specificato in [pairing-endpoint.md](pairing-endpoint.md). Il modulo [`pairing::endpoint`](../crates/totum-daemon/src/pairing/endpoint.rs) crea il servizio all'avvio del residente senza porte in ascolto; `openPairing` apre al massimo una finestra viva per radice, con due porte effimere: la porta QR serve il percorso che invia subito `share` e non riceve mai `window`, la porta manuale invia prima `window` senza codici e serve il percorso con il codice breve. Il codice lungo sta soltanto nel QR, che è il canale fuori banda; nessuna riga di rete lo contiene. Il commit passa al thread dell'hub, che resta l'unico proprietario del journal (AD-029), e la riconciliazione di un `committing` residuo passa dallo stesso percorso. Il canale amministrativo serve `openPairing`, `pairingStatus` e `pairingConfirm` con le stesse regole di correlazione e di servizio di `getStatus`; `totum pair` diventa la console della finestra (QR, URI, indirizzi, codice breve, codice di verifica e conferma da `/dev/tty`) e resta a stdio con il daemon fermo. Unica dipendenza nuova: `qrcodegen = "1.8.0"` nel solo crate `totum-cli`, con zero dipendenze transitive.

Le prove sono `crates/totum-daemon/tests/d12_p6_endpoint.rs` (9 casi, con un controller Rust reale sulle due porte), `d12_p6_process.rs` (il residente reale con il registro finale senza grant e nessun `longCode` nei byte di rete), il test di unità dell'instradamento amministrativo e `crates/totum-cli/tests/d12_p6_cli.rs` (console su un terminale vero con un endpoint che parla il contratto, e cerimonia a stdio invariata con il daemon fermo). La prova dei cinque tentativi ha trovato un difetto latente di P3: `flow::refuse` propagava `AttemptsExhausted` prima di inviare l'ultimo `refused` e il `cancelled`, quindi il controller vedeva solo quattro rifiuti; la correzione invia entrambi i messaggi dopo aver già persisto il conteggio.

## Porta del canale TLS nel QR (P7, 13 dicembre 2026)

D12 P7, registrato come AD-047, porta nel QR la porta del canale TLS del residente perché il client C2 possa raggiungerlo dopo la cerimonia. `resident::start` passa a `pairing::endpoint::Service` la porta del listener già aperto — `Some` solo con `channel.json` abilitato e bind riuscito, `None` altrimenti — e `build_qr` aggiunge `&tls=<porta>` dopo `name` e prima degli `addr`. La porta è canonica per costruzione (`u16`, 1024–65535, senza zeri iniziali); il servizio non apre né chiude il listener e il contratto `PairingOpened` non cambia. Senza canale il QR resta quello di P6. `totum pair` stampa `Canale TLS: porta <n>` oppure l'avviso `Canale TLS: non abilitato (totum channel enable)`. Le prove sono il test di unità di `build_qr`, le due prove di processo in `d12_p6_process.rs` (con e senza `channel.json`, con la porta che risponde TCP) e le due prove della console in `d12_p6_cli.rs`.

## Ciclo di vita del pairing: la voce `pending` (AD-070, 22 dicembre 2026)

Il primo collaudo con un telefono vero ha mostrato il difetto di progetto: la voce del controller nasceva `active` al commit, prima che il telefono avesse ricevuto l'esito, e ogni interruzione lasciava nell'hub una voce attiva che il telefono considerava fallita. Dal 22 dicembre 2026 ([decisions.md](decisions.md), AD-070):

- **`pairing.json` passa allo schema 3.** Il record porta i `grants` scelti alla conferma (`{"maxClass","destinations","kinds","actions"}`, la stessa forma dell'elenco dei controller) da `committing` in poi: una riconciliazione dopo un riavvio crea la voce con i permessi che l'utente ha confermato. Un documento di schema 1 o 2 si legge senza grant e si riscrive nel 3; non può portare il campo.
- **Il commit crea una voce `pending`**, con la scadenza di [`PENDING_TTL_MS`](../crates/totum-daemon/src/controller_registry.rs) — dieci minuti dal commit — nel registro (schema 5, [administration.md](administration.md)). Diventa `active` soltanto al primo contatto autenticato sul canale, che è la prova di possesso della chiave (D13 P2). Una voce `pending` non riceve né invia nulla oltre al primo contatto e scade da sola, revocata dal residente al primo giro e ogni dieci secondi.
- **La riconciliazione di un `committing` all'apertura** — quella che c'è sempre stata — crea al massimo una voce `pending`, con la scadenza contata dall'istante della riconciliazione: se il telefono ha davvero l'esito si attiva al primo contatto, altrimenti sparisce.
- **Un nuovo pairing con la stessa chiave** di una voce `pending` la sostituisce passando da `Registry::revoke`: `controllerChanged` `revoked` per la voce sostituita e `paired` per la nuova, nel journal, e `controller.revoked` nel log del processo. Una voce `revocata` cede la chiave come già faceva. Una voce **`active` con la stessa chiave è un conflitto**: la cerimonia risponde al telefono `cancelled` con il motivo `alreadyPaired`, il record è annullato e il rapporto di `pairingStatus` nomina la voce in conflitto (`conflict {controllerId, name}`), così il computer può offrire di revocarla.
- **`cancelPairing`** (superficie A) annulla la finestra corrente dal computer: in ascolto chiude le porte, in attesa della conferma vale «Decline» e il telefono riceve `cancelled` con `localConfirmation`; in commit non può nulla. `PairingReason::Cancelled` dice che la finestra è stata annullata da questo computer. La console `totum pair` non lo usa e conferma sempre con `GrantSet` vuoto: i permessi si danno poi con `totum controllers grants`.

Le prove sono `crates/totum-daemon/tests/pairing_lifecycle.rs` (i sei scenari del proprietario, col binario vero e un telefono a chiave fissa), `d12_pair.rs`, `d12_p6_endpoint.rs`, `d12_pairing.rs` e `d13_registry.rs` adeguati al nuovo modello, e le unitarie di `pairing/{commit,endpoint}.rs` e `controller_registry.rs`.

## Limiti noti

- Il record terminale resta nel file finché un nuovo pairing lo sostituisce: il pairing non ha una retention propria, anche se l'evento `paired` passa dal journal condiviso.
- `totum pair` con il daemon fermo parla ancora il canale stdio e tiene il lock esclusivo per l'intera cerimonia; con il residente vivo usa la console amministrativa, che non richiede il lock. Il client mobile, la conferma grafica e il pairing fuori dalla rete locale restano fuori (D13).
- La voce del controller nasce con i permessi che la conferma porta (AD-071): l'applicazione li sceglie nel foglio e la console della CLI conferma con l'insieme vuoto, che non dà visibilità, e i permessi si danno poi con `totum controllers grants`. Il ruolo predefinito deciso dal daemon (Q21, ADR-035) resta fuori: è l'utente a scegliere, ogni volta. `totum pair recover` serve l'esito ma non dimostra la posizione del controller (prova di possesso, D13).
- La console non annulla una finestra che nessun controller ha ancora contattato: attende la scadenza di 120 secondi o chiude con `Ctrl-C` lasciando scadere la finestra. Nessun telefono reale completa il pairing in D12 P6: il controller delle prove è Rust e le porte effimere non sostituiscono il client.
- Un client C1 rifiuta `tls` come parametro sconosciuto: finché il client C2 non è distribuito, client e daemon si aggiornano insieme e il QR con canale non è leggibile dalle build C1.
