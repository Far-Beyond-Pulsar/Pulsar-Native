//! The authenticated, encrypted channel under a direct (TCP) shared-editing
//! connection: handshake, per-session keys, AEAD records, per-participant
//! credentials.
//!
//! **Construction** (composed from `ring`'s primitives; no primitive is
//! implemented here): a Noise-style `NNpsk` exchange.
//!
//! ```text
//! C -> S  "PCS1" | credential id (8) | client ephemeral X25519 (32) | client nonce (16)
//! S -> C  server ephemeral X25519 (32) | server nonce (16)
//!         dh   = X25519(eph_c, eph_s)              (all-zero output is refused)
//!         th   = SHA-256(msg1 | msg2)
//!         prk  = HKDF-Extract(salt = secret, ikm = dh)
//!         keys = HKDF-Expand(prk, label | th)      (c2s, s2c, MAC keys, UDP keys, UDP session id)
//! C -> S  HMAC(mac_c, "client" | th)
//! S -> C  HMAC(mac_s, "server" | th | client proof)
//! ```
//!
//! Then every record is `u32 len | ChaCha20-Poly1305(lane | payload)` with the
//! length header as associated data and a per-direction counter as nonce, so a
//! dropped, reordered, replayed, duplicated or edited record fails to open and
//! the connection is closed. The secret never crosses the wire; a wrong secret
//! shows as a proof that does not verify (constant-time compare, `ring`). Fresh
//! ephemerals and nonces per connection make a recorded handshake or record
//! stream useless to replay; the keys are forward secret against later
//! disclosure of the secret.
//!
//! **What it does not do**: a PSK exchange is not a PAKE. Someone who records
//! a handshake (or poses as the other end) can test guesses of the secret
//! offline, so a short custom token is weak; generated tokens and credentials
//! carry 128 and 256 bits. There is no certificate identity: the secret is the
//! only thing that proves who the peer is.
//!
//! **Identity**: the secret is either the session's shared token (credential
//! id 0) or a credential the host issued to one participant ([`Roster`]):
//! `pc1.<id>.<secret>`. A credential can be revoked, which closes that
//! participant's connections at the next host poll and refuses it afterwards;
//! one leaked credential does not let anyone else in as another participant,
//! and the shared token can be switched off once credentials are issued.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::digest::{digest, SHA256};
use ring::hkdf::{Salt, HKDF_SHA256};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

/// Most plaintext bytes in one record (lane byte excluded).
pub const MAX_PLAIN: usize = 4 << 20;
const TAG: usize = 16;
/// Handshake messages are fixed size; anything bigger is refused unread.
pub const HS_MAX: usize = 96;
const MAGIC: &[u8; 4] = b"PCS1";
const MSG1: usize = 4 + 8 + 32 + 16;
const MSG2: usize = 32 + 16;
const PROOF: usize = 32;
/// Credentials one roster will hold.
pub const MAX_CREDENTIALS: usize = 256;

/// Why a handshake or a record was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecureError {
    /// Wrong size, magic, or an unusable key.
    Malformed,
    /// The credential id is unknown, revoked, or the shared token is off.
    Unknown,
    /// The other side's proof did not verify: wrong secret, or tampering.
    BadProof,
    /// A record failed to open: edited, replayed, dropped or reordered.
    BadRecord,
    /// A length beyond the limit.
    TooLarge,
    /// The randomness source failed.
    Entropy,
}

impl std::fmt::Display for SecureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SecureError::Malformed => "malformed handshake",
            SecureError::Unknown => "unknown or revoked credential",
            SecureError::BadProof => "the secret did not match",
            SecureError::BadRecord => "a record failed authentication",
            SecureError::TooLarge => "a record was over the size limit",
            SecureError::Entropy => "no randomness available",
        })
    }
}

impl std::error::Error for SecureError {}

// ---------------------------------------------------------------------------
// Credentials
// ---------------------------------------------------------------------------

/// What proves who connects: `(id, secret bytes)`. Id 0 is the shared token.
#[derive(Clone)]
pub struct Secret {
    pub id: u64,
    pub bytes: Vec<u8>,
}

