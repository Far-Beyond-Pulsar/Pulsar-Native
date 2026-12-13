//! Per-user secrets backed by Windows Credential Manager, macOS Keychain, or Linux Secret Service.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod backend {
    use anyhow::Context;

    fn entry(service: &str, account: &str) -> anyhow::Result<keyring::Entry> {
        keyring::Entry::new(service, account).context("Could not open the OS credential store")
    }

    pub fn load(service: &str, account: &str) -> anyhow::Result<Option<String>> {
        match entry(service, account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error).context("Could not read from the OS credential store"),
        }
    }

    pub fn store(service: &str, account: &str, secret: &str) -> anyhow::Result<()> {
        entry(service, account)?
            .set_password(secret)
            .context("Could not write to the OS credential store")
    }

    pub fn delete(service: &str, account: &str) -> anyhow::Result<()> {
        match entry(service, account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error).context("Could not delete from the OS credential store"),
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod backend {
    pub fn load(_: &str, _: &str) -> anyhow::Result<Option<String>> {
        anyhow::bail!("The OS credential store is unavailable on this platform")
    }

    pub fn store(_: &str, _: &str, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("The OS credential store is unavailable on this platform")
    }

    pub fn delete(_: &str, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("The OS credential store is unavailable on this platform")
    }
}

pub use backend::{delete, load, store};
