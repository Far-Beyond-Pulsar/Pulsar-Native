//! A game in a browser: its way to a server.
//!
//! [`Socket`] is a WebTransport session that looks like a UDP socket, so that
//! a [`Client`](super::Client) in a page is the one of any other game. The
//! browser reads in the background of the page; the game takes what came at
//! its next poll. What the page sends before there is a session is lost, as it
//! would be on the way: the client repeats it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::rc::Rc;

use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};

use super::halves::Halves;
use crate::udp::{Datagrams, HEADERS, MAX_DATAGRAM};

/// A page does not know the server's address: the browser looks it up. This
/// is what a [`Client`](super::Client) is told instead.
pub const SERVER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);

/// Datagrams kept until the next poll. A tab in the background is hardly
/// polled, and the oldest are of the least use.
const WAITING: usize = 4096;
/// What QUIC and HTTP/3 put around a datagram at most.
const AROUND: usize = 34;

#[wasm_bindgen]
extern "C" {
    type WebTransport;
    #[wasm_bindgen(constructor, catch)]
    fn new(url: &str, options: &Object) -> Result<WebTransport, JsValue>;
    #[wasm_bindgen(method, getter)]
    fn ready(this: &WebTransport) -> Promise;
    #[wasm_bindgen(method, getter)]
    fn datagrams(this: &WebTransport) -> Duplex;
    #[wasm_bindgen(method, catch)]
    fn close(this: &WebTransport) -> Result<(), JsValue>;

    type Duplex;
    #[wasm_bindgen(method, getter)]
    fn readable(this: &Duplex) -> Readable;
    #[wasm_bindgen(method, getter)]
    fn writable(this: &Duplex) -> Option<Writable>;
    #[wasm_bindgen(method, js_name = createWritable)]
    fn create_writable(this: &Duplex) -> Writable;
    #[wasm_bindgen(method, getter, js_name = maxDatagramSize)]
    fn max_datagram_size(this: &Duplex) -> f64;

    type Readable;
    #[wasm_bindgen(method, js_name = getReader)]
    fn get_reader(this: &Readable) -> Reader;
    type Reader;
    #[wasm_bindgen(method)]
    fn read(this: &Reader) -> Promise;

    type Writable;
    #[wasm_bindgen(method, js_name = getWriter)]
    fn get_writer(this: &Writable) -> Writer;
    type Writer;
    #[wasm_bindgen(method)]
    fn write(this: &Writer, datagram: &Uint8Array) -> Promise;

    #[wasm_bindgen(js_namespace = console)]
    fn error(what: &str, why: &JsValue);
}

/// Why a page cannot go to a server.
#[derive(Debug)]
pub enum PageError {
    /// The part after `#` is not the SHA-256 hash of a certificate.
    Hash(String),
    /// The browser does not take the address, or has no WebTransport.
    Refused(String),
}

impl std::fmt::Display for PageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hash(hash) => write!(f, "`{hash}` is not the hash of a certificate"),
            Self::Refused(why) => write!(f, "the browser does not go there: {why}"),
        }
    }
}

impl std::error::Error for PageError {}

/// One session, as the page's own code sees it.
struct Session {
    transport: WebTransport,
    datagrams: Duplex,
    /// Once it is there.
    writer: RefCell<Option<Writer>>,
    arrived: RefCell<VecDeque<Vec<u8>>>,
    halves: RefCell<Halves>,
    /// Takes the failure of a datagram that was not sent: it is lost.
    ignore: Function,
}