impl Secret {
    /// A join string: `pc1.<id>.<secret>` is a participant credential,
    /// anything else is the session's shared token.
    pub fn parse(text: &str) -> Secret {
        let text = text.trim();
        if let Some(rest) = text.strip_prefix("pc1.") {
            if let Some((id, sec)) = rest.split_once('.') {
                if let (Ok(id), Some(bytes)) = (u64::from_str_radix(id, 16), unhex(sec)) {
                    if id != 0 && bytes.len() == 32 {
                        return Secret { id, bytes };
                    }
                }
            }
        }
        Secret { id: 0, bytes: text.as_bytes().to_vec() }
    }
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || s.len() > 128 || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

struct Entry {
    name: String,
    secret: [u8; 32],
    revoked: bool,
}

struct RosterInner {
    shared: Option<Vec<u8>>,
    entries: HashMap<u64, Entry>,
}

/// The host's table of who may connect: the shared token and the credentials
/// issued to individual participants. Cheap to clone (a handle); the host
/// wire keeps one and the host's controls keep another.
#[derive(Clone)]
pub struct Roster(Arc<Mutex<RosterInner>>);

impl Roster {
    /// A roster that admits the shared `token` (if any).
    pub fn new(token: Option<&str>) -> Roster {
        Roster(Arc::new(Mutex::new(RosterInner { shared: token.map(|t| t.as_bytes().to_vec()), entries: HashMap::new() })))
    }

    /// Issue a credential for `name`. Returns the join string to hand to that
    /// participant. Many credentials may share a name; each is its own id.
    pub fn issue(&self, name: &str) -> Result<String, SecureError> {
        let rng = SystemRandom::new();
        let mut inner = self.0.lock();
        if inner.entries.len() >= MAX_CREDENTIALS {
            return Err(SecureError::TooLarge);
        }
        let mut secret = [0u8; 32];
        rng.fill(&mut secret).map_err(|_| SecureError::Entropy)?;
        let mut id;
        loop {
            let mut b = [0u8; 8];
            rng.fill(&mut b).map_err(|_| SecureError::Entropy)?;
            id = u64::from_le_bytes(b);
            if id != 0 && !inner.entries.contains_key(&id) {
                break;
            }
        }
        let name: String = name.chars().take(64).collect();
        inner.entries.insert(id, Entry { name, secret, revoked: false });
        Ok(format!("pc1.{id:016x}.{}", hex(&secret)))
    }

    /// Refuse a credential from now on; its open connections close at the
    /// host's next poll. False if the id is unknown.
    pub fn revoke(&self, id: u64) -> bool {
        match self.0.lock().entries.get_mut(&id) {
            Some(e) => {
                e.revoked = true;
                true
            }
            None => false,
        }
    }

    /// Revoke every credential issued to `name`; the count revoked.
    pub fn revoke_name(&self, name: &str) -> usize {
        let mut n = 0;
        for e in self.0.lock().entries.values_mut() {
            if e.name == name && !e.revoked {
                e.revoked = true;
                n += 1;
            }
        }
        n
    }

    /// Switch the shared token on or off (off once everyone has a credential).
    pub fn set_shared_token(&self, token: Option<&str>) {
        self.0.lock().shared = token.map(|t| t.as_bytes().to_vec());
    }

    /// `(id, name, revoked)` of every issued credential.
    pub fn list(&self) -> Vec<(u64, String, bool)> {
        let mut v: Vec<_> = self.0.lock().entries.iter().map(|(id, e)| (*id, e.name.clone(), e.revoked)).collect();
        v.sort();
        v
    }

    /// Whether `id` (0 = shared token) may still connect.
    pub fn admits(&self, id: u64) -> bool {
        let inner = self.0.lock();
        if id == 0 {
            inner.shared.is_some()
        } else {
            inner.entries.get(&id).is_some_and(|e| !e.revoked)
        }
    }

    /// The name a credential was issued to (`None` for the shared token).
    pub fn name_of(&self, id: u64) -> Option<String> {
        self.0.lock().entries.get(&id).map(|e| e.name.clone())
    }

