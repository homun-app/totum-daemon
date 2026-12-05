//! Prove di unità del backend Windows: nome, DACL, istanze e verifica del
//! processo server.
//!
//! Le prove che creano la pipe derivata dal SID sono serializzate da un mutex:
//! il nome è globale per account e due prove concorrenti colliderebbero. Qui
//! si prova il solo nome amministrativo; il nome dell'endpoint del controller,
//! globale come questo, è provato dal modulo `controller` con il proprio
//! mutex.

use std::path::Path;
use std::sync::Mutex;
use std::thread;

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, Body, CorrelationId, Envelope, IdentityState, Message,
    MessageType, StatusReport, decode, encode,
};
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Security::Authorization::SE_KERNEL_OBJECT;
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::Pipes::GetNamedPipeInfo;

use crate::admin::{EndpointKind, MAX_CONNECTIONS};
use crate::platform;

use super::AdminError;
use super::client::query_status_at;
use super::endpoint::PipeEndpoint;
use super::name;
use super::pipe::{self, Pipe};
use super::security::PipeSecurity;

static PIPE_LOCK: Mutex<()> = Mutex::new(());

fn derived() -> (String, std::ffi::OsString, PipeSecurity) {
    let sid = platform::current_user_sid().expect("SID del processo leggibile");
    let name = name::pipe_name(EndpointKind::Admin, &sid).expect("nome della pipe");
    let security = PipeSecurity::new(&sid).expect("descrittore della pipe");
    (sid, name, security)
}

#[test]
fn the_first_instance_is_exclusive_and_the_dacl_admits_only_the_user() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (sid, name, security) = derived();

    let first = Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS)
        .expect("prima istanza creata");

    let info =
        platform::SecurityInfo::read_object(first.raw(), Path::new("<pipe>"), SE_KERNEL_OBJECT)
            .expect("DACL della pipe leggibile");
    assert!(info.protected, "la DACL deve essere protetta");
    assert!(!info.dacl.is_null(), "la DACL deve esistere");
    let mut info_size: windows_sys::Win32::Security::ACL_SIZE_INFORMATION =
        // SAFETY: la struttura è composta da soli interi.
        unsafe { std::mem::zeroed() };
    // SAFETY: la DACL proviene da una lettura valida e il buffer ha la
    // dimensione che `AclSizeInformation` richiede.
    assert_ne!(
        unsafe {
            windows_sys::Win32::Security::GetAclInformation(
                info.dacl,
                (&raw mut info_size).cast(),
                std::mem::size_of::<windows_sys::Win32::Security::ACL_SIZE_INFORMATION>() as u32,
                windows_sys::Win32::Security::AclSizeInformation,
            )
        },
        0
    );
    assert_eq!(info_size.AceCount, 1, "un solo controllo di accesso");
    let mut entry = std::ptr::null_mut();
    // SAFETY: la DACL ha una voce e l'indice è valido.
    assert_ne!(
        unsafe { windows_sys::Win32::Security::GetAce(info.dacl, 0, &mut entry) },
        0
    );
    // SAFETY: la voce è di tipo accesso consentito, letto dalla DACL.
    let allowed = unsafe { &*entry.cast::<windows_sys::Win32::Security::ACCESS_ALLOWED_ACE>() };
    assert_eq!(allowed.Mask, fs::FILE_ALL_ACCESS);
    let trustee = platform::sid_to_string(
        std::ptr::addr_of!(allowed.SidStart)
            .cast::<std::ffi::c_void>()
            .cast_mut(),
    )
    .expect("SID della voce leggibile");
    assert_eq!(trustee, sid);
    let owner = platform::sid_to_string(info.owner).expect("proprietario leggibile");
    assert_eq!(owner, sid);

    match Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS) {
        Ok(_) => panic!("una seconda prima istanza non deve essere ammessa"),
        Err(error) => assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32)),
    }

    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");
    drop(second);
    drop(first);
}

/// Un nome aperto è esclusivo e cede esattamente le istanze del suo limite,
/// una sola volta.
#[test]
fn an_endpoint_is_exclusive_and_yields_as_many_instances_as_its_limit() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let endpoint = PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS).expect("pipe aperta");
    assert_eq!(
        endpoint.sid(),
        platform::current_user_sid().expect("SID del processo"),
        "il SID è quello del token del processo"
    );
    let text = endpoint.path().to_string_lossy().into_owned();
    assert!(
        text.starts_with(EndpointKind::Admin.pipe_prefix()),
        "{text}"
    );

    match PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS) {
        Err(AdminError::PipeOccupied { endpoint: other }) => assert_eq!(other, endpoint.path()),
        other => panic!("atteso PipeOccupied, osservato {other:?}"),
    }

    let pipes = endpoint.instances().expect("istanze create");
    assert_eq!(pipes.len(), MAX_CONNECTIONS);
    assert!(
        matches!(endpoint.instances(), Err(AdminError::PipeCreate { .. })),
        "la prima istanza si cede una sola volta"
    );
    drop(pipes);

    // Rilasciate le istanze, il nome torna libero: la stessa apertura riesce.
    drop(endpoint);
    let again = PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS);
    match again {
        Ok(reopened) => drop(reopened),
        Err(AdminError::PipeOccupied { .. }) => {
            // La chiusura degli handle è asincrona rispetto al kernel: può
            // servire un istante perché il nome sparisca.
            std::thread::sleep(std::time::Duration::from_millis(200));
            PipeEndpoint::bind(EndpointKind::Admin, MAX_CONNECTIONS).expect("nome rilasciato");
        }
        other => panic!("riapertura fallita: {other:?}"),
    }
}

