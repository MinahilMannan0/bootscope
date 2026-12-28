//! The internet connection.
//!
//! From bottom to top:
//! * virtio/net.rs   the network card: sends and receives raw packets.
//! * smoltcp         a library that turns packets into connections (TCP/IP).
//! * this file       gets our address (DHCP), finds computers by name (DNS),
//!                   and runs jobs in the background.
//! * link.rs         one connection, encrypted (TLS) for https addresses.
//! * http.rs         asks a web server for a page or file.
//! * desktop/apps/internet.rs   the browser.
//!
//! Waiting for the network must never freeze the desktop. So an app only
//! leaves a JOB here and looks later if it is done. Three threads ("web")
//! work on jobs, a fourth ("network") answers the network the whole time.

mod http;
mod link;
pub mod random;
pub mod url;

pub use http::Page;

use crate::activity::{log, Kind};
use crate::virtio::net::{self as card, Card};
use crate::{interrupts, thread};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Checksum, ChecksumCapabilities, Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, dns, icmp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, IpAddress, IpCidr, Icmpv4Packet, Icmpv4Repr, Ipv4Address};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

// ---------------------------------------------------------------------------
// The network card, as smoltcp wants to see it
// ---------------------------------------------------------------------------

pub struct Arrived(Vec<u8>);
pub struct Leaving<'a>(&'a mut Card);

impl RxToken for Arrived {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Leaving<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        self.0.send(len, f)
    }
}