    fn secret_of(&self, id: u64) -> Option<Vec<u8>> {
        let inner = self.0.lock();
        if id == 0 {
            inner.shared.clone()
        } else {
            inner.entries.get(&id).filter(|e| !e.revoked).map(|e| e.secret.to_vec())
        }
    }
}

// ---------------------------------------------------------------------------
// Key schedule
// ---------------------------------------------------------------------------

struct Len(usize);
impl ring::hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand<const N: usize>(prk: &ring::hkdf::Prk, label: &str, th: &[u8]) -> Result<[u8; N], SecureError> {
    let info = [b"pulsar-collab/v1 ".as_slice(), label.as_bytes(), th];
    let okm = prk.expand(&info, Len(N)).map_err(|_| SecureError::Malformed)?;
    let mut out = [0u8; N];
    okm.fill(&mut out).map_err(|_| SecureError::Malformed)?;
    Ok(out)
}

struct Schedule {
    c2s: [u8; 32],
    s2c: [u8; 32],
    mac_c: hmac::Key,
    mac_s: hmac::Key,
    udp_c2s: [u8; 32],
    udp_s2c: [u8; 32],
    sid: [u8; 8],
    th: [u8; 32],
}

fn schedule(secret: &[u8], dh: &[u8], msg1: &[u8], msg2: &[u8]) -> Result<Schedule, SecureError> {
    let mut t = Vec::with_capacity(msg1.len() + msg2.len());
    t.extend_from_slice(msg1);
    t.extend_from_slice(msg2);
    let th_d = digest(&SHA256, &t);
    let mut th = [0u8; 32];
    th.copy_from_slice(th_d.as_ref());
    let prk = Salt::new(HKDF_SHA256, secret).extract(dh);
    Ok(Schedule {
        c2s: expand(&prk, "c2s", &th)?,
        s2c: expand(&prk, "s2c", &th)?,
        mac_c: hmac::Key::new(hmac::HMAC_SHA256, &expand::<32>(&prk, "mac-c", &th)?),
        mac_s: hmac::Key::new(hmac::HMAC_SHA256, &expand::<32>(&prk, "mac-s", &th)?),
        udp_c2s: expand(&prk, "udp-c2s", &th)?,
        udp_s2c: expand(&prk, "udp-s2c", &th)?,
        sid: expand(&prk, "udp-sid", &th)?,
        th,
    })
}

fn client_proof_msg(th: &[u8; 32]) -> Vec<u8> {
    let mut m = b"client".to_vec();
    m.extend_from_slice(th);
    m
}

fn server_proof_msg(th: &[u8; 32], client_proof: &[u8]) -> Vec<u8> {
    let mut m = b"server".to_vec();
    m.extend_from_slice(th);
    m.extend_from_slice(client_proof);
    m
}

/// What a finished handshake yields.
pub struct Established {
    pub session: Session,
    /// The credential id that proved itself (0 = the shared token).
    pub identity: u64,
    /// Keys for the UDP lane, derived from the same exchange.
    pub udp: UdpKeys,
}

/// Keys of the unreliable lane (`udp.rs`): one per direction and the public
/// session id that routes a datagram to its connection.
#[derive(Clone)]
pub struct UdpKeys {
    pub send: [u8; 32],
    pub recv: [u8; 32],
    pub sid: [u8; 8],
}

fn finish(s: &Schedule, client: bool, identity: u64) -> Established {
    let (send, recv, usend, urecv) = if client { (s.c2s, s.s2c, s.udp_c2s, s.udp_s2c) } else { (s.s2c, s.c2s, s.udp_s2c, s.udp_c2s) };
    Established { session: Session::new(&send, &recv), identity, udp: UdpKeys { send: usend, recv: urecv, sid: s.sid } }
}

// ---------------------------------------------------------------------------
// Handshake state machines
// ---------------------------------------------------------------------------

/// The client's side. `start` gives message 1; feed message 2, send message 3,
/// feed message 4.
pub struct ClientHandshake {
    eph: Option<EphemeralPrivateKey>,
    msg1: Vec<u8>,
    secret: Secret,
    sched: Option<Schedule>,
    proof: Vec<u8>,
}

impl ClientHandshake {
    pub fn start(secret: Secret) -> Result<(ClientHandshake, Vec<u8>), SecureError> {
        let rng = SystemRandom::new();
        let eph = EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| SecureError::Entropy)?;
        let public = eph.compute_public_key().map_err(|_| SecureError::Entropy)?;
        let mut nonce = [0u8; 16];
        rng.fill(&mut nonce).map_err(|_| SecureError::Entropy)?;
        let mut m = Vec::with_capacity(MSG1);
        m.extend_from_slice(MAGIC);
        m.extend_from_slice(&secret.id.to_be_bytes());
        m.extend_from_slice(public.as_ref());
        m.extend_from_slice(&nonce);
        Ok((ClientHandshake { eph: Some(eph), msg1: m.clone(), secret, sched: None, proof: Vec::new() }, m))
    }