/// Ogni istanza riserva per ciascun senso almeno un frame del limite massimo
/// del contratto: quanto un consumatore che non legge può ricevere prima che
/// una scrittura si blocchi non dipende dalla dimensione predefinita del
/// sistema. Il sistema può arrotondare la dimensione richiesta, per eccesso o
/// al suo tetto: la prova chiede almeno il limite dei documenti.
#[test]
fn an_instance_reserves_a_maximum_frame_in_each_buffer() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let first = Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS)
        .expect("prima istanza creata");

    let mut mode = 0u32;
    let mut outgoing = 0u32;
    let mut incoming = 0u32;
    let mut instances = 0u32;
    // SAFETY: l'handle è un'istanza appena creata e aperta in lettura e
    // scrittura; i puntatori indicano variabili vive per la durata della
    // chiamata.
    let read = unsafe {
        GetNamedPipeInfo(
            first.raw(),
            &mut mode,
            &mut outgoing,
            &mut incoming,
            &mut instances,
        )
    };
    assert_ne!(
        read,
        0,
        "GetNamedPipeInfo: {}",
        std::io::Error::last_os_error()
    );
    assert_eq!(
        pipe::BUFFER_BYTES as usize,
        totum_contract::MAX_MESSAGE_BYTES + totum_contract::frame::HEADER_BYTES,
        "l'istanza chiede un frame del limite massimo, prefisso compreso"
    );
    let expected = totum_contract::MAX_MESSAGE_BYTES as u32;
    assert!(
        outgoing >= expected && incoming >= expected,
        "in uscita {outgoing} byte, in ingresso {incoming} byte, attesi almeno {expected}"
    );
    assert_eq!(
        instances as usize, MAX_CONNECTIONS,
        "l'istanza dichiara il tetto del nome"
    );
}

/// Server di prova: risponde con un `statusReport` correlato.
fn respond(pipe: Pipe) {
    let deadline = std::time::Instant::now() + crate::admin::EXCHANGE_TIMEOUT;
    let Ok(document) = super::frame::read_document(&pipe, deadline) else {
        return;
    };
    let Ok(request) = decode(&document) else {
        return;
    };
    let Message { envelope, .. } = request;
    let correlation = CorrelationId::new(envelope.message_id.as_str()).expect("correlazione");
    let mut response_envelope = Envelope::new(
        envelope.surface,
        ADMIN_SURFACE_VERSION,
        envelope.message_id.clone(),
        MessageType::StatusReport,
    );
    response_envelope.correlation_id = Some(correlation);
    let response = Message {
        envelope: response_envelope,
        body: Body::Admin(AdminMessage::StatusReport(StatusReport {
            hub_version: "test".to_owned(),
            identity: IdentityState::NotInitialized,
            hub: None,
        })),
    };
    let text = encode(&response).expect("risposta codificabile");
    let _ = super::frame::write_document(&pipe, text.as_bytes(), deadline);
}

#[test]
fn a_matching_server_is_verified_and_answers() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let endpoint = std::path::PathBuf::from(&name);
    let first =
        Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS).expect("prima istanza");
    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");

    let helper = thread::spawn(move || {
        first.connect().expect("connessione del client");
        respond(first);
    });

    let expected = std::env::current_exe().expect("percorso del test");
    let report = query_status_at(&endpoint, &expected).expect("server verificato risponde");
    assert_eq!(report.hub_version, "test");
    helper.join().expect("server di prova");
    drop(second);
}

#[test]
fn a_server_with_another_executable_is_refused() {
    let _guard = PIPE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_sid, name, security) = derived();
    let endpoint = std::path::PathBuf::from(&name);
    let first =
        Pipe::create(&name, true, &security.attributes(), MAX_CONNECTIONS).expect("prima istanza");
    let second = Pipe::create(&name, false, &security.attributes(), MAX_CONNECTIONS)
        .expect("seconda istanza");

    let helper = thread::spawn(move || {
        // Il client rifiuta prima di inviare: la connessione si chiude.
        let _ = first.connect();
    });

    let expected = std::env::current_exe()
        .expect("percorso del test")
        .with_file_name("totum-daemon.exe");
    match query_status_at(&endpoint, &expected) {
        Err(super::AdminError::UnverifiedServer { .. }) => {}
        other => panic!("atteso UnverifiedServer, osservato {other:?}"),
    }
    helper.join().expect("server di prova");
    drop(second);
}
