//! A tile is read by the loader thread, never by the thread that advances the tiling, and what is
//! read ahead is bounded however many tiles are asked for.

use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use helio_component::cooked_texture::{CookFormat, TextureUse, cook_as};
use helio_component::texture_tiles::{LevelReader, MemorySource, TileDevice, TileSource, TiledKey};
use pulsar_scenedb::AssetId;
use pulsar_scenedb::gpu::{TextureStore, UploadBudget};
use pulsar_settings::project::StreamingPolicy;

/// A source that holds every read until it is opened, and notes who read.
struct Gated {
    inner: MemorySource,
    open: Mutex<bool>,
    opened: Condvar,
    readers: Mutex<Vec<ThreadId>>,
}

impl Gated {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

impl LevelReader for Gated {
    fn read_ranges(&self, level: u32, ranges: &[(u64, usize)]) -> Result<Vec<Vec<u8>>, String> {
        self.readers
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        // A read on the test's own thread could never be opened: fail rather than hang.
        let mut open = self.open.lock().unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while !*open {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("the gate was never opened".into());
            }
            open = self.opened.wait_timeout(open, left).unwrap().0;
        }
        drop(open);
        self.inner.reader().read_ranges(level, ranges)
    }
}

impl TileSource for Gated {
    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }
    fn format(&self) -> CookFormat {
        self.inner.format()
    }
    fn srgb(&self) -> bool {
        self.inner.srgb()
    }
    fn reader(&self) -> &dyn LevelReader {
        self
    }
}

fn device() -> Option<(Arc<wgpu::Device>, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let features = adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .ok()?;
    Some((Arc::new(device), queue))
}

#[test]
fn tiles_are_read_off_the_advancing_thread_and_the_read_ahead_is_bounded() {
    let Some((device, queue)) = device() else {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter"
        );
        return;
    };
    let format = helio_component::texture_tiles::pool_format(device.features());
    let size = 2048u32;
    let rgba: Vec<u8> = (0..size * size)
        .flat_map(|i| [(i % 251) as u8, (i / 2048) as u8, 7, 255])
        .collect();
    let cooked = Arc::new(cook_as(&rgba, size, size, format, TextureUse::Data).unwrap());
    let source = Arc::new(Gated {
        inner: MemorySource::new(cooked),
        open: Mutex::new(false),
        opened: Condvar::new(),
        readers: Mutex::default(),
    });
    let policy = StreamingPolicy {
        tiled_pool_mb: 64,
        tiled_hold_ms: 0,
        ..StreamingPolicy::default()
    };
    let mut tiles = TileDevice::new(device, &policy).unwrap();
    let store = Arc::new(RwLock::new(TextureStore::with_reserved_slots(16, 1)));
    let key = TiledKey {
        asset: AssetId::of("texture", "tile-loader"),
        variant: 0,
    };
    let (_, id) = tiles.register(&store, key, 1, source.clone(), 1).unwrap();
    let layout = tiles.layout(id).unwrap().clone();
    let all: Vec<(u32, u32)> = (0..layout.own_levels)
        .flat_map(|level| {
            let (x, y) = layout.tiles(level);
            (0..x * y).map(move |tile| (level, tile))
        })
        .collect();
    assert_eq!(tiles.request_tiles(id, &all, 10).wanted, all.len());

    // Returns with every read still held at the gate: nothing was read here.
    let unlimited = UploadBudget {
        bytes: usize::MAX,
        time: None,
    };
    let report = tiles.advance(&queue, unlimited, 11);
    assert_eq!(report.tiles_read, 0);
    let in_flight = tiles.stats().reads_in_flight;
    // The tail, and as many tiles as 4 MiB holds: not the whole texture.
    let page_bytes = tiles.pool().page_bytes() as u64;
    assert_eq!(in_flight, 1 + (4 << 20) / page_bytes);
    assert!((in_flight as usize) < all.len());
    // Another frame reads no further while these are out.
    tiles.advance(&queue, unlimited, 12);
    assert_eq!(tiles.stats().reads_in_flight, in_flight);

    source.open();
    tiles.advance_and_wait(&queue, unlimited, 13);
    let stats = tiles.stats();
    assert_eq!(stats.reads_in_flight, 0);
    assert_eq!(stats.read_failures, 0);
    assert_eq!(
        stats.tiles_read,
        all.len() as u64 + 1,
        "every tile and the tail, once"
    );
    assert!(tiles.is_resident(id, 0, 0));
    let me = std::thread::current().id();
    assert!(
        source
            .readers
            .lock()
            .unwrap()
            .iter()
            .all(|&reader| reader != me)
    );
}

#[test]
fn a_tail_is_waited_for_and_resident_words_are_told() {
    let Some((device, queue)) = device() else {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter"
        );
        return;
    };
    let format = helio_component::texture_tiles::pool_format(device.features());
    let size = 1024u32;
    let rgba = vec![90u8; (size * size * 4) as usize];
    let cooked = Arc::new(cook_as(&rgba, size, size, format, TextureUse::Data).unwrap());
    let policy = StreamingPolicy {
        tiled_pool_mb: 64,
        ..StreamingPolicy::default()
    };
    let mut tiles = TileDevice::new(device, &policy).unwrap();
    assert!(!tiles.tails_pending(), "no texture, nothing to wait for");
    let store = Arc::new(RwLock::new(TextureStore::with_reserved_slots(16, 1)));
    let key = TiledKey {
        asset: AssetId::of("texture", "tile-tail"),
        variant: 0,
    };
    let source = Arc::new(MemorySource::new(cooked));
    tiles.register(&store, key, 1, source, 1).unwrap();
    assert!(tiles.tails_pending());
    let resident = |tiles: &TileDevice| {
        (0..4096)
            .filter(|&word| tiles.is_word_resident(word))
            .count()
    };
    assert_eq!(resident(&tiles), 0);
    let unlimited = UploadBudget {
        bytes: usize::MAX,
        time: None,
    };
    tiles.advance_and_wait(&queue, unlimited, 2);
    assert!(!tiles.tails_pending());
    assert!(resident(&tiles) > 0);
}