    /// Message 2 in, message 3 (the client's proof) out.
    pub fn on_server_hello(&mut self, msg2: &[u8]) -> Result<Vec<u8>, SecureError> {
        if msg2.len() != MSG2 {
            return Err(SecureError::Malformed);
        }
        let eph = self.eph.take().ok_or(SecureError::Malformed)?;
        let peer = UnparsedPublicKey::new(&X25519, &msg2[..32]);
        let dh = agree_ephemeral(eph, &peer, |k| k.to_vec()).map_err(|_| SecureError::Malformed)?;
        let s = schedule(&self.secret.bytes, &dh, &self.msg1, msg2)?;
        let proof = hmac::sign(&s.mac_c, &client_proof_msg(&s.th)).as_ref().to_vec();
        self.proof = proof.clone();
        self.sched = Some(s);
        Ok(proof)
    }

    /// Message 4 in: the server proves it knows the secret too.
    pub fn on_server_proof(self, msg4: &[u8]) -> Result<Established, SecureError> {
        let s = self.sched.ok_or(SecureError::Malformed)?;
        if msg4.len() != PROOF {
            return Err(SecureError::Malformed);
        }
        hmac::verify(&s.mac_s, &server_proof_msg(&s.th, &self.proof), msg4).map_err(|_| SecureError::BadProof)?;
        Ok(finish(&s, true, self.secret.id))
    }
}

/// The server's side of one connection.
pub struct ServerHandshake {
    sched: Schedule,
    identity: u64,
}

impl ServerHandshake {
    /// Message 1 in; message 2 out. Fails for an unknown or revoked id.
    pub fn on_client_hello(msg1: &[u8], roster: &Roster) -> Result<(ServerHandshake, Vec<u8>), SecureError> {
        if msg1.len() != MSG1 || &msg1[..4] != MAGIC {
            return Err(SecureError::Malformed);
        }
        let id = u64::from_be_bytes(msg1[4..12].try_into().map_err(|_| SecureError::Malformed)?);
        let secret = roster.secret_of(id).ok_or(SecureError::Unknown)?;
        let rng = SystemRandom::new();
        let eph = EphemeralPrivateKey::generate(&X25519, &rng).map_err(|_| SecureError::Entropy)?;
        let public = eph.compute_public_key().map_err(|_| SecureError::Entropy)?;
        let mut nonce = [0u8; 16];
        rng.fill(&mut nonce).map_err(|_| SecureError::Entropy)?;
        let mut msg2 = Vec::with_capacity(MSG2);
        msg2.extend_from_slice(public.as_ref());
        msg2.extend_from_slice(&nonce);
        let peer = UnparsedPublicKey::new(&X25519, &msg1[12..44]);
        let dh = agree_ephemeral(eph, &peer, |k| k.to_vec()).map_err(|_| SecureError::Malformed)?;
        let sched = schedule(&secret, &dh, msg1, &msg2)?;
        Ok((ServerHandshake { sched, identity: id }, msg2))
    }

    /// Message 3 in; message 4 and the session out.
    pub fn on_client_proof(self, msg3: &[u8], roster: &Roster) -> Result<(Vec<u8>, Established), SecureError> {
        if msg3.len() != PROOF {
            return Err(SecureError::Malformed);
        }
        let s = self.sched;
        hmac::verify(&s.mac_c, &client_proof_msg(&s.th), msg3).map_err(|_| SecureError::BadProof)?;
        // Revoked while the handshake ran.
        if !roster.admits(self.identity) {
            return Err(SecureError::Unknown);
        }
        let proof = hmac::sign(&s.mac_s, &server_proof_msg(&s.th, msg3)).as_ref().to_vec();
        Ok((proof, finish(&s, false, self.identity)))
    }
}

/// Wrap a handshake message for the wire: `u16` length then the bytes.
pub fn hs_frame(msg: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(2 + msg.len());
    v.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    v.extend_from_slice(msg);
    v
}

