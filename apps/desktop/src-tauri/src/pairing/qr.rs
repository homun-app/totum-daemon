//! Il QR del pairing, disegnato nel processo Rust (DA3).
//!
//! L'URI `totum://pair/1` porta il codice lungo ed è l'unico canale che lo
//! contiene: non arriva mai alla webview. Qui diventa un documento SVG —
//! sfondo bianco, moduli neri riuniti in un solo `path`, margine di quiete di
//! quattro moduli come chiede lo standard QR — senza script, senza riferimenti
//! esterni e senza il testo codificato. Lo disegna `qrcodegen`, la stessa
//! versione e la stessa correzione d'errore della console di `totum pair`.

use qrcodegen::{QrCode, QrCodeEcc};

/// Margine di quiete attorno al codice, in moduli.
pub const QUIET_MODULES: u32 = 4;

/// Correzione d'errore: la stessa della console di `totum pair`.
const ECC: QrCodeEcc = QrCodeEcc::Medium;

/// L'URI come documento SVG quadrato, con un modulo per unità.
pub fn svg(uri: &str) -> Result<String, qrcodegen::DataTooLong> {
    let code = QrCode::encode_text(uri, ECC)?;
    let size = u32::try_from(code.size()).expect("la versione del QR è positiva");
    let full = size + 2 * QUIET_MODULES;
    let mut path = String::new();
    for row in 0..size {
        let mut column = 0;
        while column < size {
            // Le corse di moduli scuri di una riga diventano un rettangolo
            // ciascuna: il percorso resta corto anche per un URI lungo.
            if !dark(&code, column, row) {
                column += 1;
                continue;
            }
            let start = column;
            while column < size && dark(&code, column, row) {
                column += 1;
            }
            let run = column - start;
            path.push_str(&format!(
                "M{} {}h{run}v1h-{run}z",
                start + QUIET_MODULES,
                row + QUIET_MODULES
            ));
        }
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{full}\" height=\"{full}\" viewBox=\"0 0 {full} {full}\" shape-rendering=\"crispEdges\"><rect width=\"{full}\" height=\"{full}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#111\"/></svg>"
    ))
}

fn dark(code: &QrCode, column: u32, row: u32) -> bool {
    code.get_module(
        i32::try_from(column).expect("colonna"),
        i32::try_from(row).expect("riga"),
    )
}

/// Porta del canale TLS dichiarata dal QR (`tls=<porta>`), quando c'è: la
/// stessa lettura stretta della console di `totum pair` — cifre, nessuno zero
/// iniziale e intervallo del canale. Il QR è generato dal residente, ma non ci
/// si fida ciecamente: un valore fuori forma è un canale non dichiarato.
pub fn channel_port(qr: &str) -> Option<u16> {
    let value = qr.split("&tls=").nth(1)?.split('&').next()?;
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    value.parse::<u16>().ok().filter(|port| *port >= 1024)
}

/// Porta del percorso manuale dichiarata dal QR (`addr=<host>%3A<porta>`):
/// la porta della finestra corrente, quella che il telefono raggiunge. È la
/// stessa lettura stretta di [`channel_port`]: un valore fuori forma non è una
/// porta. Il primo indirizzo basta: portano tutti la stessa porta.
pub fn manual_port(qr: &str) -> Option<u16> {
    let value = qr.split("&addr=").nth(1)?.split('&').next()?;
    let port = value.rsplit_once("%3A")?.1;
    if port.is_empty()
        || (port.len() > 1 && port.starts_with('0'))
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port >= 1024)
}

#[cfg(test)]
mod tests {
    use qrcodegen::QrCode;

    use super::{ECC, QUIET_MODULES, channel_port, manual_port, svg};

    /// Un URI come quelli del residente, con tutte le parti del contratto.
    const URI: &str = "totum://pair/1?id=0f1e2d3c4b5a69788796a5b4c3d2e1f0&code=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&salt=0011223344556677&exp=1765450000000&pin=d73d0b2c7769d779ff29d823f91f29b75226421952241e8e332b3785dff9010e&name=MacBook%20Pro&tls=7777&addr=192.0.2.10%3A5000";

