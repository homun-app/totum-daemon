//! Endpoint locale su socket di dominio Unix: creazione protetta e recupero
//! del residuo.
//!
//! Le primitive sono comuni ai due endpoint del daemon e si specializzano
//! sul nome del file ([`EndpointKind`]): il socket amministrativo
//! `admin.sock` (D5.1, D5.2) e il socket del controller di prova
//! `controller.sock` (M3.2, AD-032). Il codice non è duplicato: cambiano il
//! nome del socket, il nome e il magico dell'evidenza, lo slot della radice e
//! l'etichetta delle diagnosi.
//!
//! L'endpoint vive nella radice di stato già verificata, quindi è raggiungibile
//! soltanto dal proprietario: la radice è 0700 e i suoi ACL non concedono
//! diritti ad altri. Il file del socket riceve comunque modalità 0600 imposta e
//! verificata, e la voce viene confrontata con il descrittore in ascolto.
//!
//! Una voce di socket esistente non basta a dimostrare che sia stata creata da
//! Totum: tipo, proprietario, modalità e rifiuto della connessione descrivono
//! lo stato della voce, non la sua provenienza. Per questo il daemon persiste
//! un'evidenza accanto al socket: un file `<socket>.evidence` nella stessa
//! radice, 0600, con un formato fisso che registra dispositivo e inode della
//! voce appena creata. L'evidenza viene scritta e sincronizz subito dopo il
//! `bind`, prima della protezione del socket, e rimossa quando Totum rimuove il
//! socket.
//!
//! Il recupero di un residuo avviene solo sotto il lock esclusivo della radice,
//! quindi quando un'altra istanza viva non può esistere. La decisione combina
//! quattro osservazioni: la voce è un socket posseduto dall'utente con modalità
//! 0600; una connessione di sonda non trova un listener; esiste un'evidenza
//! valida e la sua identità coincide con quella della voce; la rimozione
//! verifica che il nome indichi ancora **quella** voce. Un file, un
//! collegamento, un proprietario o una modalità diversi, l'assenza o
//! l'invalidità dell'evidenza, un'identità discordante o una sonda ambigua sono
//! rifiuti senza rimozione.
//!
//! Il confronto dell'identità e l'unlink sono due operazioni distinte: il
//! codice non presume atomicità fra loro. Vale anche per il file di evidenza:
//! ogni sua rimozione — recupero del residuo, chiusura normale, pulizia dopo un
//! `bind` fallito o evidenza orfana — ricontrolla che il nome indichi ancora il
//! file effettivamente letto o creato, e un'evidenza orfana viene rimossa solo
//! dopo la stessa lettura protetta, limitata e convalidata usata nel recupero.
//! Un'evidenza orfana illeggibile o con contenuto estraneo resta al suo posto e
//! l'avvio fallisce prima della prontezza.
//!
//! Il lock consultivo coordina le istanze di Totum, non software dello stesso
//! account che lo ignora; una sostituzione della voce da parte di un processo
//! dello stesso account fra il controllo e la rimozione resta fuori dal
//! perimetro, come per il resto di D5.1.
//!
//! Dal D15 (AD-051) la rimozione ha anche una forma esplicita,
//! [`Bound::remove`], chiamata dall'arresto ordinato perché l'esito sia
//! riportato: stesso criterio del `Drop` — che la riusa in silenzio —, chiude
//! il socket in ascolto e cancella le voci soltanto se coincidono ancora con
//! quelle create da questo processo.

use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::platform::{
    self, EntryInfo, EntryKind, PlatformError, RootClaim, SharedRoot, VerifiedRoot,
};

use super::EndpointKind;
use super::error::AdminError;

/// Attesa massima della sonda di connessione.
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// Dimensione massima accettata per il file di evidenza.
const EVIDENCE_LIMIT: u64 = 128;

/// Versione del formato dell'evidenza, comune ai due endpoint.
const EVIDENCE_VERSION: &str = "v1";