impl Device for Card {
    type RxToken<'a> = Arrived;
    type TxToken<'a> = Leaving<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Arrived, Leaving<'_>)> {
        if !self.can_send() {
            return None; // an answer might be needed
        }
        let (slot, packet) = self.next_packet()?;
        let packet = Arrived(packet.to_vec());
        self.give_back(slot);
        Some((packet, Leaving(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Leaving<'_>> {
        self.can_send().then(|| Leaving(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = card::MTU;
        c.max_burst_size = Some(16);
        c
    }
}

// ---------------------------------------------------------------------------
// The connection to the network
// ---------------------------------------------------------------------------

struct Net {
    card: Card,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    info: Info,
}

#[derive(Clone, Default)]
pub struct Info {
    pub mac: String,
    pub address: String,
    pub router: String,
    pub dns: String,
    pub real_random: bool,
}

static NET: Mutex<Option<Net>> = Mutex::new(None);
static PRESENT: AtomicBool = AtomicBool::new(false);
static ONLINE: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);

/// (pages and files loaded, secure connections made)
pub static LOADED: AtomicU64 = AtomicU64::new(0);
pub static SECURED: AtomicU64 = AtomicU64::new(0);

/// Do we have an address on the network?
pub fn online() -> bool {
    ONLINE.load(Relaxed) && ENABLED.load(Relaxed)
}

/// Is there a network card at all?
pub fn present() -> bool {
    PRESENT.load(Relaxed)
}

pub fn enabled() -> bool {
    ENABLED.load(Relaxed)
}

/// Switch the internet on or off (a button in Settings).
pub fn enable(on: bool) {
    ENABLED.store(on, Relaxed);
}

pub fn info() -> Info {
    without_interrupts(|| NET.lock().as_ref().map(|n| n.info.clone())).unwrap_or_default()
}

fn now() -> Instant {
    Instant::from_millis((interrupts::ticks() * 1000 / interrupts::TIMER_HZ) as i64)
}

/// Use the network for a moment. Interrupts are off meanwhile, so that no
/// other thread can come between; `f` must be quick.
fn with<R>(f: impl FnOnce(&mut Net) -> R) -> Option<R> {
    without_interrupts(|| {
        let mut guard = NET.lock();
        let net = guard.as_mut()?;
        net.poll();
        let result = f(net);
        net.poll();
        Some(result)
    })
}

impl Net {
    /// Let smoltcp handle packets that arrived and send what is waiting.
    fn poll(&mut self) {
        if !ENABLED.load(Relaxed) {
            return;
        }
        self.iface.poll(now(), &mut self.card, &mut self.sockets);
        match self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
            Some(dhcpv4::Event::Configured(c)) => {
                self.info.address = c.address.to_string();
                self.info.router = c.router.map(|r| r.to_string()).unwrap_or_default();
                let servers: Vec<IpAddress> = c.dns_servers.iter().map(|&s| IpAddress::Ipv4(s)).collect();
                self.info.dns = servers.first().map(|s| s.to_string()).unwrap_or_default();
                let address = c.address;
                let router = c.router;
                self.iface.update_ip_addrs(|a| {
                    a.clear();
                    let _ = a.push(IpCidr::Ipv4(address));
                });
                if let Some(r) = router {
                    let _ = self.iface.routes_mut().add_default_ipv4_route(r);
                }
                self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(&servers);
                if !ONLINE.swap(true, Relaxed) {
                    log(Kind::Network, format_args!("Connected: this computer now has the address {}", self.info.address));
                }
            }
            Some(dhcpv4::Event::Deconfigured) => {
                self.iface.update_ip_addrs(|a| a.clear());
                self.iface.routes_mut().remove_default_ipv4_route();
                ONLINE.store(false, Relaxed);
            }
            None => {}
        }
    }
}

/// Start the network card and the threads. Returns the card's address.
pub fn init() -> Option<String> {
    let mut card = Card::open()?;
    let real_random = random::init();
    let mac = EthernetAddress(card.mac);
    let mut config = Config::new(mac.into());
    config.random_seed = random::number();
    let iface = Interface::new(config, &mut card, now());
    let mut sockets = SocketSet::new(Vec::new());
    let dhcp = sockets.add(dhcpv4::Socket::new());
    let dns = sockets.add(dns::Socket::new(&[], Vec::new()));
    let info = Info { mac: mac.to_string(), real_random, ..Info::default() };
    *NET.lock() = Some(Net { card, iface, sockets, dhcp, dns, info });
    PRESENT.store(true, Relaxed);
    thread::spawn_system("network", keep_alive, 128 * 1024)?;
    for _ in 0..3 {
        thread::spawn_system("web", worker, 512 * 1024)?;
    }
    Some(mac.to_string())
}

/// The "network" thread: also when no job is running, packets must be answered.
fn keep_alive() {
    loop {
        with(|_| ());
        thread::sleep(if online() { 5 } else { 2 });
    }
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

pub enum Task {
    /// Load a page or file. `form`: send this text to the server (POST).
    Load { url: String, form: Option<String> },
    /// How long does a message to this computer and back take?
    Ping(String),
    /// Which address belongs to this name?
    Lookup(String),
}

pub enum Answer {
    Page(Box<Page>),
    Text(String),
}

struct Job {
    id: u32,
    task: Option<Task>, // None: a thread is working on it
    step: &'static str,
    received: usize,
    total: Option<usize>,
    answer: Option<Result<Answer, String>>,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
static NEXT_JOB: AtomicU32 = AtomicU32::new(1);

fn jobs<R>(f: impl FnOnce(&mut Vec<Job>) -> R) -> R {
    without_interrupts(|| f(&mut JOBS.lock()))
}

/// Give the network something to do. Returns the number of the job.
pub fn start(task: Task) -> u32 {
    let id = NEXT_JOB.fetch_add(1, Relaxed);
    let missing = (!present()).then(|| Err(String::from("This computer has no network card. Start BootScope with start.bat or 'cargo run'.")));
    jobs(|j| j.push(Job { id, task: Some(task), step: "Waiting", received: 0, total: None, answer: missing }));
    id
}

pub fn load(url: &str) -> u32 {
    start(Task::Load { url: url.to_string(), form: None })
}

/// Forget a job, finished or not.
pub fn cancel(id: u32) {
    let job = jobs(|j| j.iter().position(|j| j.id == id).map(|i| j.swap_remove(i)));
    drop(job); // frees the memory after the lock is released
}

/// (what it is doing, bytes so far, bytes expected)
pub fn progress(id: u32) -> Option<(&'static str, usize, Option<usize>)> {
    jobs(|j| j.iter().find(|j| j.id == id).map(|j| (j.step, j.received, j.total)))
}

/// The answer, once the job is done. Can be taken only once.
pub fn take(id: u32) -> Option<Result<Answer, String>> {
    jobs(|j| {
        let i = j.iter().position(|j| j.id == id && j.answer.is_some())?;
        j.swap_remove(i).answer
    })
}

/// How many jobs are waiting or running?
pub fn busy() -> usize {
    jobs(|j| j.iter().filter(|j| j.answer.is_none()).count())
}

/// A "web" thread: take a job, do it, leave the answer.
fn worker() {
    let mut kept = None; // the last connection, often needed again
    loop {
        let next = jobs(|j| j.iter_mut().find(|j| j.task.is_some() && j.answer.is_none()).map(|j| (j.id, j.task.take())));
        let Some((id, Some(task))) = next else {
            thread::sleep(3);
            continue;
        };
        let mut wait = Wait { job: id, until: interrupts::ticks() + TIMEOUT };
        let answer = match task {
            Task::Load { url, form } => http::load(&url, form, &mut kept, &mut wait).map(|p| Answer::Page(Box::new(p))),
            Task::Ping(host) => ping(&host, &mut wait).map(Answer::Text),
            Task::Lookup(name) => lookup(&name, &mut wait).map(|a| Answer::Text(format!("{name} has the address {a}"))),
        };
        let mut answer = Some(answer);
        jobs(|j| {
            if let Some(j) = j.iter_mut().find(|j| j.id == id) {
                j.answer = answer.take();
            }
        });
    }
}

const TIMEOUT: u64 = 20 * interrupts::TIMER_HZ;

/// Waiting inside a job: ends when it takes too long or nobody wants the
/// answer any more.
pub struct Wait {
    job: u32,
    until: u64,
}

impl Wait {
    /// Sleep a moment, then look again.
    fn pause(&mut self) -> Result<(), String> {
        if interrupts::ticks() > self.until {
            return Err(String::from("The other computer does not answer."));
        }
        if !enabled() {
            return Err(String::from("The internet is switched off in Settings."));
        }
        if progress(self.job).is_none() {
            return Err(String::from("Stopped"));
        }
        thread::sleep(1);
        Ok(())
    }

    /// Something happened, so begin counting again.
    fn more_time(&mut self) {
        self.until = interrupts::ticks() + TIMEOUT;
    }

    fn step(&mut self, step: &'static str) {
        self.more_time();
        jobs(|j| j.iter_mut().filter(|j| j.id == self.job).for_each(|j| j.step = step));
    }

    fn progress(&mut self, received: usize, total: Option<usize>) {
        self.more_time();
        jobs(|j| j.iter_mut().filter(|j| j.id == self.job).for_each(|j| (j.received, j.total) = (received, total)));
    }
}

// ---------------------------------------------------------------------------
// Names (DNS) and ping
// ---------------------------------------------------------------------------

/// Lines of the file /hosts.txt: names that we know without asking.
static HOSTS: Mutex<Vec<(String, Ipv4Address)>> = Mutex::new(Vec::new());

/// Read the files that change how the network behaves:
/// /hosts.txt ("10.0.2.2 my-server") and trusted certificates (*.crt, *.der).
pub fn read_settings(fs: &crate::fs::RamFs) {
    let text = fs.read("/hosts.txt").unwrap_or("");
    let hosts = text.lines().filter_map(|l| {
        let (address, name) = l.trim().split_once(' ')?;
        Some((name.trim().to_ascii_lowercase(), address.parse().ok()?))
    }).collect();
    let old = without_interrupts(|| core::mem::replace(&mut *HOSTS.lock(), hosts));
    drop(old);
    link::set_extra_trust(fs.files().iter().filter(|f| f.path.starts_with("/certificates/") && !f.is_dir).map(|f| f.data.clone()).collect());
}

fn lookup(name: &str, wait: &mut Wait) -> Result<Ipv4Address, String> {
    if let Ok(address) = name.parse() {
        return Ok(address);
    }
    let known = without_interrupts(|| HOSTS.lock().iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1));
    if let Some(address) = known {
        return Ok(address);
    }
    wait.step("Connecting to the network");
    while !online() {
        wait.pause().map_err(|e| if e.starts_with("The other") { String::from("There is no connection to the network.") } else { e })?;
    }
    wait.step("Looking up the name");
    let missing = || format!("There is no computer with the name {name}.");
    let query = with(|n| {
        let dns = n.sockets.get_mut::<dns::Socket>(n.dns);
        dns.start_query(n.iface.context(), name, smoltcp::wire::DnsQueryType::A)
    }).and_then(|q| q.ok()).ok_or_else(missing)?;
    loop {
        let result = with(|n| n.sockets.get_mut::<dns::Socket>(n.dns).get_query_result(query));
        match result {
            Some(Ok(list)) => {
                return list.iter().map(|a| match a { IpAddress::Ipv4(a) => *a }).next().ok_or_else(missing);
            }
            Some(Err(dns::GetQueryResultError::Pending)) => {
                if let Err(e) = wait.pause() {
                    with(|n| n.sockets.get_mut::<dns::Socket>(n.dns).cancel_query(query));
                    return Err(e);
                }
            }
            _ => return Err(missing()),
        }
    }
}

/// The CPU's own clock, much finer than the timer (10 ms).
fn micros() -> u64 {
    static START: AtomicU64 = AtomicU64::new(0);
    static TICK: AtomicU64 = AtomicU64::new(0);
    // SAFETY: reading the time-stamp counter has no side effects.
    let tsc = unsafe { core::arch::x86_64::_rdtsc() };
    let tick = interrupts::ticks();
    if START.load(Relaxed) == 0 {
        START.store(tsc, Relaxed);
        TICK.store(tick, Relaxed);
        thread::sleep(20); // learn how fast it counts
        return micros();
    }
    let (cycles, ticks) = (tsc - START.load(Relaxed), (tick - TICK.load(Relaxed)).max(1));
    let per_tick = (cycles / ticks).max(1);
    (cycles as u128 * (1_000_000 / interrupts::TIMER_HZ) as u128 / per_tick as u128) as u64
}

fn ping(host: &str, wait: &mut Wait) -> Result<String, String> {
    let address = lookup(host, wait)?;
    wait.step("Waiting for answers");
    let mut text = format!("PING {host} ({address})\n");
    let ident = random::number() as u16;
    let buffer = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 8], vec![0; 1024]);
    let handle = with(|n| {
        let mut socket = icmp::Socket::new(buffer(), buffer());
        let _ = socket.bind(icmp::Endpoint::Ident(ident));
        n.sockets.add(socket)
    }).ok_or("no network card")?;
    let mut checksums = ChecksumCapabilities::default();
    checksums.icmpv4 = Checksum::Both;
    let mut times = Vec::new();
    for seq_no in 1..=4u16 {
        let sent = micros();
        with(|n| {
            let repr = Icmpv4Repr::EchoRequest { ident, seq_no, data: b"Hello from a small computer" };
            if let Ok(space) = n.sockets.get_mut::<icmp::Socket>(handle).send(repr.buffer_len(), address.into()) {
                repr.emit(&mut Icmpv4Packet::new_unchecked(space), &checksums);
            }
        });
        let until = interrupts::ticks() + interrupts::TIMER_HZ;
        let mut answered = false;
        while !answered && interrupts::ticks() < until {
            answered = with(|n| {
                let socket = n.sockets.get_mut::<icmp::Socket>(handle);
                while let Ok((data, from)) = socket.recv() {
                    let reply = Icmpv4Packet::new_checked(data).ok().and_then(|p| Icmpv4Repr::parse(&p, &checksums).ok());
                    if from == address.into() && matches!(reply, Some(Icmpv4Repr::EchoReply { seq_no: s, .. }) if s == seq_no) {
                        return true;
                    }
                }
                false
            }).unwrap_or(false);
            if !answered {
                thread::yield_now(); // no sleep: we want the exact time
            }
        }
        if answered {
            times.push(micros() - sent);
            text += &format!("  answer {seq_no} after {} ms\n", millis(micros() - sent));
        } else {
            text += &format!("  no answer to message {seq_no}\n");
            if seq_no == 2 && times.is_empty() {
                break;
            }
        }
        wait.pause()?;
    }
    with(|n| n.sockets.remove(handle));
    if times.is_empty() {
        // Many networks do not let ping messages out. A web server still
        // answers when we ask it for a connection.
        for port in [443, 80] {
            let start = micros();
            if let Ok(link) = link::Link::open(host, port, false, wait) {
                text += &format!("  but it accepts a web connection, after {} ms\n", millis(micros() - start));
                drop(link);
                return Ok(text);
            }
        }
        return Err(format!("{text}It cannot be reached."));
    }
    let sum: u64 = times.iter().sum();
    text += &format!("{} answers, {} ms on average", times.len(), millis(sum / times.len() as u64));
    Ok(text)
}

fn millis(us: u64) -> String {
    format!("{}.{:02}", us / 1000, us / 10 % 100)
}