    /// I nomi degli elementi del disegno, nell'ordine in cui compaiono.
    fn elements(document: &str) -> Vec<String> {
        document
            .split('<')
            // I tag di apertura cominciano con una lettera; `/svg` no.
            .filter(|piece| piece.starts_with(|character: char| character.is_ascii_alphabetic()))
            .map(|piece| {
                piece
                    .split(|character: char| !character.is_ascii_alphanumeric())
                    .next()
                    .unwrap_or("")
                    .to_owned()
            })
            .collect()
    }

    /// Il disegno tornato a griglia: `true` per un modulo scuro, con il
    /// margine di quiete attorno.
    fn modules(document: &str) -> Vec<Vec<bool>> {
        let full = document
            .split("viewBox=\"0 0 ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|size| size.parse::<usize>().ok())
            .expect("viewBox del disegno");
        let path = document
            .split(" d=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("percorso del disegno");
        let mut grid = vec![vec![false; full]; full];
        for piece in path.split('M').skip(1) {
            let mut numbers = piece.split(|character: char| !character.is_ascii_digit());
            let x: usize = numbers.next().unwrap_or("").parse().expect("x");
            let y: usize = numbers.next().unwrap_or("").parse().expect("y");
            let run: usize = numbers.next().unwrap_or("").parse().expect("corsa");
            for cell in grid[y].iter_mut().skip(x).take(run) {
                *cell = true;
            }
        }
        grid
    }

    #[test]
    fn the_drawing_is_square_with_four_modules_of_quiet_zone() {
        let document = svg(URI).expect("l'URI del residente entra sempre nel QR");
        let code = QrCode::encode_text(URI, ECC).expect("codificabile");
        let full = code.size() as u32 + 2 * QUIET_MODULES;
        assert_eq!(QUIET_MODULES, 4);
        assert!(document.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(document.contains(&format!("width=\"{full}\"")));
        assert!(document.contains(&format!("height=\"{full}\"")));
        assert!(document.contains(&format!("viewBox=\"0 0 {full} {full}\"")));
        assert!(document.contains("shape-rendering=\"crispEdges\""));
        assert!(document.ends_with("</svg>"));
    }

    #[test]
    fn the_drawing_has_no_active_element_and_nothing_foreign() {
        let document = svg(URI).expect("SVG");
        assert_eq!(elements(&document), ["svg", "rect", "path"]);
        let lower = document.to_ascii_lowercase();
        for absent in [
            // Niente script, né gestori, né fogli di stile.
            "<script",
            "onload",
            "onclick",
            "onbegin",
            "javascript:",
            "<style",
            "<set",
            "<animate",
            // Niente riferimenti: il disegno non porta nulla da fuori.
            "href",
            "<image",
            "<use",
            "<foreignobject",
            "<iframe",
            "url(",
            "@import",
            // Niente testo: il QR è il solo a portare il codice.
            "<text",
            "totum",
            "0f1e2d3c",
            "192.0.2",
            "macbook",
        ] {
            assert!(!lower.contains(absent), "{absent} presente nel disegno");
        }
        // Attributi ammessi: misure numeriche, i due colori, il nome di spazio
        // e il percorso, fatto soltanto di rettangoli `M`, `h`, `v`, `z`.
        for value in document.split('"').skip(1).step_by(2) {
            let value = value.trim();
            let numeric = |text: &str| {
                text.split(' ').all(|part| {
                    !part.is_empty() && part.chars().all(|character| character.is_ascii_digit())
                })
            };
            let path = value
                .chars()
                .all(|character| character.is_ascii_digit() || "Mhvz- ".contains(character));
            assert!(
                numeric(value)
                    || path
                    || matches!(
                        value,
                        "#fff" | "#111" | "http://www.w3.org/2000/svg" | "crispEdges"
                    ),
                "attributo inatteso: {value:?}"
            );
        }
    }

    #[test]
    fn the_path_draws_exactly_the_dark_modules_of_the_code() {
        let document = svg(URI).expect("SVG");
        let code = QrCode::encode_text(URI, ECC).expect("codificabile");
        let grid = modules(&document);
        let size = code.size() as usize;
        let mut dark = 0;
        for row in 0..size {
            for column in 0..size {
                let expected = code.get_module(column as i32, row as i32);
                assert_eq!(
                    grid[row + QUIET_MODULES as usize][column + QUIET_MODULES as usize],
                    expected,
                    "modulo {column},{row}"
                );
                dark += usize::from(expected);
            }
        }
        // La quiete è bianca su tutto il contorno.
        let full = size + 2 * QUIET_MODULES as usize;
        for (row, line) in grid.iter().enumerate() {
            for (column, &dark) in line.iter().enumerate() {
                let quiet = row < 4 || row >= full - 4 || column < 4 || column >= full - 4;
                if quiet {
                    assert!(!dark, "modulo nella quiete {column},{row}");
                }
            }
        }
        assert!(dark > size * size / 3, "un QR non è quasi vuoto");
        // Ogni rettangolo del percorso è alto un modulo: una riga alla volta.
        assert!(
            document.contains("v1h-"),
            "le corse sono rettangoli di un modulo"
        );
    }

    #[test]
    fn the_finder_patterns_sit_in_three_corners() {
        let document = svg(URI).expect("SVG");
        let grid = modules(&document);
        let quiet = QUIET_MODULES as usize;
        let at = |column: usize, row: usize| grid[row + quiet][column + quiet];
        // In alto a sinistra: il quadrato esterno 7×7 con il separatore chiaro.
        for index in 0..7 {
            assert!(at(0, index) && at(6, index) && at(index, 0) && at(index, 6));
            assert!(at(7, index) == (index == 7), "il separatore è chiaro");
        }
        assert!(!at(1, 1) && !at(1, 5) && !at(5, 1) && !at(5, 5));
        for row in 2..5 {
            for column in 2..5 {
                assert!(at(column, row), "il nucleo 3×3 è scuro");
            }
        }
        // Un URI diverso è un disegno diverso.
        assert_ne!(
            svg(URI).expect("SVG"),
            svg(&format!("{URI}0")).expect("SVG")
        );
    }

    #[test]
    fn the_channel_port_is_read_from_the_qr_like_the_console() {
        assert_eq!(channel_port(URI), Some(7777));
        assert_eq!(
            channel_port("totum://pair/1?x=1&tls=1024&addr=a:b"),
            Some(1024)
        );
        assert_eq!(channel_port("totum://pair/1?x=1&tls=65535"), Some(65535));
        // Senza canale il QR non dichiara nulla.
        assert_eq!(
            channel_port("totum://pair/1?id=1&addr=192.0.2.1%3A5000"),
            None
        );
        // Un valore fuori forma non è un canale.
        for malformed in [
            "&tls=",
            "&tls=07777",
            "&tls=0",
            "&tls=1023",
            "&tls=65536",
            "&tls=77a7",
            "&tls=-1",
        ] {
            assert_eq!(
                channel_port(&format!("totum://pair/1?id=1{malformed}&addr=x")),
                None,
                "{malformed}"
            );
        }
        // Il parametro `tls` vale anche quando non è l'ultimo.
        assert_eq!(
            channel_port("totum://pair/1?id=1&tls=7777&name=x"),
            Some(7777)
        );
        // Il parametro `tls` non è mai il primo: il QR comincia da `id`.
        assert_eq!(channel_port("totum://pair/1?tls=7777"), None);
    }

    /// La porta del percorso manuale è quella dell'indirizzo del QR, letta
    /// com'è codificata; senza indirizzi o fuori forma non c'è.
    #[test]
    fn the_manual_port_is_read_from_the_qr_address() {
        assert_eq!(manual_port(URI), Some(5000));
        // IPv6, com'è codificato: `%5B…%5D%3A<porta>`.
        assert_eq!(
            manual_port("totum://pair/1&id=00&addr=%5Bfe80%3A%3A1%5D%3A52101"),
            Some(52101)
        );
        // Il primo indirizzo basta: portano tutti la stessa porta.
        assert_eq!(
            manual_port("totum://pair/1&id=00&addr=127.0.0.1%3A5000&addr=10.0.0.1%3A5001"),
            Some(5000)
        );
        assert_eq!(manual_port("totum://pair/1?id=00"), None);
        assert_eq!(manual_port("totum://pair/1?id=00&addr=10.0.0.1%3A0"), None);
        assert_eq!(
            manual_port("totum://pair/1?id=00&addr=10.0.0.1%3A0500"),
            None
        );
        assert_eq!(
            manual_port("totum://pair/1&id=00&addr=10.0.0.1%3Aporta"),
            None
        );
    }
}