/// Socket in ascolto con la voce che lo rappresenta.
#[derive(Debug)]
pub(crate) struct Bound {
    /// Socket in ascolto; `None` dopo [`Self::remove`], quando non accetta più.
    listener: Option<UnixListener>,
    claim: RootClaim,
    kind: EndpointKind,
    name: OsString,
    info: EntryInfo,
    evidence: EntryInfo,
    path: PathBuf,
    /// Vero quando [`Self::remove`] è già stato chiamato: le voci sono state
    /// rimosse, oppure sono rimaste al loro posto perché non erano più quelle
    /// create da questo processo, e non si riprova.
    released: bool,
}

impl Bound {
    /// Crea l'endpoint, recuperando un solo residuo riconosciuto come proprio.
    pub(crate) fn bind(root: &SharedRoot, kind: EndpointKind) -> Result<Self, AdminError> {
        let name = OsString::from(kind.socket_file());
        let evidence = OsString::from(kind.evidence_file());
        let claim = root
            .claim(kind.consumer())
            .ok_or_else(|| AdminError::UnexpectedEndpoint {
                kind,
                endpoint: root.path().join(&name),
                detail: format!(
                    "la radice ha già un endpoint {} in questo processo",
                    kind.label()
                ),
            })?;
        let verified = claim.verified_root();
        let path = verified.path().join(&name);
        match verified.entry_info(&name).map_err(AdminError::Platform)? {
            Some(info) => inspect_existing(&path, &name, &evidence, kind, verified, info)?,
            None => clear_stale_evidence(verified, &evidence, kind)?,
        }
        let listener = verified
            .bind_socket(&name)
            .map_err(|error| bind_error(&path, error))?;
        let created = verified
            .entry_info(&name)
            .map_err(AdminError::Platform)?
            .ok_or_else(|| AdminError::UnexpectedEndpoint {
                kind,
                endpoint: path.clone(),
                detail: "la voce creata dal bind è scomparsa prima dell'evidenza".to_owned(),
            })?;
        if created.kind != EntryKind::Socket {
            return Err(AdminError::UnexpectedEndpoint {
                kind,
                endpoint: path,
                detail: format!(
                    "la voce creata dal bind è di tipo {:?}, atteso un socket locale",
                    created.kind
                ),
            });
        }
        // Se questa scrittura non riesce il socket resta senza evidenza e non
        // viene rimosso: la provenienza non è dimostrabile e l'avvio fallisce.
        let evidence_info = persist_evidence(verified, &evidence, kind, created)?;
        let info = match verified.protect_socket(&name, &listener) {
            Ok(info) => info,
            Err(error) => {
                remove_after_failed_bind(verified, &name, &evidence, created, evidence_info);
                return Err(AdminError::InsecureEndpoint {
                    endpoint: path,
                    detail: error.to_string(),
                });
            }
        };
        Ok(Self {
            listener: Some(listener),
            claim,
            kind,
            name,
            info,
            evidence: evidence_info,
            path,
            released: false,
        })
    }

    /// Socket in ascolto. Esiste fino a [`Self::remove`].
    pub(crate) fn listener(&self) -> &UnixListener {
        self.listener
            .as_ref()
            .expect("il socket in ascolto vive fino alla rimozione dell'endpoint")
    }

    /// Modalità bloccante o non bloccante del socket in ascolto (D15): un
    /// listener non bloccante consente al ciclo di accettazione di uscire sulla
    /// richiesta di arresto, invece di restare dentro `accept`. Le connessioni
    /// accettate sono riportate allo stato bloccante da chi le serve.
    pub(crate) fn set_nonblocking(&self, nonblocking: bool) -> std::io::Result<()> {
        self.listener().set_nonblocking(nonblocking)
    }

