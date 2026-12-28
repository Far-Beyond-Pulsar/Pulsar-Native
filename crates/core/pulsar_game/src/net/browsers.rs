//! Players in a browser: which certificate the server shows them.
//!
//! They join at the port of everyone else (`pulsar_net::game`) once a
//! [`Certificate`] is given. A browser takes one that an authority signed for
//! the server's name. One made here needs neither name nor authority; the page
//! then has to know its hash, which changes when the server starts and every
//! few days.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pulsar_net::game::{Host, Identity, IdentityError};

use super::gateway::Gateway;
use super::orders::Order;
use super::Side;
use crate::clock::Instant;
use crate::tick::TickLoop;

/// How often files are read again: authorities sign for some weeks, and their
/// tools write the next certificate long before.
const READ_EVERY: Duration = Duration::from_secs(3600);
/// How often one is made here, which holds for twelve days. Pages that know the
/// hash of the last one cannot join any more.
const MADE_EVERY: Duration = Duration::from_secs(10 * 24 * 3600);

/// What a browser knows the server by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Certificate {
    /// One nobody vouches for, made now and again before it ends.
    MadeHere,
    /// These PEM files, read again every hour: the certificate with those that
    /// vouch for it after it, and its key.
    Files { certificate: PathBuf, key: PathBuf },
}

/// Why browsers cannot join.
#[derive(Debug, thiserror::Error)]
pub enum AdmitBrowsersError {
    #[error("{}: {error}", file.display())]
    Unreadable { file: PathBuf, error: String },
    #[error(transparent)]
    Identity(#[from] IdentityError),
    /// Only a server that players join takes them.
    #[error("players do not join this game")]
    NoPlayers,
}

/// A certificate, and when it is due again.
pub(super) struct Shown {
    of: Certificate,
    /// What the files said.
    read: [Vec<u8>; 2],
    due: Instant,
}

fn read(file: &Path) -> Result<Vec<u8>, AdmitBrowsersError> {
    engine_fs::virtual_fs::read_file(file).map_err(|error| AdmitBrowsersError::Unreadable {
        file: file.to_owned(),
        error: format!("{error:#}"),
    })
}

impl Shown {
    pub fn new(of: Certificate) -> Result<(Self, Identity), AdmitBrowsersError> {
        let mut shown = Self {
            of,
            read: Default::default(),
            due: Instant::now(),
        };
        let identity = shown.load()?.ok_or(IdentityError::Empty)?;
        Ok((shown, identity))
    }

    /// The next one, if there is another than the last.
    fn load(&mut self) -> Result<Option<Identity>, AdmitBrowsersError> {
        let Certificate::Files { certificate, key } = &self.of else {
            self.due = Instant::now() + MADE_EVERY;
            return Ok(Some(Identity::made_here()?));
        };
        self.due = Instant::now() + READ_EVERY;
        let files = [read(certificate)?, read(key)?];
        if files == self.read {
            return Ok(None);
        }
        let identity = Identity::from_pem(&files[0], &files[1])?;
        self.read = files;
        Ok(Some(identity))
    }

    /// Show the next certificate when it is time.
    pub fn renew(&mut self, host: &mut Host, now_us: u64) {
        if let Some(identity) = self.next() {
            self.show(&identity, host, now_us);
        }
    }

    /// What to show from now on, if that is due and is another. One that
    /// cannot be used changes nothing.
    fn next(&mut self) -> Option<Identity> {
        if Instant::now() < self.due {
            return None;
        }
        let next = self.load();
        next.unwrap_or_else(|error| {
            tracing::error!("Browsers are shown the last certificate: {error}");
            None
        })
    }

    /// Take browsers with this one, and write down what a page needs to know.
    pub fn show(&self, identity: &Identity, host: &mut Host, now_us: u64) {
        host.admit_browsers(identity, now_us);
        match self.of {
            Certificate::MadeHere => tracing::info!(
                hash = identity.hash(),
                "Browsers join at <host>:<port>#<hash>"
            ),
            Certificate::Files { .. } => tracing::info!("Browsers join at <name>:<port>"),
        }
    }
}

/// What to tell the network thread, and the hash of the certificate.
fn order(certificate: Certificate) -> Result<(Order, String), AdmitBrowsersError> {
    let (shown, identity) = Shown::new(certificate)?;
    let hash = identity.hash();
    Ok((Order::Browsers(Box::new((shown, identity))), hash))
}

impl TickLoop {
    /// Take players in a browser too, once this game hosts or serves. Returns
    /// the hash of the certificate, which a page needs of one
    /// [made here](Certificate::MadeHere).
    pub fn admit_browsers(
        &mut self,
        certificate: Certificate,
    ) -> Result<String, AdmitBrowsersError> {
        let orders = match self.net.as_ref().map(|net| &net.side) {
            Some(Side::Server { server, .. }) if !server.zone => server.orders.as_ref(),
            _ => None,
        };
        let orders = orders.ok_or(AdmitBrowsersError::NoPlayers)?;
        let (order, hash) = order(certificate)?;
        // The thread ends only with the server, or by a panic it reports.
        let _ = orders.send(order);
        Ok(hash)
    }
}

impl Gateway {
    /// [`TickLoop::admit_browsers`], for the players of this gateway.
    pub fn admit_browsers(&self, certificate: Certificate) -> Result<String, AdmitBrowsersError> {
        let (order, hash) = order(certificate)?;
        self.tell(order);
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renewed_file_is_shown_and_a_broken_one_is_not() {
        let dir = tempfile::tempdir().expect("a folder");
        let [certificate, key] = ["cert.pem", "key.pem"].map(|name| dir.path().join(name));
        let of = Certificate::Files {
            certificate: certificate.clone(),
            key: key.clone(),
        };
        assert!(Shown::new(of.clone()).is_err(), "there are none");
        let write = |file: &Path, pem: String| std::fs::write(file, pem).expect("writes");
        let [one, two] = ["one", "two"].map(|name| {
            let params = rcgen::CertificateParams::new([name.to_owned()]).expect("a name");
            let (certificate, key) = pulsar_net::game::self_signed(params).expect("a certificate");
            let pem = |tag, der: &[u8]| pem::encode(&pem::Pem::new(tag, der));
            (
                pem("CERTIFICATE", &certificate),
                pem("PRIVATE KEY", key.secret_pkcs8_der()),
            )
        });
        write(&certificate, one.0.clone());
        write(&key, one.1.clone());
        let (mut shown, first) = Shown::new(of).expect("they are read");
        assert!(shown.next().is_none(), "it is not due");
        let mut renew = || {
            shown.due = Instant::now();
            shown.next().map(|identity| identity.hash())
        };
        assert_eq!(renew(), None, "it is the same");
        // The certificate is there and its key not yet.
        write(&certificate, two.0.clone());
        assert_eq!(renew(), None);
        write(&key, two.1.clone());
        let second = renew().expect("another");
        assert_ne!(second, first.hash());
    }
}
