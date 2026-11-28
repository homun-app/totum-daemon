# Evidenze CI e correzioni dell'harness

Stato al 27 novembre 2026. D3/P10 restano aperti; una suite compilata, avviata o andata in timeout non equivale a una suite superata.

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

## Canale amministrativo D5.1 (non ancora in CI)

Le 10 prove di libreria e le 13 prove d'integrazione del canale amministrativo, insieme alle 5 prove della CLI su `totum status`, sono state eseguite soltanto su macOS con radici temporanee sotto `/tmp`; la suite `startup` è stata aggiornata per attendere `admin.sock`. Fra le prove figurano il recupero di un residuo con evidenza persistita, la conservazione di un socket senza evidenza, con evidenza invalida o discordante, l'evidenza orfana estranea preservata e il riavvio con un'evidenza orfana valida seguito da `totum status`. Su Windows e Linux i file di prova sono vuoti per `cfg` e il crate `totum-cli` non dipende dal daemon: nessun comportamento nuovo è esercitato da quei job. Non esiste ancora un run che esegua D5.1 nei runner, quindi il canale non va dichiarato verde; il job macOS dovrà confermare che le radici corte sotto `/tmp` rispettano `sun_path`. Gli esiti e i limiti del canale sono in [admin.md](admin.md) e nella decisione AD-015.