    /// Percorso nominale dell'endpoint.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Chiude il socket in ascolto e rimuove le voci dell'endpoint (D15).
    ///
    /// È la stessa rimozione del `Drop`, resa esplicita dall'arresto ordinato
    /// perché l'esito sia riportato: da qui nessuna connessione nuova è
    /// accettata, e il socket e la sua evidenza si cancellano soltanto se
    /// coincidono ancora — tipo, proprietario, modalità, dispositivo e inode —
    /// con le voci create e protette da questo processo. Una voce diversa resta
    /// al suo posto ed è restituita come diagnosi; l'evidenza si rimuove
    /// soltanto insieme al socket. Una seconda chiamata non fa nulla.
    pub(crate) fn remove(&mut self) -> Result<(), AdminError> {
        self.listener = None;
        if self.released {
            return Ok(());
        }
        self.released = true;
        release(
            self.claim.verified_root(),
            self.kind,
            &self.name,
            OsStr::new(self.kind.evidence_file()),
            self.info,
            self.evidence,
        )
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        // Stesso criterio del recupero: si rimuove soltanto la voce che
        // coincide ancora con quella creata e protetta, e solo allora si
        // rimuove anche l'evidenza, ricontrollando l'identità del file che
        // questa istanza ha creato. Un errore qui non è correggibile e non
        // viene trasformato in un panico; l'arresto ordinato lo legge prima,
        // con [`Bound::remove`].
        let _ = self.remove();
    }
}

/// Rimozione delle due voci dell'endpoint con il ricontrollo dell'identità.
///
/// Il socket va via soltanto se il nome indica ancora la voce creata; una voce
/// diversa è una diagnosi e non viene toccata, e con lei resta l'evidenza.
/// Senza socket l'evidenza è orfana di questa istanza e si rimuove se è ancora
/// il file creato da questa istanza. Il confronto e l'`unlink` restano due
/// operazioni distinte: il codice non presume atomicità fra loro.
fn release(
    verified: &VerifiedRoot,
    kind: EndpointKind,
    name: &OsStr,
    evidence_name: &OsStr,
    info: EntryInfo,
    evidence_info: EntryInfo,
) -> Result<(), AdminError> {
    match verified.entry_info(name).map_err(AdminError::Platform)? {
        // La voce rivista qui è quella classificata: se il nome indica
        // un'altra voce la rimozione non avviene, e con lei resta l'evidenza.
        Some(actual) if actual == info => match verified.remove_entry_if(name, info) {
            Ok(()) | Err(PlatformError::FileAbsent { .. }) => {}
            Err(error) => return Err(AdminError::Platform(error)),
        },
        Some(_) => {
            return Err(AdminError::UnexpectedEndpoint {
                kind,
                endpoint: verified.path().join(name),
                detail: "la voce non coincide più con quella creata da questo processo".to_owned(),
            });
        }
        // Il socket è già assente: resta l'evidenza orfana di questa istanza.
        None => {}
    }
    remove_evidence(verified, evidence_name, evidence_info).map_err(|error| match error {
        AdminError::Platform(PlatformError::EntryChanged { path }) => {
            AdminError::UnexpectedEvidence {
                kind,
                path,
                detail: "l'evidenza non coincide più con il file creato da questo processo"
                    .to_owned(),
            }
        }
        other => other,
    })
}

/// Identità filesystem registrata nell'evidenza.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Evidence {
    device: u64,
    inode: u64,
}

impl Evidence {
    fn of(info: &EntryInfo) -> Self {
        Self {
            device: info.device,
            inode: info.inode,
        }
    }

    fn matches(self, info: &EntryInfo) -> bool {
        self.device == info.device && self.inode == info.inode
    }

    fn render(self, kind: EndpointKind) -> Vec<u8> {
        format!(
            "{} {EVIDENCE_VERSION} {} {}\n",
            kind.evidence_magic(),
            self.device,
            self.inode
        )
        .into_bytes()
    }

    fn parse(bytes: &[u8], kind: EndpointKind) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut fields = text.split_whitespace();
        if fields.next()? != kind.evidence_magic() || fields.next()? != EVIDENCE_VERSION {
            return None;
        }
        let device = fields.next()?.parse().ok()?;
        let inode = fields.next()?.parse().ok()?;
        if fields.next().is_some() {
            return None;
        }
        Some(Self { device, inode })
    }
}