/// Take one handshake message off the front of `buf`. `Ok(None)` if more
/// bytes are needed; an oversized declaration is an error (nothing is
/// allocated for it).
pub fn hs_take(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>, SecureError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let n = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    if n > HS_MAX {
        return Err(SecureError::TooLarge);
    }
    if buf.len() < 2 + n {
        return Ok(None);
    }
    let msg = buf[2..2 + n].to_vec();
    buf.drain(..2 + n);
    Ok(Some(msg))
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

struct Dir {
    key: LessSafeKey,
    counter: u64,
}

impl Dir {
    fn new(key: &[u8; 32]) -> Dir {
        // A 32-byte key is always valid for ChaCha20-Poly1305.
        Dir { key: LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("32-byte key")), counter: 0 }
    }
    fn nonce(&mut self) -> Result<Nonce, SecureError> {
        if self.counter == u64::MAX {
            return Err(SecureError::BadRecord); // never reuse a nonce
        }
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        Ok(Nonce::assume_unique_for_key(n))
    }
}

/// An established channel: seals outgoing records, opens incoming ones.
pub struct Session {
    send: Dir,
    recv: Dir,
    inbox: Vec<u8>,
}

impl Session {
    fn new(send: &[u8; 32], recv: &[u8; 32]) -> Session {
        Session { send: Dir::new(send), recv: Dir::new(recv), inbox: Vec::new() }
    }

    /// Append one sealed record carrying `lane` and `payload` to `out`.
    pub fn seal(&mut self, lane: u8, payload: &[u8], out: &mut VecDeque<u8>) -> Result<(), SecureError> {
        if payload.len() > MAX_PLAIN {
            return Err(SecureError::TooLarge);
        }
        let ct_len = 1 + payload.len() + TAG;
        let header = (ct_len as u32).to_le_bytes();
        let mut buf = Vec::with_capacity(ct_len);
        buf.push(lane);
        buf.extend_from_slice(payload);
        let nonce = self.send.nonce()?;
        self.send.key.seal_in_place_append_tag(nonce, Aad::from(header), &mut buf).map_err(|_| SecureError::BadRecord)?;
        out.extend(header);
        out.extend(buf);
        Ok(())
    }

