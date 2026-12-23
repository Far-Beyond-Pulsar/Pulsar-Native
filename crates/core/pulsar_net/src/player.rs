//! Who a player is, from one session to the next: a key pair that stays on
//! the player's machine. The server learns its public half and nothing that
//! would let it pass for the player elsewhere: what is signed is one
//! connection's own ([`Host::binding`](crate::game::Host::binding)).
//!
//! There is no account and nobody to ask. Whoever has the file is the player;
//! who loses it is a new one.

use ring::digest::{digest, SHA256};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};

use crate::secure::SecureError;

const LABEL: &[u8] = b"pulsar-player/v1 ";
const PUBLIC: usize = 32;
/// Bytes of a proof: the public key and the signature.
pub const PROOF: usize = PUBLIC + 64;

/// A player's key pair.
pub struct PlayerKey {
    pair: Ed25519KeyPair,
}

impl PlayerKey {
    /// A new player, and the bytes to keep: [`PlayerKey::read`] takes them.
    pub fn new() -> Result<(Self, Vec<u8>), SecureError> {
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| SecureError::Entropy)?;
        let bytes = document.as_ref().to_vec();
        Ok((Self::read(&bytes)?, bytes))
    }

    /// The player whose key was kept as `bytes` (PKCS #8).
    pub fn read(bytes: &[u8]) -> Result<Self, SecureError> {
        let pair = Ed25519KeyPair::from_pkcs8(bytes).map_err(|_| SecureError::Malformed)?;
        Ok(Self { pair })
    }

    /// What servers know the player by.
    pub fn identity(&self) -> String {
        identity(self.pair.public_key().as_ref())
    }

    /// Show the server of the connection with this binding who this is.
    pub fn prove(&self, binding: &[u8; 32]) -> [u8; PROOF] {
        let mut proof = [0; PROOF];
        let (public, signature) = proof.split_at_mut(PUBLIC);
        public.copy_from_slice(self.pair.public_key().as_ref());
        signature.copy_from_slice(self.pair.sign(&signed(binding)).as_ref());
        proof
    }
}

fn signed(binding: &[u8; 32]) -> Vec<u8> {
    [LABEL, binding].concat()
}

/// 32 hexadecimal digits.
fn identity(public: &[u8]) -> String {
    let hash = digest(&SHA256, public);
    let digits = hash.as_ref()[..16].iter().map(|byte| format!("{byte:02x}"));
    digits.collect()
}

/// The identity of the player who made `proof` for the connection with this
/// binding; `None` when it is no such proof.
pub fn proven(binding: &[u8; 32], proof: &[u8]) -> Option<String> {
    let (public, signature) = proof.split_at_checked(PUBLIC)?;
    UnparsedPublicKey::new(&ED25519, public)
        .verify(&signed(binding), signature)
        .ok()?;
    Some(identity(public))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_is_the_same_one_next_time_and_on_every_server() {
        let (key, kept) = PlayerKey::new().expect("entropy");
        let again = PlayerKey::read(&kept).expect("it was just written");
        for (key, binding) in [(&key, [1; 32]), (&again, [2; 32])] {
            let proof = key.prove(&binding);
            assert_eq!(proven(&binding, &proof), Some(key.identity()));
        }
        assert_eq!(key.identity(), again.identity());
        assert_eq!(key.identity().len(), 32);
        let (other, _) = PlayerKey::new().expect("entropy");
        assert_ne!(key.identity(), other.identity());
        assert!(PlayerKey::read(&kept[1..]).is_err());
    }

    #[test]
    fn a_proof_is_of_one_connection_and_one_player() {
        let (key, _) = PlayerKey::new().expect("entropy");
        let proof = key.prove(&[1; 32]);
        assert_eq!(proven(&[2; 32], &proof), None, "shown to another server");
        for at in 0..PROOF {
            let mut forged = proof;
            forged[at] ^= 1;
            assert_eq!(proven(&[1; 32], &forged), None, "byte {at}");
        }
        assert_eq!(proven(&[1; 32], &proof[..PROOF - 1]), None);
        assert_eq!(proven(&[1; 32], &[]), None);
    }
}
