//! Il backend vero su un'applicazione finta di Tauri, con una chiave di prova
//! generata nella prova e mai committata.
//!
//! La chiave la genera la CLI di Tauri dell'applicazione —
//! `node_modules/@tauri-apps/cli`, quella di `pnpm install` — con lo stesso
//! comando del rilascio (`signer generate`), e con la stessa CLI si firma un
//! pacchetto legando la firma alla versione (`signer sign --app-version`): è
//! dunque il firmatario vero delle release a produrre ciò che il plugin vero
//! verifica. Il manifest e il pacchetto li serve un server HTTP locale — in una
//! build di prova il plugin ammette `http`, come fa in sviluppo —, così non c'è
//! rete. Il backend vero non ha opzioni: l'indirizzo locale passa da un
//! costruttore che esiste soltanto nelle prove ([`Real::with_manifests`]), mai
//! da una variabile d'ambiente.
//!
//! Si prova che un pacchetto firmato si trova, si scarica e si verifica; che un
//! byte cambiato, un manifest che annuncia un'altra versione e una chiave
//! pubblica diversa sono rifiutati con la categoria giusta — nulla di ciò che
//! non verifica arriva al passo dell'installazione —; e che un manifest senza la
//! piattaforma o un server irraggiungibile hanno le loro categorie. `install`
//! non si chiama: sostituirebbe l'applicazione.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;
use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

use super::{Channel, Controller, Hooks, Kind, Origin, Release, Unavailable, UpdateView};
use crate::settings::{Onboarding, Settings, Store, UpdatePreferences};
use crate::updater::backend::{Backend, Found, Package, Real};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Una cartella di prova univoca. Ci nasce la chiave privata e sparisce con
/// [`Keys`], qualunque cosa accada.
fn scratch() -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "totum-desktop-updater-real-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("cartella di prova");
    directory
}

/// La CLI di Tauri dell'applicazione: `node_modules/@tauri-apps/cli/tauri.js`,
/// dove la mette `pnpm install`.
fn tauri_cli() -> PathBuf {
    let cli =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules/@tauri-apps/cli/tauri.js");
    assert!(
        cli.is_file(),
        "manca {}: la prova ha bisogno di `pnpm install` in apps/desktop",
        cli.display()
    );
    cli
}

/// La coppia di prova: la pubblica è testo da dare al plugin, la privata sta
/// nella cartella di prova e sparisce con lei.
struct Keys {
    directory: PathBuf,
    public: String,
}

