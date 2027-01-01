//! Where a host keeps what builders made: bytes by name, holding the latest
//! output under each name so that its size stays that of one run.

use crate::ResultStore;

/// Bytes by name, supplied by the host: the engine's file system, a
/// directory ([`DirStore`]), memory in a test.
pub trait ByteStore: Send + Sync {
    /// The bytes stored under `name`, if any.
    fn read(&self, name: &str) -> Option<Vec<u8>>;
    /// Stores `bytes` under `name`, replacing what was there.
    fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<()>;
}

/// Marks a stored output; what follows is its key and then the output.
const MAGIC: &[u8; 8] = b"NBLAOUT1";

/// One name of a [`ByteStore`] as a [`ResultStore`]: it holds one output, so
/// a new input replaces the old output instead of adding to it. An entry made
/// of another input, builder or version reads as absent.
pub struct NamedOutput<'a> {
    store: &'a dyn ByteStore,
    name: String,
}

impl<'a> NamedOutput<'a> {
    pub fn new(store: &'a dyn ByteStore, name: impl Into<String>) -> Self {
        Self {
            store,
            name: name.into(),
        }
    }
}

impl ResultStore for NamedOutput<'_> {
    fn read(&self, key: &str) -> Option<Vec<u8>> {
        let mut bytes = self.store.read(&self.name)?;
        let head = MAGIC.len() + key.len();
        let fresh = bytes.len() >= head
            && bytes[..MAGIC.len()] == MAGIC[..]
            && &bytes[MAGIC.len()..head] == key.as_bytes();
        fresh.then(|| bytes.split_off(head))
    }

    fn write(&self, key: &str, output: &[u8]) -> std::io::Result<()> {
        let bytes = [&MAGIC[..], key.as_bytes(), output].concat();
        self.store.write(&self.name, &bytes)
    }
}

/// A [`ByteStore`] in a directory, through the engine's file system: one
/// `{name}.bin` file a name.
#[cfg(feature = "disk")]
pub struct DirStore(std::path::PathBuf);

#[cfg(feature = "disk")]
impl DirStore {
    pub fn new(dir: impl Into<std::path::PathBuf>) -> Self {
        Self(dir.into())
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.0.join(format!("{name}.bin"))
    }
}

#[cfg(feature = "disk")]
impl ByteStore for DirStore {
    fn read(&self, name: &str) -> Option<Vec<u8>> {
        engine_fs::virtual_fs::read_file(&self.path(name)).ok()
    }

    fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        engine_fs::virtual_fs::create_dir_all(&self.0)
            .and_then(|()| engine_fs::virtual_fs::save_file(&self.path(name), bytes))
            .map_err(std::io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use parking_lot::Mutex;

    use super::*;

    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, Vec<u8>>>);

    impl ByteStore for Memory {
        fn read(&self, name: &str) -> Option<Vec<u8>> {
            self.0.lock().get(name).cloned()
        }

        fn write(&self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
            self.0.lock().insert(name.to_owned(), bytes.to_vec());
            Ok(())
        }
    }

    #[test]
    fn a_name_holds_the_output_of_its_latest_key_only() {
        let memory = Memory::default();
        let output = NamedOutput::new(&memory, "hall_lightmap");
        assert_eq!(output.read("aa"), None);
        output.write("aa", b"first").unwrap();
        assert_eq!(output.read("aa"), Some(b"first".to_vec()));
        assert_eq!(output.read("bb"), None);
        output.write("bb", b"second").unwrap();
        assert_eq!(output.read("aa"), None);
        assert_eq!(memory.0.lock().len(), 1);
    }
}
