//! Libreria testabile del daemon.
//!
//! I moduli [`platform`], [`config`] e [`identity`] sono stati introdotti dai
//! passi P1–P7 di D3 e il passo P8 li collega al binario `totum-daemon`
//! attraverso [`startup`]: la radice di stato viene risolta, verificata,
//! ancorata e bloccata prima di ogni lettura o scrittura; identità e registro
//! vengono completati soltanto se mancano; la configurazione viene aperta e
//! recuperata o migrata sotto lo stesso lock; il processo resta residente senza
//! listener di rete dopo la prontezza. `totum` usava il comportamento di D1 ed
//! è collegato dal passo D5.1 al solo canale amministrativo locale su macOS. Dal
//! passo P5 `config::Store` richiede `platform::LockedRoot`, che possiede
//! insieme la radice ancorata e il lock esclusivo, e lo trattiene per tutta la
//! sua vita; dal passo P6 applica anche le migrazioni soltanto in avanti di uno
//! schema v0 sintetico. Dal passo P7 `identity` classifica `identity.json` e
//! `controllers.json`, espone gli stati tipizzati come
//! [`config::CoherenceInput`] e completa la sola prima inizializzazione
//! mancante sotto lo stesso lock. Il passo P9 aggiunge [`autostart`]: primitive
//! di libreria per stato, registrazione e rimozione dell'avvio automatico per
//! account, non collegate all'avvio del binario e senza comandi CLI. Il journal
//! D4 e il canale amministrativo D5.1 sono descritti nelle rispettive sezioni
//! di `docs/decisions.md` (AD-014, AD-015). Il modulo [`adapter_host`] avvia un
//! adapter figlio su stream standard e parla la superficie C (D6); non è
//! collegato al binario residente. D7 aggiunge [`registry`] (catalogo con
//! revisioni e capacità efficaci), [`event_normalizer`] (persistenza e replay
//! nel journal) e [`lifecycle`] (il collegamento fra host, catalogo e journal).
//! D8-P2 aggiunge [`authz`]: policy e grant in memoria, classe effettiva
//! secondo AD-019 e sospensione delle decisioni remote; non è collegato al
//! binario residente. D8-P3 aggiunge [`requests`]: ciclo di vita delle
//! richieste e persistenza nel journal condiviso, anch'esso non collegato al
//! binario. D8-P4 aggiunge [`command_dispatch`]: consegna dei comandi
//! autorizzati all'host dell'adapter, deduplicazione e riconciliazione, senza
//! collegamento al binario residente. D9 aggiunge [`streaming`]: snapshot,
//! cursore opaco legato alla revisione dei grant, ripresa con
//! `resyncRequired`, heartbeat e chiusura degli stream al cambio dei grant,
//! secondo AD-020; nessun canale reale e nessun collegamento al binario.
//! D10 aggiunge [`diagnostics`]: log strutturati redatti con i limiti di
//! AD-021 (solo codici e identificativi opachi, 1 MiB per file, otto file e
//! 14 giorni per account), lettura, esportazione esplicita e statistiche;
//! nessun collegamento al binario residente. M2.2 aggiunge [`hub`]: il nucleo
//! dell'hub in libreria, un solo proprietario di catalogo, journal, richieste,
//! autorizzazione, comandi, stream e adapter (AD-029), senza thread e senza
//! collegamento al binario residente. M2.3 aggiunge [`resident`]: il
//! supervisore che possiede l'hub sul thread dell'hub, con riavvio a attesa
//! crescente e il riepilogo pubblicato nella cella letta dal canale
//! amministrativo, ed è collegato all'avvio del binario `totum-daemon`, che
//! avvia gli adapter elencati in `adapters.json` (AD-030). M3.1 rende
//! gerarchici i grant di [`streaming`] e [`authz`] (`hub` ⊇ progetto ⊇
//! sessione, AD-031), con il progetto della sessione che viaggia negli eventi
//! del flusso e nelle ammissioni, e aggiunge al registro dei controller la
//! voce di prova `local-test`, a nome e grant fissi, attivata e disattivata
//! dall'amministrazione locale. M3.2 aggiunge [`controller`]: l'endpoint
//! `controller.sock` di macOS e Linux che serve la superficie B a nome di
//! `local-test` quando la voce è attiva con i grant fissi, servito da thread
//! che parlano con il thread dell'hub soltanto per canali (AD-032), e il
//! client che la CLI usa per `totum watch`, `totum decide` e `totum reply`.
//! M3.3 porta lo stesso endpoint su Windows come named pipe sovrapposta con
//! l'autenticazione dei due estremi di AD-024 (AD-033). M5.1 aggiunge alla
//! superficie C l'avviso di discovery dell'adapter (`discoveryHint`, AD-034):
//! [`adapter_host`] lo consegna come gli altri messaggi che l'adapter produce
//! da sé, [`hub`] si limita a segnare l'adapter — senza toccare catalogo,
//! journal, stream e sospensione — e [`resident`] ne rifà la discovery entro
//! il giro, al più una volta al secondo per adapter e al più una per giro fra
//! tutti gli adapter, a distanza di dieci volte la durata della discovery
//! precedente se questa è stata lunga; la verifica di provenienza delle
//! richieste non cambia. D11 aggiunge a [`identity`] l'archivio della chiave
//! software dell'hub (`keys.json`, scalare P-256 generato dalla sorgente di
//! entropia del sistema con campionamento a reiezione e impronta
//! `SHA-256[..8]`), la migrazione di `identity.json` allo schema 2 e
//! [`identity::reset_identity`], l'unico percorso di sostituzione: registro
//! canonico vuoto, nuova epoca del journal, log cancellati e chiave nuova sotto
//! il lock esclusivo e con conferma esplicita (AD-039). La protezione resta
//! ridotta — file 0600 dell'account, nessun keystore o TPM — e la chiave non
//! firma ancora nulla: trasporto cifrato e prova di possesso appartengono a
//! D12 e D13. D12 P1 aggiunge [`pairing`]: il record persistito
//! `pairing.json` con la macchina degli stati, la finestra di 120 secondi,
//! al più 5 tentativi falliti e il commit ordinato di P3 (AD-040). D12 P2
//! aggiunge [`pairing::ceremony`]: codici lungo e breve, rafforzamento
//! PBKDF2, SPAKE2+ di RFC 9383 con `pakery-spake2plus`, canale provvisorio
//! AES-256-GCM, descrizione del controller e codice di verifica di 8 cifre;
//! è una libreria senza trasporto. D12 P3 aggiunge [`pairing::commit`] e
//! [`pairing::flow`]: l'esito `{nonce, mac}` calcolato una sola volta e
//! conservato, il commit ordinato con inserimento idempotente nel registro con
//! grant vuoti e la riconciliazione in avanti di `committing`, il recupero in
//! sola lettura e il canale di prova stdio — con la conferma locale fuori dal
//! canale — usato da `totum pair`. D12 P6 aggiunge [`pairing::endpoint`]: la
//! finestra viva nel processo residente, con due porte effimere (QR e percorso
//! manuale), il codice lungo soltanto nel QR e il commit nel thread dell'hub
//! che ne resta l'unico proprietario; il canale amministrativo serve
//! `openPairing`, `pairingStatus` e `pairingConfirm` (AD-046) e `totum pair`
//! diventa la console della finestra, restando a stdio con il daemon fermo.
//! D15 aggiunge [`shutdown`]: la richiesta di arresto ordinato condivisa fra
//! il messaggio `shutdown` del canale amministrativo, i segnali di macOS e
//! Linux — bloccati all'avvio e letti con `sigwait`, senza gestori asincroni —
//! e la sequenza del binario, che chiude hub e journal sul thread dell'hub,
//! ferma i listener, rimuove `admin.sock` con la sua evidenza e rilascia lo
//! stato (AD-051).
//! N2 (AD-059) aggiunge ad [`administration`] i progetti consentiti —
//! `projects.json`, l'elenco locale delle cartelle in cui un telefono può
//! avviare un agente, scritto a daemon fermo con `projectChanged` pubblicato
//! nel journal — e ai grant del registro le azioni concesse, con
//! `controllers.json` allo schema 4 e gli schemi 2 e 3 riscritti in schema 4
//! all'avvio; [`resident`] legge l'elenco dei progetti prima di aprire l'hub
//! e un documento inutilizzabile ferma l'avvio. N3 (AD-059) li collega
//! all'hub: [`hub`] riceve l'elenco con `HubOptions`, avvia una sessione per
//! un controller che ha l'azione (`Hub::start_session`), risponde a
//! `listProjects` (`Hub::list_projects`) e applica l'esito asincrono che
//! [`adapter_host`] consegna come `AdapterEvent::SessionStartResult`;
//! [`authz`] vi aggiunge le azioni nel grant e `authorize_start`,
//! [`command_dispatch`] la sottomissione di un avvio con il solo digest del
//! prompt, [`registry`] l'evento `SessionDeclared`, e [`controller`] e
//! [`channel`] accettano `startSession` e `listProjects` a stream aperto.

pub mod adapter_host;
pub mod administration;
pub mod authz;
pub mod autostart;
pub mod channel;
pub mod command_dispatch;
pub mod config;
pub mod controller_registry;
pub mod diagnostics;
pub mod doctor;
pub mod event_normalizer;
pub mod hub;
pub mod identity;
pub mod journal;
pub mod lifecycle;
pub mod pairing;
pub mod platform;
pub mod registry;
pub mod requests;
pub mod resident;
pub mod shutdown;
pub mod startup;
pub mod streaming;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub mod admin;

/// Endpoint locale del controller di prova `local-test` e suo client (M3.2,
/// M3.3; AD-032, AD-033): un socket di dominio Unix nella radice di stato su
/// macOS e Linux, una named pipe sovrapposta derivata dal SID su Windows.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub mod controller;

#[cfg(test)]
mod test_support;