impl Drop for Keys {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Esegue un comando della CLI e pretende che riesca.
fn tauri(args: &[&str]) {
    let output = Command::new("node")
        .arg(tauri_cli())
        .args(args)
        .output()
        .expect("node: la prova ha bisogno di Node, come il frontend");
    assert!(
        output.status.success(),
        "tauri {} è uscito con {:?}\nstdout:\n{}\nstderr:\n{}",
        args.join(" "),
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

impl Keys {
    /// Una coppia nuova, con il comando del rilascio.
    fn generate() -> Self {
        let directory = scratch();
        tauri(&[
            "signer",
            "generate",
            "--ci",
            "-p",
            "",
            "-w",
            &directory.join("key").display().to_string(),
        ]);
        let public = std::fs::read_to_string(directory.join("key.pub")).expect("chiave pubblica");
        // Il testo di `plugins.updater.pubkey`: una riga, in base64, com'è il
        // file `.pub` della CLI; la privata sta accanto, in 0600.
        assert_eq!(public.lines().count(), 1, "{public}");
        assert!(public.starts_with("dW50cnVzdGVkIGNvbW1lbnQ6"), "{public}");
        assert!(
            std::fs::metadata(directory.join("key"))
                .expect("chiave privata")
                .len()
                > 0
        );
        Self { directory, public }
    }

    /// Firma un file legando la firma alla versione, come `tauri build` con
    /// `createUpdaterArtifacts`: dà il contenuto del `.sig`.
    fn sign(&self, version: &str, bytes: &[u8]) -> String {
        let file = self.directory.join(format!("artifact-{version}"));
        std::fs::write(&file, bytes).expect("file da firmare");
        tauri(&[
            "signer",
            "sign",
            "--private-key-path",
            &self.directory.join("key").display().to_string(),
            "-p",
            "",
            "--app-version",
            version,
            &file.display().to_string(),
        ]);
        let signature = std::fs::read_to_string(format!("{}.sig", file.display())).expect("firma");
        std::fs::remove_file(&file).ok();
        std::fs::remove_file(format!("{}.sig", file.display())).ok();
        signature
    }
}

/// Ciò che il server locale serve.
#[derive(Clone, Default)]
struct Served {
    manifest: Vec<u8>,
    artifact: Vec<u8>,
}

/// Un server HTTP su `127.0.0.1`, di una prova soltanto: risponde a una
/// connessione per volta e si ferma quando glielo si chiede.
#[derive(Clone)]
struct Server {
    served: Arc<Mutex<Served>>,
    stop: Arc<AtomicBool>,
    port: u16,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("porta locale");
        let port = listener.local_addr().expect("indirizzo").port();
        let served = Arc::new(Mutex::new(Served::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_served = Arc::clone(&served);
        let thread_stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if thread_stop.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(stream) = stream {
                    answer(stream, &thread_served);
                }
            }
        });
        Self { served, stop, port }
    }

    /// La porta locale, per un indirizzo che non risponde: il listener è
    /// chiuso e la porta resta occupata da nessuno.
    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("porta locale");
        listener.local_addr().expect("indirizzo").port()
    }

    /// Un indirizzo del manifest sul server.
    fn address(&self, channel: Channel) -> String {
        format!(
            "http://127.0.0.1:{}/{}",
            self.port,
            match channel {
                Channel::Stable => "stable.json",
                Channel::Beta => "beta.json",
            }
        )
    }

    fn serve(&self, manifest: Vec<u8>, artifact: &[u8]) {
        *locked(&self.served) = Served {
            manifest,
            artifact: artifact.to_vec(),
        };
    }

    fn halt(&self) {
        self.stop.store(true, Ordering::Relaxed);
        // Sveglia l'`accept` per fargli vedere la bandiera.
        let address: std::net::SocketAddr = format!("127.0.0.1:{}", self.port)
            .parse()
            .expect("indirizzo");
        let _ = TcpStream::connect_timeout(&address, Duration::from_secs(2));
    }
}

/// Risponde a una richiesta: il manifest sul suo percorso, il pacchetto su
/// `/artifact`, altrove `404`; poi chiude.
fn answer(mut stream: TcpStream, served: &Mutex<Served>) {
    let mut head = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                head.extend_from_slice(&buffer[..read]);
                if head.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let head = String::from_utf8_lossy(&head);
    let path = head.split_whitespace().nth(1).unwrap_or("/");
    let served = locked(served);
    let (status, content_type, body) = match path {
        "/stable.json" | "/beta.json" => ("200 OK", "application/json", served.manifest.clone()),
        "/artifact" => (
            "200 OK",
            "application/octet-stream",
            served.artifact.clone(),
        ),
        _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
    };
    drop(served);
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(response.as_bytes()).is_ok() {
        let _ = stream.write_all(&body);
        let _ = stream.flush();
    }
}

/// Il manifest di un canale, come lo scrive `release-manifest.mjs`: la
/// versione, la data, nessuna nota e la piattaforma di questa installazione.
fn manifest(version: &str, platform: &str, signature: &str, server: &Server) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "version": version,
        "notes": "",
        "pub_date": "2026-12-19T10:00:00Z",
        "platforms": {
            platform: { "signature": signature, "url": format!("http://127.0.0.1:{}/artifact", server.port) }
        }
    }))
    .expect("manifest serializzabile")
}

/// La chiave di `platforms` con cui il plugin cerca questa installazione in una
/// build di prova: `{os}-{arch}` — su macOS il bundler non c'è ancora e il
/// plugin prova `{os}-{arch}-{bundle}`, poi `{os}-{arch}`.
fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    // `x86_64` e `aarch64` hanno lo stesso nome nelle due costanti.
    format!("{os}-{}", std::env::consts::ARCH)
}