thread_local! {
    /// What JavaScript made cannot leave its thread, and a [`Socket`] may.
    static SESSIONS: RefCell<HashMap<u32, Rc<Session>>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// See the module doc. It is of use on the thread that opened it.
pub struct Socket {
    id: u32,
}

/// `host:port`, or `host:port#hash,hash` with the certificates to take though
/// no authority vouches for them.
fn read_address(address: &str) -> Result<(String, Vec<[u8; 32]>), PageError> {
    let (server, hashes) = address.split_once('#').unwrap_or((address, ""));
    let read = |hash: &str| {
        let mut bytes = [0; 32];
        let whole = hash.len() == 64 && hash.is_ascii();
        let digits = bytes.iter_mut().enumerate().all(|(at, byte)| {
            let read = hash.get(2 * at..2 * at + 2);
            let read = read.and_then(|two| u8::from_str_radix(two, 16).ok());
            *byte = read.unwrap_or(0);
            read.is_some()
        });
        match whole && digits {
            true => Ok(bytes),
            false => Err(PageError::Hash(hash.to_owned())),
        }
    };
    let hashes = hashes.split(',').filter(|hash| !hash.is_empty()).map(read);
    Ok((
        format!("https://{server}/"),
        hashes.collect::<Result<_, _>>()?,
    ))
}

fn set(object: &JsValue, key: &str, value: &JsValue) {
    // Fails only for a frozen object.
    let _ = Reflect::set(object, &key.into(), value);
}

fn options(hashes: &[[u8; 32]]) -> Object {
    let options = Object::new();
    set(&options, "congestionControl", &"low-latency".into());
    set(&options, "requireUnreliable", &true.into());
    if !hashes.is_empty() {
        let hashes = hashes.iter().map(|hash| {
            let entry = Object::new();
            set(&entry, "algorithm", &"sha-256".into());
            set(&entry, "value", &Uint8Array::from(&hash[..]));
            entry
        });
        let hashes: Array = hashes.collect();
        set(&options, "serverCertificateHashes", &hashes);
    }
    options
}

impl Socket {
    /// Go to the server at `address`: `host:port`, and `#` with the hash of its
    /// certificate (`Identity::hash` at the server) when no authority vouches
    /// for it.
    pub fn open(address: &str) -> Result<Self, PageError> {
        let (url, hashes) = read_address(address)?;
        let transport = WebTransport::new(&url, &options(&hashes))
            .map_err(|why| PageError::Refused(format!("{why:?}")))?;
        let datagrams = transport.datagrams();
        // One frame's worth at least: the browser drops what is more. The
        // second name is that of later browsers.
        for name in ["incomingHighWaterMark", "incomingMaxBufferedDatagrams"] {
            set(&datagrams, name, &(WAITING as f64).into());
        }
        let session = Rc::new(Session {
            transport,
            datagrams,
            writer: RefCell::default(),
            arrived: RefCell::default(),
            halves: RefCell::default(),
            // Not a function made of text: many pages may not have one.
            ignore: Closure::<dyn Fn(JsValue)>::new(drop)
                .into_js_value()
                .unchecked_into(),
        });
        let id = NEXT.replace(NEXT.get().wrapping_add(1));
        SESSIONS.with_borrow_mut(|all| all.insert(id, Rc::clone(&session)));
        spawn_local(async move {
            let ended = session.run().await;
            // The game's own goodbye ends it too.
            let here = SESSIONS.with_borrow(|all| all.contains_key(&id));
            if let Some(why) = ended.err().filter(|_| here) {
                error("The connection to the server ended:", &why);
            }
        });
        Ok(Self { id })
    }

    fn session(&self) -> Option<Rc<Session>> {
        SESSIONS.with_borrow(|all| all.get(&self.id).cloned())
    }
}

impl Session {
    /// Bytes the browser sends in one datagram.
    fn room(&self) -> usize {
        self.datagrams.max_datagram_size() as usize
    }

    /// Wait until it is there, then keep what comes.
    async fn run(&self) -> Result<(), JsValue> {
        JsFuture::from(self.transport.ready()).await?;
        // Browsers have one or the other.
        let made = || self.datagrams.create_writable();
        let writable = self.datagrams.writable().unwrap_or_else(made);
        *self.writer.borrow_mut() = Some(writable.get_writer());
        let reader = self.datagrams.readable().get_reader();
        loop {
            let read = JsFuture::from(reader.read()).await?;
            if Reflect::get(&read, &"done".into())?.is_truthy() {
                return Ok(());
            }
            let datagram: Uint8Array = Reflect::get(&read, &"value".into())?.dyn_into()?;
            let whole = self.halves.borrow_mut().receive(datagram.to_vec());
            let Some(whole) = whole else {
                continue;
            };
            let mut arrived = self.arrived.borrow_mut();
            if arrived.len() >= WAITING {
                arrived.pop_front();
            }
            arrived.push_back(whole);
        }
    }
}

impl Datagrams for Socket {
    fn send_to(&mut self, buf: &[u8], _: SocketAddr) -> io::Result<usize> {
        let session = self.session().ok_or(io::ErrorKind::NotConnected)?;
        let writer = session.writer.borrow();
        let writer = writer.as_ref().ok_or(io::ErrorKind::NotConnected)?;
        let sent = (session.halves.borrow_mut()).send(buf, session.room(), |head, rest| {
            let sent = writer.write(&Uint8Array::from(&[&[head], rest].concat()[..]));
            let catch = Reflect::get(&sent, &"catch".into())?;
            let catch = catch.dyn_into::<Function>()?;
            catch.call1(&sent, &session.ignore).map(drop)
        });
        sent.map_err(|why: JsValue| io::Error::other(format!("{why:?}")))?;
        Ok(buf.len())
    }

    fn recv_from(&mut self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let session = self.session().ok_or(io::ErrorKind::WouldBlock)?;
        let datagram = session.arrived.borrow_mut().pop_front();
        let datagram = datagram.ok_or(io::ErrorKind::WouldBlock)?;
        let length = datagram.len().min(buf.len());
        buf[..length].copy_from_slice(&datagram[..length]);
        Ok((length, SERVER))
    }

    fn room(&self) -> usize {
        let room = self.session().map_or(0, |session| session.room());
        room.saturating_sub(1).min(MAX_DATAGRAM)
    }

    fn headers(&self) -> usize {
        HEADERS + AROUND
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        // The page may be ending, with the thread's own data gone.
        let session = SESSIONS.try_with(|all| all.borrow_mut().remove(&self.id));
        if let Ok(Some(session)) = session {
            let _ = session.transport.close();
        }
    }
}
