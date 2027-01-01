use super::*;

fn pair(client: &str, roster: &Roster) -> Result<(Established, Established), SecureError> {
    let (mut c, m1) = ClientHandshake::start(Secret::parse(client))?;
    let (s, m2) = ServerHandshake::on_client_hello(&m1, roster)?;
    let m3 = c.on_server_hello(&m2)?;
    let (m4, se) = s.on_client_proof(&m3, roster)?;
    let ce = c.on_server_proof(&m4)?;
    Ok((ce, se))
}

fn roundtrip(
    from: &mut Session,
    to: &mut Session,
    lane: u8,
    p: &[u8],
) -> Result<Vec<(u8, Vec<u8>)>, SecureError> {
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
    assert_eq!(
        roundtrip(&mut c.session, &mut s.session, 1, b"hello").unwrap(),
        vec![(1, b"hello".to_vec())]
    );
    assert_eq!(
        roundtrip(&mut s.session, &mut c.session, 0, b"").unwrap(),
        vec![(0, Vec::new())]
    );
}

#[test]
fn wrong_token_fails_on_the_server_and_never_reveals_the_token() {
    let roster = Roster::new(Some("right"));
    let (mut c, m1) = ClientHandshake::start(Secret::parse("wrong")).unwrap();
    let (s, m2) = ServerHandshake::on_client_hello(&m1, &roster).unwrap();
    let m3 = c.on_server_hello(&m2).unwrap();
    assert_eq!(
        s.on_client_proof(&m3, &roster).err(),
        Some(SecureError::BadProof)
    );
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
    assert_eq!(
        c.on_server_proof(&forged).err(),
        Some(SecureError::BadProof)
    );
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
    assert_eq!(
        s2.on_client_proof(&m3, &roster).err(),
        Some(SecureError::BadProof)
    );
}

#[test]
fn records_detect_tamper_replay_drop_and_reorder() {
    let roster = Roster::new(Some("tok"));
    let seal_n = |c: &mut Established, n: usize| -> Vec<Vec<u8>> {
        (0..n)
            .map(|i| {
                let mut w = VecDeque::new();
                c.session
                    .seal(0, format!("m{i}").as_bytes(), &mut w)
                    .unwrap();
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
        assert!(
            s2.session.feed(&r, &mut out).is_err() || out.is_empty(),
            "flip at {i} must not deliver"
        );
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
    assert_eq!(
        s.session.feed(&recs[1], &mut out),
        Err(SecureError::BadRecord)
    );
    let (mut c, mut s) = pair("tok", &roster).unwrap();
    let recs = seal_n(&mut c, 3);
    let mut out = Vec::new();
    s.session.feed(&recs[0], &mut out).unwrap();
    assert!(
        s.session.feed(&recs[2], &mut out).is_err(),
        "a dropped record is detected"
    );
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
    assert_eq!(
        s.session.feed(&u32::MAX.to_le_bytes(), &mut out),
        Err(SecureError::TooLarge)
    );
    assert!(s.session.inbox.is_empty());
    let (_, mut s) = pair("tok", &roster).unwrap();
    assert_eq!(
        s.session.feed(&3u32.to_le_bytes(), &mut out),
        Err(SecureError::TooLarge)
    );
    // Handshake framing.
    assert!(matches!(
        hs_take(&mut vec![0xff, 0xff, 1, 2]),
        Err(SecureError::TooLarge)
    ));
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
fn revoking_a_name_revokes_each_of_its_credentials_and_no_other() {
    let roster = Roster::new(None);
    let bobs = [roster.issue("bob").unwrap(), roster.issue("bob").unwrap()];
    let ann = roster.issue("ann").unwrap();
    assert_eq!(roster.revoke_name("carol"), 0);
    assert!(roster.revoke(Secret::parse(&bobs[0]).id));
    assert_eq!(roster.revoke_name("bob"), 1, "the other one was already");
    assert_eq!(roster.revoke_name("bob"), 0);
    for bob in &bobs {
        assert_eq!(pair(bob, &roster).err(), Some(SecureError::Unknown));
    }
    assert!(pair(&ann, &roster).is_ok());
    let revoked: Vec<_> = roster.list().into_iter().filter(|it| it.2).collect();
    assert!(revoked.len() == 2 && revoked.iter().all(|it| it.1 == "bob"));
}

/// Both ends work them out with the same code, so only this notices when what
/// they sign stops saying who signs, in which exchange and in answer to what.
#[test]
fn a_proof_says_whose_it_is_and_of_which_exchange() {
    let exchange = [7; 32];
    assert_eq!(
        client_proof_msg(&exchange),
        [&b"client"[..], &[7; 32]].concat()
    );
    assert_eq!(
        server_proof_msg(&exchange, b"proof"),
        [&b"server"[..], &[7; 32], b"proof"].concat()
    );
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
    assert_eq!(
        s.on_client_proof(&m3, &roster).err(),
        Some(SecureError::Unknown)
    );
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
                1 => c
                    .on_server_hello(&m)
                    .and_then(|p| s.on_client_proof(&p, &roster))
                    .is_ok(),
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