/// Persiste l'evidenza della creazione per la voce appena aperta.
///
/// Il file è nuovo, 0600, nella radice ancorata; viene scritto e sincronizzato
/// prima della protezione del socket. Restituisce l'identità del descrittore
/// effettivamente creato, che il chiamante usa per ricontrollare la voce prima
/// di rimuoverla. Un errore lascia il socket e non prova la provenienza: il
/// chiamante non lo rimuove e l'avvio fallisce.
fn persist_evidence(
    verified: &VerifiedRoot,
    name: &OsStr,
    kind: EndpointKind,
    identity: EntryInfo,
) -> Result<EntryInfo, AdminError> {
    let evidence_write = |path: &Path, detail: String| AdminError::EvidenceWrite {
        kind,
        endpoint: path.to_path_buf(),
        detail,
    };
    let path = verified.path().join(name);
    let mut file = verified
        .create_file(name)
        .map_err(|error| evidence_write(&path, error.to_string()))?;
    file.write_all(&Evidence::of(&identity).render(kind))
        .map_err(|error| evidence_write(&path, error.to_string()))?;
    platform::sync_file(&file, &path).map_err(|error| evidence_write(&path, error.to_string()))?;
    verified
        .sync_directory()
        .map_err(|error| evidence_write(&path, error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| evidence_write(&path, error.to_string()))?;
    Ok(entry_identity(&metadata))
}

/// Identità della voce corrispondente al descrittore già aperto o creato.
///
/// Il tipo è regolare perché [`VerifiedRoot::create_file`] e
/// [`VerifiedRoot::open_file`] lo verificano sul descrittore; modalità,
/// proprietario, dispositivo e inode vengono letti dallo stesso descrittore,
/// quindi descrivono il file effettivamente creato o letto e non ciò che il
/// nome indica in un momento successivo.
fn entry_identity(metadata: &Metadata) -> EntryInfo {
    EntryInfo {
        kind: EntryKind::Regular,
        mode: metadata.mode() & 0o7777,
        uid: metadata.uid(),
        device: metadata.dev(),
        inode: metadata.ino(),
    }
}

/// Legge e valida l'evidenza, restituendo anche l'identità del file letto.
///
/// La lettura è protetta e limitata: il file è aperto senza seguire
/// collegamenti con le garanzie di [`VerifiedRoot::open_file`], la dimensione è
/// controllata prima e dopo la lettura e il formato è convalidato. L'identità
/// restituita è quella del descrittore da cui provengono i byte, non quella di
/// un percorso riletto dopo. `unproven` costruisce la diagnosi adatta al
/// chiamante, che distingue il socket di provenienza ignota dall'evidenza
/// orfana inattesa.
fn read_evidence(
    verified: &VerifiedRoot,
    name: &OsStr,
    kind: EndpointKind,
    unproven: impl Fn(String) -> AdminError,
) -> Result<(Evidence, EntryInfo), AdminError> {
    let info = verified
        .entry_info(name)
        .map_err(AdminError::Platform)?
        .ok_or_else(|| {
            unproven("nessuna evidenza persistita della creazione da parte di Totum".to_owned())
        })?;
    if info.kind != EntryKind::Regular {
        return Err(unproven(format!(
            "evidenza di tipo {:?}, atteso un file regolare",
            info.kind
        )));
    }
    let file = verified
        .open_file(name)
        .map_err(|error| unproven(format!("evidenza non apribile o non protetta: {error}")))?;
    let metadata = file
        .metadata()
        .map_err(|error| unproven(format!("metadati dell'evidenza non leggibili: {error}")))?;
    let identity = entry_identity(&metadata);
    let length = metadata.len();
    if length > EVIDENCE_LIMIT {
        return Err(unproven(format!(
            "evidenza di {length} byte oltre il limite di {EVIDENCE_LIMIT}"
        )));
    }
    let mut bytes = Vec::new();
    file.take(EVIDENCE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| unproven(format!("evidenza non leggibile: {error}")))?;
    if bytes.len() as u64 > EVIDENCE_LIMIT {
        return Err(unproven(
            "evidenza oltre il limite dopo la lettura".to_owned(),
        ));
    }
    let evidence = Evidence::parse(&bytes, kind)
        .ok_or_else(|| unproven("contenuto dell'evidenza non riconosciuto".to_owned()))?;
    Ok((evidence, identity))
}

/// Decisione sul nome già occupato: residuo proprio da recuperare o rifiuto.
fn inspect_existing(
    path: &Path,
    name: &OsStr,
    evidence_name: &OsStr,
    kind: EndpointKind,
    verified: &VerifiedRoot,
    info: EntryInfo,
) -> Result<(), AdminError> {
    let unexpected = |detail: String| AdminError::UnexpectedEndpoint {
        kind,
        endpoint: path.to_path_buf(),
        detail,
    };
    if info.kind != EntryKind::Socket {
        return Err(unexpected(format!(
            "tipo della voce {:?}, atteso un socket locale",
            info.kind
        )));
    }
    if info.uid != platform::euid() {
        return Err(unexpected(format!(
            "proprietario UID {}, atteso {}",
            info.uid,
            platform::euid()
        )));
    }
    if info.mode != 0o600 {
        return Err(unexpected(format!(
            "modalità {:04o}, attesa 0600",
            info.mode
        )));
    }
    match probe(path, kind)? {
        Probe::Listening => Err(AdminError::ServerAlreadyListening {
            endpoint: path.to_path_buf(),
        }),
        Probe::Residual => {
            let (evidence, evidence_info) =
                read_evidence(verified, evidence_name, kind, |detail| {
                    AdminError::UnprovenEndpoint {
                        kind,
                        endpoint: path.to_path_buf(),
                        detail,
                    }
                })?;
            if !evidence.matches(&info) {
                return Err(AdminError::EvidenceMismatch {
                    kind,
                    endpoint: path.to_path_buf(),
                    detail: format!(
                        "evidenza dispositivo {} inode {}, voce dispositivo {} inode {}",
                        evidence.device, evidence.inode, info.device, info.inode
                    ),
                });
            }
            // La voce rivista qui è quella classificata: se il nome indica
            // un'altra voce la rimozione non avviene. Il controllo e l'unlink
            // restano due operazioni distinte, non atomiche fra loro.
            match verified.remove_entry_if(name, info) {
                Ok(()) | Err(PlatformError::FileAbsent { .. }) => {}
                Err(error) => return Err(AdminError::Platform(error)),
            }
            remove_evidence(verified, evidence_name, evidence_info)?;
            eprintln!(
                "totum-daemon: endpoint {} residuo rimosso: {}",
                kind.label(),
                path.display()
            );
            Ok(())
        }
    }
}

/// Rimuove un'evidenza rimasta senza socket, solo se è ancora un file proprio.
///
/// Un'evidenza senza socket è il residuo di un recupero o di una chiusura
/// interrotti; una voce di tipo diverso o con protezioni inattese è un rifiuto.
/// Prima della rimozione la stessa lettura protetta, limitata e convalidata del
/// recupero verifica il contenuto: un'evidenza illeggibile o estranea resta al
/// suo posto e l'avvio fallisce. La rimozione ricontrolla che il nome indichi
/// ancora il file letto; il controllo e l'`unlink` restano distinti.
fn clear_stale_evidence(
    verified: &VerifiedRoot,
    name: &OsStr,
    kind: EndpointKind,
) -> Result<(), AdminError> {
    let path = verified.path().join(name);
    let info = match verified.entry_info(name).map_err(AdminError::Platform)? {
        None => return Ok(()),
        Some(info) => info,
    };
    if info.kind != EntryKind::Regular || info.uid != platform::euid() || info.mode != 0o600 {
        return Err(AdminError::UnexpectedEvidence {
            kind,
            path,
            detail: format!(
                "tipo {:?}, proprietario UID {}, modalità {:04o}",
                info.kind, info.uid, info.mode
            ),
        });
    }
    let (_, identity) = read_evidence(verified, name, kind, |detail| {
        AdminError::UnexpectedEvidence {
            kind,
            path: path.clone(),
            detail,
        }
    })?;
    match verified.remove_entry_if(name, identity) {
        Ok(()) | Err(PlatformError::FileAbsent { .. }) => Ok(()),
        Err(error) => Err(AdminError::Platform(error)),
    }
}

/// Rimuove l'evidenza solo se il nome indica ancora il file letto o creato.
///
/// L'identità confrontata è quella del descrittore da cui provengono i byte o
/// che è stato scritto, non quella del percorso: un'evidenza sostituita nel
/// frattempo resta al suo posto. Il confronto e l'`unlink` (dentro
/// [`VerifiedRoot::remove_entry_if`]) restano due operazioni distinte, non
/// atomiche fra loro.
fn remove_evidence(
    verified: &VerifiedRoot,
    name: &OsStr,
    expected: EntryInfo,
) -> Result<(), AdminError> {
    match verified.remove_entry_if(name, expected) {
        Ok(()) | Err(PlatformError::FileAbsent { .. }) => Ok(()),
        Err(error) => Err(AdminError::Platform(error)),
    }
}

/// Rimuove la voce solo se coincide ancora con quella creata; `true` se il nome
/// non indica più un oggetto (assenza inclusa).
fn remove_owned(verified: &VerifiedRoot, name: &OsStr, expected: EntryInfo) -> bool {
    remove_evidence(verified, name, expected).is_ok()
}

/// Pulizia dopo un errore della protezione del socket appena creato.
///
/// Socket ed evidenza sono già persistiti: ciascuna voce viene rimossa solo se
/// l'identità ricontrollata coincide con quella creata, e l'evidenza solo se è
/// stato rimosso il socket. Il controllo e l'`unlink` restano distinti.
fn remove_after_failed_bind(
    verified: &VerifiedRoot,
    name: &OsStr,
    evidence_name: &OsStr,
    created: EntryInfo,
    evidence_created: EntryInfo,
) {
    if remove_owned(verified, name, created) {
        let _ = remove_evidence(verified, evidence_name, evidence_created);
    }
}

enum Probe {
    Listening,
    Residual,
}

/// Verifica con una connessione che il socket non abbia un listener.
///
/// Un rifiuto o un nome scomparso sono l'evidenza del residuo; un errore
/// diverso o una sonda non conclusa restano ambigui.
fn probe(endpoint: &Path, kind: EndpointKind) -> Result<Probe, AdminError> {
    let (sender, receiver) = mpsc::channel();
    let target = endpoint.to_path_buf();
    thread::Builder::new()
        .name(kind.probe_thread().to_owned())
        .spawn(move || {
            let _ = sender.send(UnixStream::connect(&target).map(drop));
        })
        .map_err(|error| ambiguous(endpoint, format!("sonda non avviabile: {error}")))?;
    match receiver.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(())) => Ok(Probe::Listening),
        Ok(Err(error))
            if matches!(
                error.kind(),
                ErrorKind::ConnectionRefused | ErrorKind::NotFound
            ) =>
        {
            Ok(Probe::Residual)
        }
        Ok(Err(error)) => Err(ambiguous(
            endpoint,
            format!("connessione di sonda fallita: {error}"),
        )),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ambiguous(
            endpoint,
            format!("sonda non conclusa entro {} ms", PROBE_TIMEOUT.as_millis()),
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(ambiguous(
            endpoint,
            "sonda terminata senza esito".to_owned(),
        )),
    }
}

fn bind_error(path: &Path, error: PlatformError) -> AdminError {
    match error {
        PlatformError::SocketPathTooLong { path, bytes, limit } => AdminError::PathTooLong {
            endpoint: path,
            bytes,
            limit,
        },
        PlatformError::AlreadyExists { .. } => ambiguous(
            path,
            "la voce è comparsa fra la verifica e la creazione".to_owned(),
        ),
        other => AdminError::Platform(other),
    }
}

fn ambiguous(endpoint: &Path, detail: String) -> AdminError {
    AdminError::AmbiguousEndpoint {
        endpoint: endpoint.to_path_buf(),
        detail,
    }
}