/// Tutto ciò che serve a provare il backend vero.
struct Fixture {
    _app: tauri::App<MockRuntime>,
    backend: Real<MockRuntime>,
    controller: Arc<Controller<Real<MockRuntime>>>,
    server: Server,
    keys: Keys,
    artifact: Vec<u8>,
}

impl Fixture {
    fn start() -> Self {
        let keys = Keys::generate();
        let server = Server::start();
        let address = {
            let server = server.clone();
            move |channel: Channel| server.address(channel)
        };
        let mut context = mock_context(noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".to_owned(),
            json!({ "pubkey": "", "endpoints": [], "requireSignedVersion": true }),
        );
        let app = mock_builder()
            .plugin(
                tauri_plugin_updater::Builder::new()
                    .pubkey(keys.public.clone())
                    .build(),
            )
            .build(context)
            .expect("l'applicazione finta");
        let backend = Real::with_manifests(app.handle().clone(), keys.public.clone(), address);
        let store = Arc::new(Store::load(scratch().join(crate::settings::FILE)));
        store.replace(Settings {
            onboarding: Onboarding::Done,
            updates: UpdatePreferences {
                channel: Channel::Stable,
                auto_download: true,
            },
            ..Settings::default()
        });
        let controller = Arc::new(Controller::new(
            backend.clone(),
            store,
            None,
            Hooks {
                changed: Box::new(|_| {}),
                ready: Box::new(|_| {}),
            },
        ));
        Self {
            _app: app,
            backend,
            controller,
            server,
            keys,
            artifact:
                b"un pacchetto firmato per la prova: questi byte sono quelli che il plugin installa"
                    .to_vec(),
        }
    }

    /// Il manifest di `version`, firmato per quella versione, con il pacchetto
    /// dato.
    fn announce(&self, version: &str, artifact: &[u8]) {
        let signature = self.keys.sign(version, artifact);
        self.server.serve(
            manifest(version, &platform(), &signature, &self.server),
            artifact,
        );
    }

    fn check(&self) -> Result<Option<Found<tauri_plugin_updater::Update>>, super::Error> {
        self.backend.check(Channel::Stable)
    }

