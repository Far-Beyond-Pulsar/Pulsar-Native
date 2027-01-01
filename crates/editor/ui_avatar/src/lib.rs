//! Profile pictures: one HTTP client, and one cache of decoded pictures shared
//! by every window.

use gpui::RenderImage;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// Decoded pixels the cache keeps.
const CACHE_BYTES: usize = 8 * 1024 * 1024;

static CLIENT: LazyLock<Result<reqwest::blocking::Client, String>> = LazyLock::new(|| {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("Pulsar-Native/1.0")
        .build()
        .map_err(|error| error.to_string())
});

static CACHE: Mutex<Cache<Arc<RenderImage>>> = Mutex::new(Cache::new());

/// Entries by address, the least recently used first.
struct Cache<T> {
    entries: VecDeque<(String, T, usize)>,
    bytes: usize,
}

impl<T: Clone> Cache<T> {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
        }
    }

    fn get(&mut self, url: &str) -> Option<T> {
        let index = self.entries.iter().position(|(key, ..)| key == url)?;
        let entry = self.entries.remove(index)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }

    /// Keep `value`, dropping the least recently used until all fit in `limit`.
    fn insert(&mut self, url: &str, value: T, bytes: usize, limit: usize) {
        if let Some(index) = self.entries.iter().position(|(key, ..)| key == url) {
            self.bytes -= self.entries.remove(index).map_or(0, |entry| entry.2);
        }
        if bytes > limit {
            return;
        }
        while self.bytes + bytes > limit {
            let Some(oldest) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= oldest.2;
        }
        self.bytes += bytes;
        self.entries.push_back((url.to_owned(), value, bytes));
    }
}

/// The picture at `url`, decoded. Downloads it unless the cache has it, so call
/// this away from the UI thread.
pub fn fetch(url: &str) -> anyhow::Result<Arc<RenderImage>> {
    if let Some(image) = CACHE.lock().get(url) {
        return Ok(image);
    }
    let client = CLIENT
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let bytes = client.get(url).send()?.error_for_status()?.bytes()?;
    let rgba = image::load_from_memory(&bytes)?.into_rgba8();
    let size = rgba.as_raw().len();
    let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        rgba
    )]));
    CACHE.lock().insert(url, image.clone(), size, CACHE_BYTES);
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::Cache;

    #[test]
    fn the_least_recently_used_picture_makes_room() {
        let mut cache = Cache::new();
        cache.insert("a", 1, 4, 10);
        cache.insert("b", 2, 4, 10);
        assert_eq!(cache.get("a"), Some(1));
        cache.insert("c", 3, 4, 10);
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.get("a"), Some(1));
        assert_eq!(cache.get("c"), Some(3));
        cache.insert("huge", 4, 11, 10);
        assert_eq!(cache.get("huge"), None);
        assert_eq!(cache.bytes, 8);
    }
}