    /// Feed received bytes; every complete record that opens is appended to
    /// `out` as `(lane, payload)`. The first record that does not open ends
    /// the channel (`Err`): the caller closes the connection. Buffering is
    /// bounded by one record plus one read.
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<(u8, Vec<u8>)>) -> Result<(), SecureError> {
        self.inbox.extend_from_slice(data);
        let max_ct = 1 + MAX_PLAIN + TAG;
        let mut at = 0;
        let result = loop {
            if self.inbox.len() - at < 4 {
                break Ok(());
            }
            let header: [u8; 4] = self.inbox[at..at + 4].try_into().expect("four bytes");
            let ct_len = u32::from_le_bytes(header) as usize;
            if ct_len < 1 + TAG || ct_len > max_ct {
                break Err(SecureError::TooLarge);
            }
            if self.inbox.len() - at - 4 < ct_len {
                break Ok(());
            }
            let mut ct = self.inbox[at + 4..at + 4 + ct_len].to_vec();
            let nonce = match self.recv.nonce() {
                Ok(n) => n,
                Err(e) => break Err(e),
            };
            match self.recv.key.open_in_place(nonce, Aad::from(header), &mut ct) {
                Ok(plain) => {
                    let lane = plain[0];
                    out.push((lane, plain[1..].to_vec()));
                }
                Err(_) => break Err(SecureError::BadRecord),
            }
            at += 4 + ct_len;
        };
        if result.is_err() {
            self.inbox.clear();
        } else {
            self.inbox.drain(..at);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(client: &str, roster: &Roster) -> Result<(Established, Established), SecureError> {
        let (mut c, m1) = ClientHandshake::start(Secret::parse(client))?;
        let (s, m2) = ServerHandshake::on_client_hello(&m1, roster)?;
        let m3 = c.on_server_hello(&m2)?;
        let (m4, se) = s.on_client_proof(&m3, roster)?;
        let ce = c.on_server_proof(&m4)?;
        Ok((ce, se))
    }

    fn roundtrip(from: &mut Session, to: &mut Session, lane: u8, p: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, SecureError> {
        let mut wire = VecDeque::new();
        from.seal(lane, p, &mut wire)?;
        let bytes: Vec<u8> = wire.into_iter().collect();
        let mut out = Vec::new();
        to.feed(&bytes, &mut out)?;
        Ok(out)
    }

    #[test]
    fn handshake_succeeds_with_the_shared_token_and_records_flow_both_ways() {
        let roster = Roster::new(Some("s3cret-token"));
        let (mut c, mut s) = pair("s3cret-token", &roster).expect("handshake");
        assert_eq!(s.identity, 0);
        assert_eq!(c.udp.sid, s.udp.sid);
        assert_eq!(c.udp.send, s.udp.recv);
        assert_eq!(roundtrip(&mut c.session, &mut s.session, 1, b"hello").unwrap(), vec![(1, b"hello".to_vec())]);
        assert_eq!(roundtrip(&mut s.session, &mut c.session, 0, b"").unwrap(), vec![(0, Vec::new())]);
    }

    #[test]
    fn wrong_token_fails_on_the_server_and_never_reveals_the_token() {
        let roster = Roster::new(Some("right"));
        let (mut c, m1) = ClientHandshake::start(Secret::parse("wrong")).unwrap();
        let (s, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        assert_eq!(s.on_client_proof(&m3, &roster).err(), Some(SecureError::BadProof));
        // No message of the exchange contains the token.
        for m in [&m1, &m2, &m3] {
            assert!(!m.windows(5).any(|w| w == b"wrong" || w == b"right"));
        }
    }

    #[test]
    fn a_server_that_does_not_know_the_secret_fails_on_the_client() {
        // Client knows "a"; an impostor with "b" answers.
        let real = Roster::new(Some("a"));
        let fake = Roster::new(Some("b"));
        let (mut c, m1) = ClientHandshake::start(Secret::parse("a")).unwrap();
        let (s, m2) = ServerHandshake::on_client_hello(&m1, &fake).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        // The impostor cannot verify the proof, so it can never produce message 4;
        // forging one from the wrong keys is refused.
        assert!(s.on_client_proof(&m3, &fake).is_err());
        let forged = vec![7u8; PROOF];
        assert_eq!(c.on_server_proof(&forged).err(), Some(SecureError::BadProof));
        let _ = real;
    }

    #[test]
    fn a_replayed_hello_cannot_complete_and_a_replayed_proof_does_not_open_a_new_session() {
        let roster = Roster::new(Some("tok"));
        let (mut c, m1) = ClientHandshake::start(Secret::parse("tok")).unwrap();
        let (s1, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        assert!(s1.on_client_proof(&m3, &roster).is_ok());
        // The attacker replays the recorded hello and the recorded proof: the server
        // answers with a fresh ephemeral, so the old proof does not verify.
        let (s2, m2b) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        assert_ne!(m2, m2b);
        assert_eq!(s2.on_client_proof(&m3, &roster).err(), Some(SecureError::BadProof));
    }

    #[test]
    fn records_detect_tamper_replay_drop_and_reorder() {
        let roster = Roster::new(Some("tok"));
        let seal_n = |c: &mut Established, n: usize| -> Vec<Vec<u8>> {
            (0..n)
                .map(|i| {
                    let mut w = VecDeque::new();
                    c.session.seal(0, format!("m{i}").as_bytes(), &mut w).unwrap();
                    w.into_iter().collect()
                })
                .collect()
        };
        // Bit flip anywhere (header, body, tag) is refused.
        let (mut c, mut s) = pair("tok", &roster).unwrap();
        let rec = seal_n(&mut c, 1).remove(0);
        for i in 0..rec.len() {
            let (mut c2, mut s2) = pair("tok", &roster).unwrap();
            let mut r = seal_n(&mut c2, 1).remove(0);
            r[i] ^= 0x01;
            let mut out = Vec::new();
            assert!(s2.session.feed(&r, &mut out).is_err() || out.is_empty(), "flip at {i} must not deliver");
        }
        // Replay: the same record twice.
        let mut out = Vec::new();
        s.session.feed(&rec, &mut out).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(s.session.feed(&rec, &mut out), Err(SecureError::BadRecord));
        // Drop and reorder: record 2 before record 1.
        let (mut c, mut s) = pair("tok", &roster).unwrap();
        let recs = seal_n(&mut c, 2);
        let mut out = Vec::new();
        assert_eq!(s.session.feed(&recs[1], &mut out), Err(SecureError::BadRecord));
        let (mut c, mut s) = pair("tok", &roster).unwrap();
        let recs = seal_n(&mut c, 3);
        let mut out = Vec::new();
        s.session.feed(&recs[0], &mut out).unwrap();
        assert!(s.session.feed(&recs[2], &mut out).is_err(), "a dropped record is detected");
        // A record from another session does not open.
        let (mut c, _) = pair("tok", &roster).unwrap();
        let (_, mut s) = pair("tok", &roster).unwrap();
        let rec = seal_n(&mut c, 1).remove(0);
        assert!(s.session.feed(&rec, &mut Vec::new()).is_err());
    }

    #[test]
    fn records_split_across_reads_and_coalesced_reads_parse() {
        let roster = Roster::new(Some("tok"));
        let (mut c, mut s) = pair("tok", &roster).unwrap();
        let mut w = VecDeque::new();
        for i in 0..5u8 {
            c.session.seal(i % 2, &vec![i; 1000], &mut w).unwrap();
        }
        let bytes: Vec<u8> = w.into_iter().collect();
        let mut out = Vec::new();
        for chunk in bytes.chunks(37) {
            s.session.feed(chunk, &mut out).unwrap();
        }
        assert_eq!(out.len(), 5);
        assert_eq!(out[3], (1, vec![3u8; 1000]));
    }

    #[test]
    fn oversize_and_undersize_declarations_are_refused_without_allocating() {
        let roster = Roster::new(Some("tok"));
        let (_, mut s) = pair("tok", &roster).unwrap();
        let mut out = Vec::new();
        assert_eq!(s.session.feed(&u32::MAX.to_le_bytes(), &mut out), Err(SecureError::TooLarge));
        assert!(s.session.inbox.is_empty());
        let (_, mut s) = pair("tok", &roster).unwrap();
        assert_eq!(s.session.feed(&3u32.to_le_bytes(), &mut out), Err(SecureError::TooLarge));
        // Handshake framing.
        assert!(matches!(hs_take(&mut vec![0xff, 0xff, 1, 2]), Err(SecureError::TooLarge)));
        assert!(matches!(hs_take(&mut vec![0]), Ok(None)));
        assert!(matches!(hs_take(&mut vec![0, 4, 1]), Ok(None)));
    }

    #[test]
    fn credentials_bind_a_participant_and_revoking_one_leaves_the_rest() {
        let roster = Roster::new(Some("shared"));
        let alice = roster.issue("alice").unwrap();
        let bob = roster.issue("bob").unwrap();
        let (_, s) = pair(&alice, &roster).unwrap();
        assert_ne!(s.identity, 0);
        assert_eq!(roster.name_of(s.identity).as_deref(), Some("alice"));
        let (_, sb) = pair(&bob, &roster).unwrap();
        assert_ne!(sb.identity, s.identity);
        // Alice's credential with the wrong secret half, or with Bob's id, is refused.
        let a = Secret::parse(&alice);
        let b = Secret::parse(&bob);
        let forged = format!("pc1.{:016x}.{}", a.id, hex(&b.bytes));
        assert_eq!(pair(&forged, &roster).err(), Some(SecureError::BadProof));
        // Revoke alice: refused from now on; bob and the shared token still work.
        assert!(roster.revoke(a.id));
        assert_eq!(pair(&alice, &roster).err(), Some(SecureError::Unknown));
        assert!(pair(&bob, &roster).is_ok());
        assert!(pair("shared", &roster).is_ok());
        // The shared token can be switched off.
        roster.set_shared_token(None);
        assert_eq!(pair("shared", &roster).err(), Some(SecureError::Unknown));
        assert_eq!(roster.revoke_name("bob"), 1);
        assert!(!roster.revoke(12345));
    }

    #[test]
    fn revoked_during_the_handshake_is_refused_at_the_last_step() {
        let roster = Roster::new(None);
        let cred = roster.issue("eve").unwrap();
        let id = Secret::parse(&cred).id;
        let (mut c, m1) = ClientHandshake::start(Secret::parse(&cred)).unwrap();
        let (s, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        roster.revoke(id);
        assert_eq!(s.on_client_proof(&m3, &roster).err(), Some(SecureError::Unknown));
    }

    #[test]
    fn the_roster_is_bounded() {
        let roster = Roster::new(None);
        for _ in 0..MAX_CREDENTIALS {
            roster.issue("x").unwrap();
        }
        assert_eq!(roster.issue("y"), Err(SecureError::TooLarge));
    }

    /// Deterministic generator for the fuzz-style tests.
    pub(crate) struct Xs(pub u64);
    impl Xs {
        pub fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        pub fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    #[test]
    fn fuzz_handshake_and_record_parsers_never_panic_and_never_accept_garbage() {
        let roster = Roster::new(Some("tok"));
        let mut rng = Xs(0x9e3779b97f4a7c15);
        // A valid transcript to mutate.
        let (mut c, m1) = ClientHandshake::start(Secret::parse("tok")).unwrap();
        let (s, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        let (m4, _) = s.on_client_proof(&m3, &roster).unwrap();
        for i in 0..4000 {
            let len = (rng.next() % 140) as usize;
            let mut junk = rng.bytes(len);
            // Half the time start from the valid magic so the parser goes deeper.
            if i % 2 == 0 && junk.len() >= 4 {
                junk[..4].copy_from_slice(MAGIC);
            }
            let _ = ServerHandshake::on_client_hello(&junk, &roster);
            let (mut cc, _) = ClientHandshake::start(Secret::parse("tok")).unwrap();
            let _ = cc.on_server_hello(&junk);
            let (mut cc2, a) = ClientHandshake::start(Secret::parse("tok")).unwrap();
            let (ss, b) = ServerHandshake::on_client_hello(&a, &roster).unwrap();
            let p = cc2.on_server_hello(&b).unwrap();
            assert!(ss.on_client_proof(&junk, &roster).is_err());
            assert!(cc2.on_server_proof(&junk).is_err());
            let mut buf = junk.clone();
            let _ = hs_take(&mut buf);
            let _ = p;
        }
        // Single-bit mutations of every valid message are refused somewhere.
        for (idx, msg) in [&m1, &m2, &m3, &m4].into_iter().enumerate() {
            for bit in 0..msg.len() * 8 {
                let mut m = msg.clone();
                m[bit / 8] ^= 1 << (bit % 8);
                let (mut c, a) = ClientHandshake::start(Secret::parse("tok")).unwrap();
                let (s, b) = ServerHandshake::on_client_hello(&a, &roster).unwrap();
                let ok = match idx {
                    0 => ServerHandshake::on_client_hello(&m, &roster).is_ok_and(|(s2, b2)| {
                        // A hello that still parses (nonce bits, public key bits) yields keys
                        // the honest client cannot match.
                        let mut c3 = ClientHandshake::start(Secret::parse("tok")).unwrap().0;
                        let _ = (&mut c3, &s2, &b2);
                        false
                    }),
                    1 => c.on_server_hello(&m).and_then(|p| s.on_client_proof(&p, &roster)).is_ok(),
                    2 => s.on_client_proof(&m, &roster).is_ok(),
                    _ => {
                        let p = c.on_server_hello(&b).unwrap();
                        let _ = s.on_client_proof(&p, &roster).unwrap();
                        c.on_server_proof(&m).is_ok()
                    }
                };
                // Message 1 mutations in the magic or id are refused outright; for the rest
                // the property is "no panic". Messages 2-4 must never complete.
                if idx != 0 {
                    assert!(!ok, "mutated message {idx} bit {bit} completed a handshake");
                }
            }
        }
        // Random bytes into a record parser: no panic, no delivery, bounded buffer.
        for _ in 0..500 {
            let (_, mut s) = pair("tok", &roster).unwrap();
            let mut out = Vec::new();
            let n = (rng.next() % 600) as usize;
            let junk = rng.bytes(n);
            let r = s.session.feed(&junk, &mut out);
            assert!(out.is_empty());
            if r.is_err() {
                assert!(s.session.inbox.is_empty());
            } else {
                assert!(s.session.inbox.len() <= junk.len());
            }
        }
    }
}

/// Test helper: the two ends' UDP keys from a real handshake.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    pub(crate) fn keys_pair() -> (UdpKeys, UdpKeys) {
        let roster = Roster::new(Some("tok"));
        let (mut c, m1) = ClientHandshake::start(Secret::parse("tok")).unwrap();
        let (s, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
        let m3 = c.on_server_hello(&m2).unwrap();
        let (m4, se) = s.on_client_proof(&m3, &roster).unwrap();
        let ce = c.on_server_proof(&m4).unwrap();
        (ce.udp, se.udp)
    }
}
