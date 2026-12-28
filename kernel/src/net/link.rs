//! One connection to another computer, encrypted if we want.
//!
//! TCP carries bytes in order and without gaps, but everyone on the way can
//! read them. For https the TLS protocol goes on top: both sides agree on a
//! secret key, and the server proves who it is with a CERTIFICATE, signed by
//! an organisation that we trust. If the proof is missing, we do not connect.

use super::{with, Wait};
use crate::activity::{log, Kind};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering::Relaxed;
use core::time::Duration;
use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ClientConfig, RootCertStore};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

pub struct Link {
    pub host: String,
    pub port: u16,
    socket: SocketHandle,
    tls: Option<Box<Tls>>,
    /// Decrypted bytes that were received and not used yet.
    pub received: Vec<u8>,
    pub last_used: u64,
}

struct Tls {
    connection: UnbufferedClientConnection,
    incoming: Vec<u8>, // encrypted, from the network
}

impl Drop for Link {
    fn drop(&mut self) {
        with(|n| {
            n.sockets.get_mut::<tcp::Socket>(self.socket).abort();
            n.poll(); // tell the other side
            n.sockets.remove(self.socket);
        });
    }
}

impl Link {
    pub fn open(host: &str, port: u16, secure: bool, wait: &mut Wait) -> Result<Link, String> {
        let address = super::lookup(host, wait)?;
        wait.step("Connecting");
        let socket = with(|n| {
            let buffer = |size| tcp::SocketBuffer::new(vec![0; size]);
            let mut socket = tcp::Socket::new(buffer(128 * 1024), buffer(16 * 1024));
            let local = 49152 + (super::random::number() % 16000) as u16;
            let ok = socket.connect(n.iface.context(), (address, port), local).is_ok();
            ok.then(|| n.sockets.add(socket))
        }).flatten().ok_or("Could not begin a connection.")?;
        let mut link = Link { host: host.to_string(), port, socket, tls: None, received: Vec::new(), last_used: 0 };
        loop {
            match with(|n| n.sockets.get::<tcp::Socket>(socket).state()) {
                Some(tcp::State::Established) => break,
                Some(tcp::State::SynSent | tcp::State::SynReceived) => wait.pause()?,
                _ => return Err(format!("{host} refused the connection.")),
            }
        }
        if secure {
            wait.step("Checking the certificate");
            let name = ServerName::try_from(host.to_string()).map_err(|_| "This name cannot be used with https.")?;
            let connection = UnbufferedClientConnection::new(config(), name).map_err(explain)?;
            link.tls = Some(Box::new(Tls { connection, incoming: Vec::new() }));
            link.drive(None, wait)?; // the "handshake"
            super::SECURED.fetch_add(1, Relaxed);
            log(Kind::Network, format_args!("Secure connection to {host}: certificate checked, data encrypted"));
        } else {
            log(Kind::Network, format_args!("Connected to {host} ({address}), port {port}"));
        }
        Ok(link)
    }

    pub fn is_secure(&self) -> bool {
        self.tls.is_some()
    }

    /// Is the connection still usable for another request?
    pub fn alive(&self) -> bool {
        with(|n| {
            let s = n.sockets.get::<tcp::Socket>(self.socket);
            s.may_send() && s.may_recv()
        }).unwrap_or(false)
    }

    pub fn send(&mut self, data: &[u8], wait: &mut Wait) -> Result<(), String> {
        if self.tls.is_some() {
            self.drive(Some(data), wait).map(|_| ())
        } else {
            self.send_raw(data, wait)
        }
    }

    /// Wait for more bytes in `received`. Returns false at the end.
    pub fn receive(&mut self, wait: &mut Wait) -> Result<bool, String> {
        if self.tls.is_none() {
            let mut new = Vec::new();
            let more = self.receive_raw(&mut new, wait)?;
            self.received.extend_from_slice(&new);
            return Ok(more);
        }
        let before = self.received.len();
        loop {
            let open = self.drive_reading(wait)?;
            if self.received.len() > before || !open {
                return Ok(self.received.len() > before);
            }
        }
    }

    fn send_raw(&mut self, mut data: &[u8], wait: &mut Wait) -> Result<(), String> {
        while !data.is_empty() {
            let sent = with(|n| {
                let s = n.sockets.get_mut::<tcp::Socket>(self.socket);
                if s.may_send() { s.send_slice(data).ok() } else { None }
            }).flatten().ok_or("The connection was closed.")?;
            data = &data[sent..];
            if sent == 0 {
                wait.pause()?;
            }
        }
        Ok(())
    }

    fn receive_raw(&mut self, into: &mut Vec<u8>, wait: &mut Wait) -> Result<bool, String> {
        loop {
            // Make room first: with interrupts off, copying must be quick.
            into.reserve(64 * 1024);
            let got = with(|n| {
                let s = n.sockets.get_mut::<tcp::Socket>(self.socket);
                if s.can_recv() {
                    s.recv(|data| {
                        let len = data.len().min(64 * 1024);
                        into.extend_from_slice(&data[..len]);
                        (len, len)
                    }).ok()
                } else if s.may_recv() {
                    Some(0)
                } else {
                    None
                }
            }).flatten();
            match got {
                Some(0) => wait.pause()?,
                Some(_) => {
                    wait.more_time();
                    return Ok(true);
                }
                None => return Ok(false),
            }
        }
    }

    fn drive_reading(&mut self, wait: &mut Wait) -> Result<bool, String> {
        self.run_tls(None, true, wait)
    }

    fn drive(&mut self, send: Option<&[u8]>, wait: &mut Wait) -> Result<bool, String> {
        self.run_tls(send, false, wait)
    }