    fn download(
        &self,
        found: &Found<tauri_plugin_updater::Update>,
    ) -> Result<Package<tauri_plugin_updater::Update>, super::Error> {
        self.backend.download(found, &mut |_, _| {})
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn the_real_backend_finds_downloads_and_verifies_what_the_release_signer_signs() {
    let fixture = Fixture::start();
    let artifact = fixture.artifact.clone();

    // 1. Trovato: la versione e la data del manifest, e nient'altro — le note
    //    non ci sono.
    fixture.announce("9.9.9", &artifact);
    let found = fixture
        .check()
        .expect("controllo")
        .expect("un aggiornamento");
    assert_eq!(
        found.release,
        Release {
            version: "9.9.9".to_owned(),
            date: Some("2026-12-19T10:00:00Z".to_owned()),
        }
    );
    assert_eq!(
        serde_json::to_value(&found.release).expect("serializzabile"),
        json!({ "version": "9.9.9", "date": "2026-12-19T10:00:00Z" })
    );

    // 2. Scaricato e verificato: i byte sono quelli, e l'avanzamento arriva
    //    fino alla dimensione dichiarata.
    let mut progress = Vec::new();
    let package = fixture
        .backend
        .download(&found, &mut |received, total| {
            progress.push((received, total))
        })
        .expect("download");
    assert_eq!(package.bytes, artifact);
    let size = u64::try_from(artifact.len()).expect("una dimensione");
    assert_eq!(progress.last(), Some(&(size, Some(size))));

    // 3. Un byte cambiato durante il viaggio: non verifica, e non si installa.
    let mut tampered = artifact.clone();
    tampered[0] ^= 0xff;
    fixture.server.serve(
        manifest(
            "9.9.9",
            &platform(),
            &fixture.keys.sign("9.9.9", &artifact),
            &fixture.server,
        ),
        &tampered,
    );
    let error = fixture.download(&found).expect_err("pacchetto cambiato");
    assert!(matches!(
        error,
        super::Error::Failed {
            kind: Kind::Unverified,
            ..
        }
    ));

    // 4. Un manifest che annuncia un'altra versione con la firma di questa:
    //    `requireSignedVersion` lo rifiuta, e l'errore dice quali sono.
    let signature = fixture.keys.sign("9.9.9", &artifact);
    fixture.server.serve(
        manifest("9.9.10", &platform(), &signature, &fixture.server),
        &artifact,
    );
    // Il controllo accetta il manifest — la versione è più nuova — ed è il
    // download che verifica la firma.
    let found = fixture
        .check()
        .expect("controllo")
        .expect("un aggiornamento");
    assert_eq!(found.release.version, "9.9.10");
    let error = fixture
        .download(&found)
        .expect_err("firma di un'altra versione");
    let message = match &error {
        super::Error::Failed { kind, message } => {
            assert_eq!(*kind, Kind::Unverified);
            message
        }
    };
    assert!(
        message.contains("9.9.9") && message.contains("9.9.10"),
        "{message}"
    );

    // 5. La chiave pubblica di un altro: niente.
    let other = Keys::generate();
    let server = fixture.server.clone();
    let other_backend =
        Real::with_manifests(fixture._app.handle().clone(), other.public.clone(), {
            move |channel| server.address(channel)
        });
    let error = other_backend
        .download(&found, &mut |_, _| {})
        .expect_err("la chiave non è quella");
    assert!(matches!(
        error,
        super::Error::Failed {
            kind: Kind::Unverified,
            ..
        }
    ));
    drop(other);

    // 6. Senza la piattaforma di questa installazione: niente da installare
    //    qui, e lo dice.
    fixture.server.serve(
        serde_json::to_vec(&json!({
            "version": "9.9.9",
            "pub_date": "2026-12-19T10:00:00Z",
            "platforms": { "linux-riscv64-appimage": { "signature": signature, "url": "https://example.invalid/x" } }
        }))
        .expect("manifest"),
        &artifact,
    );
    let error = fixture.check().expect_err("nessuna piattaforma");
    assert!(matches!(
        error,
        super::Error::Failed {
            kind: Kind::Unsupported,
            ..
        }
    ));

    // 7. Una versione che non è più nuova: nessun aggiornamento, senza errore.
    let old = fixture.keys.sign("0.1.0", &artifact);
    fixture.server.serve(
        manifest("0.1.0", &platform(), &old, &fixture.server),
        &artifact,
    );
    assert!(fixture.check().expect("controllo").is_none());

    // 8. Un server che non risponde: rete.
    let closed = Server::closed_port();
    let unreachable = Real::with_manifests(
        fixture._app.handle().clone(),
        fixture.keys.public.clone(),
        move |_| format!("http://127.0.0.1:{closed}/stable.json"),
    );
    let error = unreachable
        .check(Channel::Stable)
        .expect_err("nessun server");
    assert!(matches!(
        error,
        super::Error::Failed {
            kind: Kind::Network,
            ..
        }
    ));

    // 9. Per intero, dal controller: il pacchetto pronto è annunciato e la
    //    vista lo dice. `install` non si chiama qui.
    fixture.announce("9.9.9", &artifact);
    assert!(matches!(
        fixture.controller.check(Origin::Manual, 1),
        Ok(UpdateView::Ready { .. })
    ));
    fixture.server.halt();
}

#[test]
fn without_a_public_key_the_real_backend_is_never_built() {
    // La decisione è presa prima del plugin: una chiave vuota, o di spazi, non
    // controlla da nessuna posizione.
    for pubkey in ["", " "] {
        assert_eq!(
            Unavailable::reason(crate::location::Location::Installed, pubkey),
            Some(Unavailable::NoKey)
        );
    }
}
