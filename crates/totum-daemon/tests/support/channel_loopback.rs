//! Collegamento al canale del controller residente nelle prove di processo.
//!
//! Il file non è una prova a sé: le prove lo includono con
//! `#[path = "support/channel_loopback.rs"] mod channel_loopback;`.

#![allow(dead_code)]

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};

/// Si collega al canale del residente in ascolto sulla porta indicata.
///
/// Il listener del canale lega `[::]:porta` dual-stack, oppure `0.0.0.0:porta`
/// dove IPv6 manca. Su macOS un socket IPv4 già legato a `127.0.0.1:porta`
/// coesiste con il dual-stack e tiene per sé le connessioni IPv4, che
/// ricevono byte in chiaro al posto del TLS; `[::1]` raggiunge sempre il
/// dual-stack. Il collegamento passa di là e ripiega su `127.0.0.1` soltanto
/// se `[::1]` è rifiutato, cioè davanti a un residente ripiegato sul solo
/// IPv4.
pub fn connect(port: u16) -> io::Result<TcpStream> {
    let refused = match TcpStream::connect(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
        Ok(stream) => return Ok(stream),
        Err(error) => error,
    };
    TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .map_err(|error| io::Error::new(error.kind(), format!("{error}; prima [::1]: {refused}")))
}

/// Host di loopback con cui raggiungere il canale, per i client che ricevono
/// un nome invece di un indirizzo: `::1` dove c'è il loopback IPv6, cioè dove
/// il residente lega il socket dual-stack; `127.0.0.1` altrove.
pub fn loopback_host() -> &'static str {
    match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, 0))) {
        Ok(_) => "::1",
        Err(_) => "127.0.0.1",
    }
}