    /// Let the TLS library do one job: finish the handshake (`send` = None),
    /// send data, or receive data. The library never touches the network; it
    /// says what it needs, and we do it. Returns false if the other side ended.
    fn run_tls(&mut self, mut send: Option<&[u8]>, reading: bool, wait: &mut Wait) -> Result<bool, String> {
        enum Next { Again, Finished, NeedData, Closed }
        let mut tls = self.tls.take().ok_or("not a secure connection")?;
        let mut out = Vec::new();
        let result = loop {
            let mut got = false;
            let UnbufferedStatus { mut discard, state } = tls.connection.process_tls_records(&mut tls.incoming);
            let next = match state {
                Err(e) => break Err(explain(e)),
                Ok(ConnectionState::ReadTraffic(mut traffic)) => {
                    let mut failed = None;
                    while let Some(record) = traffic.next_record() {
                        match record {
                            Ok(r) => {
                                discard += r.discard;
                                self.received.extend_from_slice(r.payload);
                                got = true;
                            }
                            Err(e) => {
                                failed = Some(e);
                                break;
                            }
                        }
                    }
                    if let Some(e) = failed {
                        break Err(explain(e));
                    }
                    if got && reading { Next::Finished } else { Next::Again }
                }
                Ok(ConnectionState::EncodeTlsData(mut data)) => {
                    let start = out.len();
                    let mut size = 1024;
                    loop {
                        out.resize(start + size, 0);
                        match data.encode(&mut out[start..]) {
                            Ok(n) => {
                                out.truncate(start + n);
                                break;
                            }
                            Err(EncodeError::InsufficientSize(e)) => size = e.required_size,
                            Err(_) => {
                                out.truncate(start);
                                break;
                            }
                        }
                    }
                    Next::Again
                }
                Ok(ConnectionState::TransmitTlsData(data)) => {
                    data.done(); // `out` is sent right below
                    Next::Again
                }
                Ok(ConnectionState::BlockedHandshake) => Next::NeedData,
                Ok(ConnectionState::WriteTraffic(mut traffic)) => {
                    if let Some(data) = send.take() {
                        let mut size = data.len() + 512;
                        let mut done = false;
                        for _ in 0..2 {
                            out.resize(size, 0);
                            match traffic.encrypt(data, &mut out) {
                                Ok(n) => {
                                    out.truncate(n);
                                    done = true;
                                    break;
                                }
                                Err(EncryptError::InsufficientSize(e)) => size = e.required_size,
                                Err(_) => break,
                            }
                        }
                        if !done {
                            break Err(String::from("Could not encrypt the request."));
                        }
                        Next::Finished
                    } else if reading {
                        Next::NeedData
                    } else {
                        Next::Finished
                    }
                }
                Ok(ConnectionState::PeerClosed | ConnectionState::Closed) => Next::Closed,
                Ok(_) => break Err(String::from("The server did something unexpected.")),
            };
            tls.incoming.drain(..discard);
            if !out.is_empty() {
                if let Err(e) = self.send_raw(&core::mem::take(&mut out), wait) {
                    break Err(e);
                }
            }
            match next {
                Next::Again => {}
                Next::Finished => break Ok(true),
                Next::Closed => break Ok(false),
                Next::NeedData => match self.receive_raw(&mut tls.incoming, wait) {
                    Ok(true) => {}
                    Ok(false) if reading => break Ok(false),
                    Ok(false) => break Err(String::from("The server ended the connection.")),
                    Err(e) => break Err(e),
                },
            }
        };
        self.tls = Some(tls);
        result
    }
}

/// Say in plain words why a secure connection failed.
fn explain(e: rustls::Error) -> String {
    match e {
        rustls::Error::InvalidCertificate(why) => {
            use rustls::CertificateError as C;
            let why = match why {
                C::UnknownIssuer => "nobody that we trust has signed its certificate",
                C::Expired | C::ExpiredContext { .. } => "its certificate is out of date (is the clock right?)",
                C::NotValidYet | C::NotValidYetContext { .. } => "its certificate is not valid yet (is the clock right?)",
                C::NotValidForName | C::NotValidForNameContext { .. } => "its certificate belongs to another website",
                C::Revoked => "its certificate was cancelled",
                _ => "its certificate is wrong",
            };
            log(Kind::Blocked, format_args!("Refused an unsafe website: {why}"));
            format!("NOT SAFE: this website cannot prove who it is, because {why}. BootScope did not connect.")
        }
        e => format!("A secure connection is not possible ({e})."),
    }
}

// ---------------------------------------------------------------------------
// Whom do we trust?
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Clock;

impl rustls::time_provider::TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(crate::rtc::now().unix())))
    }
}

static EXTRA: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static CONFIG: Mutex<Option<Arc<ClientConfig>>> = Mutex::new(None);

/// Certificates that the user put into the folder /certificates.
pub fn set_extra_trust(certificates: Vec<Vec<u8>>) {
    let old = without_interrupts(|| {
        let mut extra = EXTRA.lock();
        if *extra == certificates {
            return None;
        }
        Some((core::mem::replace(&mut *extra, certificates), CONFIG.lock().take()))
    });
    drop(old);
}

fn config() -> Arc<ClientConfig> {
    if let Some(config) = without_interrupts(|| CONFIG.lock().clone()) {
        return config;
    }
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for der in without_interrupts(|| EXTRA.lock().clone()) {
        let _ = roots.add(CertificateDer::from(der)); // not a certificate: ignored
    }
    let mut config = ClientConfig::builder_with_details(Arc::new(rustls_rustcrypto::provider()), Arc::new(Clock))
        .with_safe_default_protocol_versions().expect("the library supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    let config = Arc::new(config);
    without_interrupts(|| *CONFIG.lock() = Some(config.clone()));
    config
}
