# Evidenze CI e correzioni dell'harness

Stato al 9 dicembre 2026. D3 è chiuso secondo AD-026; restano fuori copertura i confini elencati nelle sezioni sotto. Una suite compilata, avviata o andata in timeout non equivale a una suite superata. D4, D5.1, D5.2, D5.3, M7.1, C2 e C4 hanno evidenze di CI nei run citati sotto.

## Esecuzioni osservate

| Commit e run | Esito | Evidenze |
| --- | --- | --- |
| `473ab73`, [46010768568](https://github.com/homun-app/totum-daemon/actions/runs/46010768568) | 6 job verdi, 4 falliti | Registro reale Windows, verificatore systemd, TB-08 Linux con due account reali, self-test TB-08 su macOS/Linux e whitespace passati. Matrice Rust fermata da tipo umask non portabile e dipendenze mancanti per i metadati offline. Account Windows non creato per descrizione troppo lunga. |
| `70e064c`, [46020171656](https://github.com/homun-app/totum-daemon/actions/runs/46020171656) | 8 job verdi, 2 falliti | Matrice Rust Linux e Windows passate; riconfermati tutti i sei job già verdi. macOS fallisce nella libreria per lock intermittente. Il job Windows dedicato verifica account, SID, token non elevato e scrittura, poi va in timeout nella suite `config`; fallisce anche la rimozione dell'albero. |

| `22c7018`, [46025919180](https://github.com/homun-app/totum-daemon/actions/runs/46025919180) | 9 job verdi, 1 fallito | macOS e diagnostica passati. Il job Windows verifica il token e ora completa la pulizia; i log mostrano letture di `state.lock` rifiutate (errore 33), errore 5 alla sostituzione con lettore concorrente e mancato stop del lettore dopo il panico del writer. |

| `97b5d9d`, [46031117777](https://github.com/homun-app/totum-daemon/actions/runs/46031117777) | 9 job verdi, 1 fallito | Tutte le sei suite Windows sono state eseguite senza timeout. Snapshot e stop corretti; regressione del lettore aperto e prova concorrente fallite con errore 5. Startup passata (11 prove). Falliscono anche due aspettative di durabilità su Windows e il caso di rinomina di directory contenente un lock vivo. Pulizia riuscita. |

Nel secondo run il rifiuto del daemon con token elevato è passato: uscita 1, diagnosi esplicita e nessuna radice creata. Il processo dell'account effimero ha riportato `tokenElevation=0`, `administratorRole=False` e `writeCheck=ok`. Le suite Windows successive a `config` non sono state raggiunte.

## Correzione locale dei test macOS

Il fallimento `AlreadyRunning` in `migration_failures_before_the_commit_preserve_the_original_generation` è stato riprodotto alla settima ripetizione della libreria. Le transizioni rilascio-riacquisizione di `config` erano coordinate soltanto con gli avvii dei propri figli: gli avvii di `identity` erano fuori dal mutex. Un figlio può trattenere il descrittore ereditato fino a `exec`; la semantica del lock è già coperta dalla prova sul descrittore duplicato.

Il modulo privato `test_support`, compilato soltanto con `cfg(test)`, condivide ora la coordinazione fra entrambi i moduli. Il mutex protegge soltanto lo spawn e le transizioni interessate, non l'intera durata dei figli o l'intera suite. Nessuna modifica al lock operativo e nessun retry.

La nuova regressione sullo spawn è fallita senza la protezione ed è passata con essa. Dopo la correzione sono passate 30 esecuzioni consecutive della libreria con il parallelismo predefinito, oltre alla suite completa. La libreria macOS conta ora 105 test: 103 eseguiti e due helper ignorati, avviati dalle prove di arresto.

## Diagnostica e pulizia Windows da verificare in CI

Il run non consente di attribuire il timeout a un test specifico: `Invoke-AsUser` sollevava l'eccezione prima di restituire i percorsi dei log al chiamante. La causa del blocco resta quindi sconosciuta.

L'harness ora:

- usa un'attesa comune e limitata per processi del runner e dell'account di prova;
- stampa stdout/stderr anche al timeout, con PID, CPU, handle e nomi dei discendenti prima della terminazione; non legge ambiente o righe di comando;
- riporta avanzamento ogni 30 secondi e usa i nomi dei test e `--nocapture`; il limite di 600 secondi non è aumentato;
- mostra l'esito della terminazione del processo;
- prima di cancellare l'account, termina i suoi processi e rimuove il solo sottoalbero `src` con quel token. Le radici di stato hanno DACL per il solo proprietario: non si presume che il token del runner possa cancellarle. Le ACL operative non vengono indebolite;
- continua i tentativi separati di rimozione di account, profilo e albero anche se la pulizia della sorgente fallisce.

`windows-harness-selftest.ps1` carica soltanto le definizioni di funzione, senza eseguire il corpo operativo. In locale ha verificato con processi reali timeout e conservazione di entrambi i flussi, uscita 7 conservata, e rimozione del solo sottoalbero sintetico con spazi e apostrofi nel percorso. Per quest'ultima prova sono simulati esclusivamente cambio di account e arresto per nome utente: non dimostra DACL o pulizia Windows reale. Il test del timeout è fallito prima della correzione ed è passato dopo. Il workflow esegue questo self-test prima dell'harness Windows.

La verifica locale ha usato una distribuzione portabile ufficiale PowerShell in una directory temporanea esterna al repository, senza installazione di sistema. Nessun account locale è stato creato. Restano da rieseguire in CI il ramo Windows di diagnostica e terminazione, le prove di stato e la pulizia completa.

## Verifiche locali

Sono passati formato, Clippy con warning come errori, suite completa e build con lockfile e modalità offline su macOS, oltre a Clippy per `x86_64-pc-windows-gnu`. La compilazione incrociata non esegue i test Windows. Le due prove systemd che ritornano su macOS non costituiscono evidenza systemd locale; l'evidenza reale proviene dalla CI Linux.

Restano aperti login reale, isolamento fra account su macOS e Windows, casi manuali del proprietario estraneo e durabilità alla perdita di alimentazione. Nessuna attivazione dell'avvio automatico, release o deployment è inclusa in queste correzioni.

## Regressioni Windows dopo il terzo run

Le snapshot dei test mantengono il nome di `state.lock` ma ne escludono il contenuto prima della lettura. Il file resta bloccato e i confronti dei file applicativi restano integrali. Il lettore concorrente riceve lo stop anche durante l’unwinding del writer. Entrambe le regressioni sono fallite prima della correzione e passate dopo su macOS. Lo stesso difetto di lettura del lock è stato corretto negli helper di lock e avvio.

Una nuova prova Windows mantiene un lettore aperto per tutta la sostituzione e controlla vecchio handle, nuovo contenuto e scomparsa del temporaneo. Nel commit `97b5d9d` il backend usava ancora la sola `MoveFileExW`: la prima esecuzione nativa della prova ha isolato e riprodotto il rifiuto. La successiva correzione usa `std::fs::rename` della toolchain fissata (AD-013), con percorso alternativo POSIX già implementato dalla libreria standard. Nessun retry né aumento del timeout.

Le prove d’identità distinguono ora il commit Windows non durevole dalla durabilità Unix; la prova del lock verifica anche il caso Windows che impedisce la rinomina fino al rilascio. Il primo run ha raggiunto tutte le suite, con una sola prova fallita in ciascuna di `config`, `identity`, `lock`, `platform_windows` e libreria. Si richiede una nuova CI per confermare queste correzioni.

## Verifica nativa della correzione Windows

Nel [run 46033261562](https://github.com/homun-app/totum-daemon/actions/runs/46033261562) sul commit `c87f3e0` il job Windows non elevato è passato: 48 prove `config`, 13 `identity`, 13 `lock`, 6 `platform_windows`, 11 `startup` e 83 di libreria, per 174 prove eseguite. I tre helper ignorati sono avviati dalle prove che li usano; le due prove del registro sono escluse qui e passano nel job dedicato. Sono passati anche creazione dell’account, confronto del SID, token non elevato, rifiuto del token elevato e pulizia dell’albero/account.

La prova col vecchio lettore aperto e quella dei venti salvataggi concorrenti sono passate. La prova del lock ha osservato il rifiuto di rinominare la directory con lock vivo e il successo dopo il rilascio. I log non contengono errori di pulizia. L’esito aggregato del run va verificato separatamente: al momento di questa annotazione i due job macOS sono ancora in coda; nessun successo Windows viene usato come sostituto della CI macOS.

## Verifica aggiuntiva dell’osservatore POSIX

Il [nuovo harness di ciclo di vita](process-lifecycle.md) rende riproducibile la perdita dello stato con `SIGCHLD` ignorato e verifica il ripristino nel padre. I tre casi e la mutazione negativa sono verificati localmente senza elevazione. Due job aggiuntivi eseguono anche il confronto tra UID su macOS e Linux nei soli runner; il loro esito richiede la nuova CI. Nessuna modifica ai segnali del daemon e nessun account locale creato. Il tentativo locale precedente resta non conclusivo: non aveva raccolto i dati necessari per attribuirne retroattivamente la causa.


## Journal D4 e soglia operativa

Il [run 46173713652](https://github.com/homun-app/totum-daemon/actions/runs/46173713652), commit `843d47c` del branch `fabio/d4-redb`, ha superato tutti i 12 job su macOS, Linux e Windows. Il [job Windows con token non elevato](https://github.com/homun-app/totum-daemon/actions/runs/46173713652/job/141067607538) ha eseguito 11 test di integrazione journal con esito positivo e 4 helper ignorati dalla suite principale. I test di libreria hanno registrato 120 passati, 5 ignorati e 2 filtrati. Fra i test superati c'è la simulazione di un annullamento fallito, che impone la riapertura del journal.

Questo run verifica la soglia operativa. Il tetto rigido di crescita e la durabilità dopo perdita di alimentazione restano fuori dalla copertura. Il caso di `state.lock` o `identity.json` con proprietario estraneo resta da verificare separatamente.

Dopo il merge in `main`, la suite `journal` è eseguita stabilmente sui runner nativi: la matrice `rust` su Ubuntu esegue l'intero workspace e il job Windows con token non elevato esegue `--test journal` con l'account effimero. Il [run 47075769282](https://github.com/homun-app/totum-daemon/actions/runs/47075769282) sul commit `cfadb6c` ha tutti i 12 job verdi, inclusi entrambi; lo stesso vale per i run [47074846797](https://github.com/homun-app/totum-daemon/actions/runs/47074846797) (`05598f5`) e [47075470304](https://github.com/homun-app/totum-daemon/actions/runs/47075470304) (`a668189`). Il tetto rigido non è una copertura mancante: il contratto registrato in AD-025 lo esclude e dichiara la soglia preventiva. Restano fuori dalla copertura la durabilità dopo perdita di alimentazione, l'isolamento fra account e il proprietario estraneo di `state.lock` o `identity.json`.

## Canale amministrativo D5.1 verificato in CI

Il [run 46297097304](https://github.com/homun-app/totum-daemon/actions/runs/46297097304) sul commit `cf976bb` del branch `fabio/d4-redb` ha superato tutti i **12 job**: `whitespace`, matrice `rust` su Ubuntu, macOS e Windows, verificatore systemd reale, registro Windows su chiavi isolate, TB-08 con due account su Linux, self-test TB-08 su macOS e Linux, job Windows con token non elevato e i due job di ciclo di vita su macOS e Linux.

Il canale amministrativo e `totum status` sono stati eseguiti e **validati su macOS**, dove il canale è attivo, con radici temporanee sotto `/tmp`: 10 prove di libreria e 13 d'integrazione del canale, più le 5 prove della CLI, oltre alla suite `startup` aggiornata per attendere `admin.sock`. I casi coperti includono il recupero del residuo con evidenza persistita, la conservazione di un socket senza evidenza o con evidenza invalida o discordante e il riavvio con un'evidenza orfana valida seguito da `totum status`. Su Linux e Windows i job compilano ed eseguono il workspace con il comportamento precedente a D5.1: i file del canale sono vuoti per `cfg`, il crate `totum-cli` non dipende dal daemon e la riga di prontezza non nomina l'endpoint. La **CI Linux e Windows verifica quindi la compatibilità del workspace**, non il canale.

Il run precedente [46186637385](https://github.com/homun-app/totum-daemon/actions/runs/46186637385), sullo stesso branch al commit `fcb0de8`, falliva in due job, entrambi ora verdi:

- `rust (ubuntu-latest)` rifiutava `remove_entry_if` come metodo mai usato: la rimozione ricontrollata era compilata soltanto sul percorso macOS. Il commit `cf976bb` la compila soltanto dove è usata.
- `SIGTERM e stato del processo (macos-latest)` falliva perché la radice di prova produceva un `admin.sock` di 132 byte, oltre il limite `sun_path` di 103, e il daemon rifiutava l'avvio prima della prontezza. Il commit `cf976bb` accorcia la radice del ciclo di vita sotto `/tmp`.

Le correzioni non aumentano timeout né aggiungono ritentativi. Esiti e limiti del canale sono in [admin.md](admin.md) e nella decisione AD-015; restano fuori copertura la verifica del canale fra due account reali, l'interruzione esattamente fra `bind` ed evidenza, la saturazione degli otto slot e la durabilità alla perdita di alimentazione. Il controllo dell'identità e la rimozione restano operazioni distinte.

Il successivo run [46423746578](https://github.com/homun-app/totum-daemon/actions/runs/46423746578) sul commit `d60198b` è parimenti verde, 12 job, con lo stesso perimetro.

## Host degli adapter D6 verificato in CI

Il [run 46884692365](https://github.com/homun-app/totum-daemon/actions/runs/46884692365) sul commit `8152e69` del branch `fabio/d6-adapter-host` ha superato tutti i **12 job**. Il primo tentativo ha annullato due job macOS senza assegnare un runner; la riesecuzione dei soli job falliti li ha completati entrambi. La matrice `rust` ha eseguito le 13 prove d'integrazione C01–C12 su Ubuntu, macOS e Windows; su Windows il passo esplicito `cargo test -p totum-reference-adapter --locked` ha eseguito il pacchetto dell'adapter oltre alla suite fuori dallo stato. Formato, `clippy` con warning come errori, build e il resto dei job sono verdi.

Le prove coprono spawn reale del processo, handshake compatibile e incompatibile, discovery con due esecuzioni distinte della stessa conversazione, attach e detach, eventi contestuali, operazioni sintetiche, crash dopo l'accettazione, frame ostili, stderr continuo limitato, quarantena e arresto senza figli residui. C07 resta l'assenza di una decisione remota rappresentabile, non un rifiuto lessicale; C12 verifica i processi residui solo su Unix. Il riferimento non è abilitato nel daemon residente e nessun adapter di prodotto è coinvolto. Dettagli e limiti in [adapter-host.md](adapter-host.md).

## Prontezza letta a metà nei test

Un'esecuzione locale completa del 2 dicembre 2026 ha fallito `the_daemon_reports_its_own_version_and_the_initial_identity` con la riga di prontezza troncata a «(al massimo 8»; la stessa prova, isolata, è passata cinque volte su cinque. La causa è la lettura del log appena compare « pronto:», prima che `eprintln!` termini la riga. Gli helper `wait_ready` di `tests/admin.rs`, `tests/startup.rs` e `tests/status.rs` attendono ora anche il terminatore di riga. Nessuna modifica al daemon, al formato della prontezza, ai tempi o ai limiti; la CI del ramo non aveva osservato il caso.

## Canale amministrativo D5.2 (Linux) verificato in CI

Il [run 47086270128](https://github.com/homun-app/totum-daemon/actions/runs/47086270128) sul commit `e883da5` del branch `fabio/d5.2-linux-admin` (PR #4) ha superato tutti i **12 job**. Il job `rust (ubuntu-latest)` ha eseguito l'intero workspace con `cargo test --workspace --locked`, cioè le suite `status` (5 prove di processo della CLI), `admin` (13 prove d'integrazione del canale) e `startup` (16 prove del percorso di avvio) contro il canale Linux reale: socket a pathname nella radice verificata, `sun_path` di 107 byte, credenziali del peer con `SO_PEERCRED` nei due sensi, protezione 0600 con classificazione prima e rilettura di dispositivo e inode dopo, stessa evidenza persistita, stesso framing, stessa dissociazione del residuo e stesso limite di connessioni di macOS. Il job `rust (macos-latest)` ripete le stesse suite con il canale macOS invariato; `rust (windows-latest)` e il job Windows con token non elevato compilano ed eseguono il workspace senza il canale.

Il primo tentativo, [run 47084913860](https://github.com/homun-app/totum-daemon/actions/runs/47084913860) sul commit `41cfd7b`, falliva una sola prova su Ubuntu: `a_killed_daemon_leaves_a_socket_that_the_next_start_recovers` confrontava i numeri di inode del residuo e del socket ricreato, ma ext4 riassegna subito l'inode appena liberato e il confronto non era una prova valida di ricreazione. Il commit `1a878e9` crea nella prova un collegamento fisico che tiene occupato l'inode del residuo durante il riavvio; nessuna modifica al daemon. Il secondo tentativo, [run 47085643214](https://github.com/homun-app/totum-daemon/actions/runs/47085643214) sullo stesso `1a878e9`, superava il canale ma falliva cinque prove di `startup`: con D5.2 il daemon apre `admin.sock` anche su Linux, e la base `target/startup-tests` sotto il checkout del runner produceva un percorso di 108–110 byte, oltre il limite di 107, prima della prontezza. Il commit `e883da5` usa la stessa base superficiale `/tmp` già usata su macOS; nessuna modifica al daemon.

Restano fuori copertura, come per macOS: il rifiuto del canale fra due account reali (TB-08 copre l'isolamento del daemon, non il canale), l'interruzione esattamente fra `bind` ed evidenza, la saturazione degli otto slot e la durabilità alla perdita di alimentazione.

La PR #4 è stata unita in `main` con squash come `6bffb3b` il 3 dicembre 2026, per decisione del proprietario, insieme al progetto D5.3 registrato come AD-024. Il [run 47094136101](https://github.com/homun-app/totum-daemon/actions/runs/47094136101), evento `push` su `main` per lo stesso commit `6bffb3b`, ha superato di nuovo tutti i **12 job**, ripetendo su Ubuntu le suite `status`, `admin` e `startup` con il canale Linux e su macOS le stesse suite con il canale invariato. Il canale Windows non esiste ancora: D5.3 è progettato e registrato come AD-024 in [windows-pipe.md](windows-pipe.md), senza codice.

## Canale amministrativo D5.3 (Windows) verificato in CI

Il [run 47108371358](https://github.com/homun-app/totum-daemon/actions/runs/47108371358) sul commit `060f687` del branch `fabio/d5.3-windows-pipe` (PR #7) ha superato tutti i **12 job**. Il job `Windows prove di stato (utente non elevato)` ha eseguito con l'account effimero standard le suite `config`, `identity`, `journal`, `lock`, `platform_windows`, `startup` (tredici prove, `--test-threads=1` perché il nome della pipe è per account), `admin_windows` (binario reale, prima istanza esclusiva, framing ostile, client lento, endpoint assente), la libreria completa e `status_windows` (due interrogazioni reali di `totum status` con stato invariato e diagnosi dopo la terminazione). La matrice `rust` su Windows compila ed esegue contratti, CLI senza canale e punti d'ingresso del daemon; Ubuntu e macOS ripetono l'intero workspace con il canale invariato.

Il primo tentativo, [run 47104185131](https://github.com/homun-app/totum-daemon/actions/runs/47104185131) sul commit `f97c6a3`, falliva in tre punti, tutti corretti senza modificare il daemon:

- l'unità della DACL passava un buffer di quattro byte ad `AclSizeInformation`, che richiede `ACL_SIZE_INFORMATION`: il commit `b23b40a` usa la struttura corretta;
- le prove d'integrazione creavano la base sotto `std::env::temp_dir()`, che con l'account effimero punta a un profilo non scrivibile: ora usano `target/` dell'albero posseduto dall'account, come `startup`;
- i daemon delle prove di `startup` collìdevano sul nome globale per account: la suite esegue una prova per volta nell'harness.

Il secondo tentativo, [run 47105150887](https://github.com/homun-app/totum-daemon/actions/runs/47105150887) sul commit `b23b40a`, superava `startup`, la libreria e `status_windows`; `admin_windows` falliva perché la seconda istanza condivideva la radice della prima e veniva fermata dal lock, senza raggiungere la pipe. Il commit `5beca9f` le assegna una radice diversa. Il terzo, [run 47105692596](https://github.com/homun-app/totum-daemon/actions/runs/47105692596) sul commit `5beca9f`, osservava il nome della pipe già pieno: la prima istanza crea tutte e otto le istanze e la nona restituisce `ERROR_PIPE_BUSY`, non `ERROR_ACCESS_DENIED`. Il commit `060f687` tratta entrambi gli esiti come nome non nostro, senza rimozione.

Nessuna correzione ha aumentato timeout, aggiunto ritentativi o allentato una DACL. Restano fuori copertura l'isolamento del canale fra due account reali (la DACL e il fallimento dell'impersonazione sono i confini dichiarati), la verifica della firma dell'eseguibile del server, la saturazione reale degli otto slot e la durabilità alla perdita di alimentazione. P10/D3 non è chiuso da questo run. Dettagli e limiti in [windows-pipe.md](windows-pipe.md) e nella decisione AD-024.

## Isolamento fra account P10-B verificato in CI e chiusura di D3

La PR #9 (AD-026) aggiunge i job `tb08-macos` e `tb08-windows`. Tre tentativi sul branch `fabio/p10b-tb08-macos-windows` hanno trovato soltanto difetti degli harness, corretti senza modificare il daemon:

- [run 47307663078](https://github.com/homun-app/totum-daemon/actions/runs/47307663078) sul commit `98b42fa`: su Windows il manifest calcolava l'hash di `journal.redb`, che il daemon tiene aperto senza condivisione (`ERROR_SHARING_VIOLATION`); su macOS il job si è fermato dopo la scelta dei nomi ed è stato annullato al limite di 20 minuti. Il runner fa ereditare `SIGPIPE` ignorato e `tr` di BSD che legge `/dev/urandom` non termina quando `head` chiude la pipe: la password effimera non veniva mai prodotta e nessun account era stato creato. Il commit `b602033` registra nome, dimensione e data per i file aperti in esclusiva e ammette soltanto la violazione di condivisione;
- [run 47309195398](https://github.com/homun-app/totum-daemon/actions/runs/47309195398) sul commit `b602033`: su Windows dieci delle dodici operazioni del secondo account sono state negate con `0x80070005`; il controllo positivo di `write_acl` falliva perché in .NET moderno `GetAccessControl` e `SetAccessControl` sono estensioni statiche di `FileSystemAclExtensions`. Il run è stato annullato dopo la correzione, perché il job macOS avrebbe ripetuto il blocco;
- il commit `ce772da` genera la password da un input finito, limita `sysadminctl` a 120 secondi e aggiunge al self-test una prova del generatore con `SIGPIPE` ignorato, che fallisce con il generatore precedente.

Il [run 47310998754](https://github.com/homun-app/totum-daemon/actions/runs/47310998754) sul commit `ce772da` ha superato tutti i **14 job**. La PR #9 è stata unita in `main` con squash come `92e220e` il 4 dicembre 2026, per decisione del proprietario; il [run 47312222820](https://github.com/homun-app/totum-daemon/actions/runs/47312222820), evento `push` su `main`, ha superato tutti i **14 job**:

| Job | Verifiche | T3 e T20 | T19 | Fallimenti |
| --- | --- | --- | --- | --- |
| `tb08-macos` | 30 | 13 operazioni negate, ciascuna dopo il controllo positivo; secondo daemon rifiutato; stato invariato | 7 casi: lettura, `delete_child`, `writesecurity`, gruppo, voce ereditata, antenato, antenato tramite gruppo | 0 |
| `tb08-windows` | 30 | 12 operazioni negate con `0x80070005`, ciascuna dopo il controllo positivo; secondo daemon rifiutato; stato invariato e daemon del primo account vivo | 6 casi: `R`, `DC`, `WDAC`, gruppo, modifica ereditabile su un antenato diretta e tramite gruppo | 0 |

In ogni caso T19 il daemon rifiuta l'avvio con la voce e torna pronto quando la voce è rimossa. Con questo run **D3 è chiuso** secondo AD-026: T3 e T20 sono verificati sui tre sistemi, T19 nei casi costruibili su macOS e Windows. T15, l'avvio reale al login, passa alla fase di installer e distribuzione; restano fuori copertura la sessione grafica (FileVault, TCC, dominio `launchd` per utente, profilo interattivo) e l'isolamento del canale amministrativo fra due account reali su Windows.

## Adapter di prodotto schema 2 (M7.1) verificato in CI

Il [run 48174784523](https://github.com/homun-app/totum-daemon/actions/runs/48174784523) sul commit `0493d2a` del branch `fabio/m7-1-adapters-schema-2` (PR [#19](https://github.com/homun-app/totum-daemon/pull/19)) ha superato tutti i **14 job** al terzo tentativo. La modifica è `adapters.json` schema 2 (AD-035): le voci portano `product`, `surface`, `arguments` e `revision`, lo schema 1 resta invariato per il solo `reference`, e la CLI espone `totum agents enable <nome> --program <percorso> --arg <valore>…` con gli argomenti passati verbatim all'host. Le suite del workspace eseguono le nuove prove di `administration` (schema 2, identità dichiarata coerente, argomenti verbatim, documento schema 1 invariato), della CLI (`agents enable` per `claude-code`, virgole comprese, rifiuti con uscita 2) e di `m2_3_resident` (adapter di prodotto avviato con i propri argomenti e argv registrato verbatim). I controlli locali precedenti al push erano verdi: `fmt`, `clippy -D warnings`, `build --locked` e l'intero workspace con `test --locked` (65 suite).

Il primo tentativo dello stesso run si è chiuso come fallito senza alcuna prova eseguita: `rust (macos-latest)` e `SIGTERM e stato del processo (macos-latest)` sono rimasti in coda circa quindici minuti e sono stati **annullati per capacità dei runner macOS arm64** (il run porta l'annotazione della capacità), con zero passi. `gh run rerun --failed` non riavvia i job annullati; il rerun completo (tentativo 3) ha eseguito gli stessi quattordici job e li ha superati tutti, macOS compreso. Nessun timeout, ritentativo o prova è stato allentato: la correzione del commit `0493d2a`, oltre al rerun, raccoglie i due rilievi minori della revisione indipendente DeepSeek (prova con virgola dentro `--arg` e commento di intestazione aggiornato in `m2_3_resident`), già superati nel passaggio successivo di revisione sul delta.

La PR #19 è stata unita in `main` con squash come `42bb0b4` il 9 dicembre 2026, per decisione del proprietario; il [run 48253524402](https://github.com/homun-app/totum-daemon/actions/runs/48253524402), evento `push` su `main`, ha superato tutti i **14 job**.

## Esito osservato dopo un esito incerto (C2) verificato in CI

Il [run 48359456608](https://github.com/homun-app/totum-daemon/actions/runs/48359456608) sul commit `b767f74` del branch `fabio/c2-observed-outcome` (PR [#20](https://github.com/homun-app/totum-daemon/pull/20)) ha superato tutti i **14 job**. La correzione C2 del collaudo M7 (AD-036) ammette l'unica transizione `outcomeUnknown` → `applied` quando arriva un `requestResolved` verificato con risoluzione `applied`: un esito incerto seguito dall'effetto osservato dall'adapter si corregge, mentre un esito incerto ribadito, una richiesta già applicata e ogni altra chiusura restano rifiutati con `AlreadyResolved`. Nessun evento, stato o versione del contratto nuovi. La prova di accettazione `c2_p01_an_uncertain_outcome_becomes_applied_when_the_effect_shows_up` in `crates/totum-reference-adapter/tests/c2_observed_outcome.rs` usa la modalità `late-effect` dell'adapter di riferimento e verifica la ricevuta `outcomeUnknown` con motivo `runtimeUnobservable`, il passaggio ad `applied`, gli stati pubblicati `pending`, `decided`, `outcomeUnknown`, `applied` e il comando che conserva il suo esito; tre prove unitarie di `requests` coprono la transizione, il rifiuto di una seconda risoluzione, l'esito incerto non ribadito e il replay. I controlli locali precedenti al push erano verdi: `fmt`, `clippy -D warnings`, `build --locked` e l'intero workspace con `test --locked`.

Il primo run dello stesso branch, sul commit `281eec8`, si era chiuso come fallito senza alcuna prova eseguita: tre job macOS (`rust`, `TB-08 e T19 isolamento fra account` e `TB-08 prove simulate`) sono stati **annullati per capacità dei runner macOS arm64**, con zero passi. Il rerun completo dello stesso run e il run sul head finale `b767f74` hanno eseguito gli stessi quattordici job e li hanno superati tutti. Nessun timeout, ritentativo o prova è stato allentato.

La PR #20 è stata unita in `main` con squash come `07048b0` il 9 dicembre 2026, per decisione del proprietario; il [run 48404718461](https://github.com/homun-app/totum-daemon/actions/runs/48404718461), evento `push` su `main`, ha superato tutti i **14 job** al secondo tentativo, dopo che `rust (macos-latest)` era stato annullato per capacità dei runner senza eseguire alcun passo. L'adozione della regola nell'adapter Claude Code resta un passo separato del monorepo privato: fino ad allora un hub con C2 si comporta come prima.

## Riconciliazione delle richieste all'avvio (C4) verificata in CI

Il [run 48396185227](https://github.com/homun-app/totum-daemon/actions/runs/48396185227) sul commit `8e1fae3` del branch `fabio/c4-startup-reconciliation` (PR [#21](https://github.com/homun-app/totum-daemon/pull/21)) ha superato tutti i **14 job**. La correzione C4 del collaudo M7 (AD-037) aggiunge `Hub::reconcile_requests`: al primo giro di supervisione completato, quando ogni adapter configurato ha tentato l'avvio, le richieste non concluse rimaste senza ammissione in memoria — `pending`, `decided` e `deliveryFailed` lasciate da una vita precedente — sono chiuse come `outcomeUnknown` con l'evento journalato e la vista pubblicata. `Hub::open` resta fedele al journal e un adapter riavviato può rimettere la stessa richiesta con lo stesso identificativo Totum. Nessun evento, stato o versione del contratto nuovi. Le suite eseguono la prova d'integrazione `c4_p01_every_unfinished_request_becomes_uncertain_after_a_restart` (sei stati, journal reale), le unità di `hub` e `requests` e la suite del supervisore `c4_supervisor.rs` (chiusura una sola volta al primo giro, richiesta rimessa che resta decidibile, adapter pronto che non la rimette). I controlli locali precedenti al push erano verdi: `fmt`, `clippy -D warnings`, `build --locked` e l'intero workspace con `test --locked`.

Il [run 48398067333](https://github.com/homun-app/totum-daemon/actions/runs/48398067333) sul commit `2c1ebe0` (solo la riga della prova dal vivo T08 nella specifica) è fallito al primo tentativo in due job per prove instabili già note e non correlate: `m3_1_l02_disabling_revokes_and_enabling_again_reactivates` su Ubuntu (corsa sul lock della radice sotto `/tmp/totum-cli-m31/`) e `an_over_limit_connection_writes_then_reads_the_end_of_the_stream` su macOS (`WouldBlock` in `m3_2_endpoint.rs`). Il rerun completo (tentativo 2) ha eseguito gli stessi quattordici job e li ha superati tutti. Nessun timeout, ritentativo o prova è stato allentato.

La prova dal vivo T08 nel monorepo, con Claude Code 2.1.332 e il daemon di questo ramo, ha osservato dopo il riavvio la richiesta aperta nella vita precedente chiusa come `outcomeUnknown`; è registrata con il meccanismo di replay dello snapshot nella specifica `docs/c4-startup-reconciliation.md`. Dopo il merge del C2 in `main`, i run [48406037277](https://github.com/homun-app/totum-daemon/actions/runs/48406037277) sul commit `8503c1e` (merge di `main` nel branch, con le due correzioni insieme) e [48406813803](https://github.com/homun-app/totum-daemon/actions/runs/48406813803) sul head finale `703329f` (commento di `is_concluded` aggiornato all'eccezione di C2) hanno superato tutti i **14 job**; nessun conflitto fra C2 e C4 è rimasto e le prove delle due correzioni convivono nello stesso workspace.

La PR #21 è stata unita in `main` con squash come `6569b49` il 9 dicembre 2026, per decisione del proprietario, dopo la PR #20; il [run 48409505775](https://github.com/homun-app/totum-daemon/actions/runs/48409505775), evento `push` su `main`, ha superato tutti i **14 job**.
