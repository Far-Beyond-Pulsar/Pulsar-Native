//! A tile read from the derived-data cache by byte range is the tile read from the cooked texture in
//! memory, byte for byte, and costs the reads of its block rows, not the file; a cache file that went
//! is made again and the read goes on.
//!
//! Its own test binary: the derived-data cache directory is process-wide.

#![expect(clippy::disallowed_methods)]

use std::sync::{Arc, Mutex};

use helio_component::cooked_texture::{
    COOK_VERSION, CookFormat, CookedLayout, CookedTexture, TextureUse, cook_as,
};
use helio_component::texture_tiles::{
    BlockFormat, DerivedSource, LevelReader, MemorySource, TileSource, micro_page, tile_page,
};
use pulsar_scenedb::gpu::tile_pool::TileLayout;
use pulsar_scenedb::{DerivedRequest, derive_cached, derived_stats, set_derived_cache_dir};

static SERIAL: Mutex<()> = Mutex::new(());

fn cooked(width: u32, height: u32, format: CookFormat) -> CookedTexture {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            rgba.extend([
                (x * 7 + y) as u8,
                (y * 5 + x / 3) as u8,
                ((x ^ y) * 3) as u8,
                255,
            ]);
        }
    }
    cook_as(&rgba, width, height, format, TextureUse::Data).unwrap()
}

#[test]
fn a_ranged_read_of_the_cache_file_gives_the_same_tiles_as_the_texture_in_memory() {
    let _turn = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    for format in [CookFormat::Bc7, CookFormat::Rgba8] {
        let scratch = tempfile::tempdir().unwrap();
        set_derived_cache_dir(Some(scratch.path().join("cache")));
        let source = scratch.path().join("source.bin");
        std::fs::write(&source, b"source").unwrap();
        let texture = Arc::new(cooked(1024, 512, format));
        let request = DerivedRequest {
            kind: "texture",
            source: &source,
            settings: "tile-test",
            version: COOK_VERSION,
        };
        let builds = Mutex::new(0);
        let make = || {
            *builds.lock().unwrap() += 1;
            Ok(texture.to_bytes())
        };
        derive_cached(&request, make).unwrap();
        let ensured = Arc::new(Mutex::new(0usize));
        let (ensure_source, counter, ensure_texture) =
            (source.clone(), ensured.clone(), texture.clone());
        let derived = DerivedSource::open(
            "texture",
            source.clone(),
            "tile-test".to_string(),
            COOK_VERSION,
            Box::new(move || {
                *counter.lock().unwrap() += 1;
                let request = DerivedRequest {
                    kind: "texture",
                    source: &ensure_source,
                    settings: "tile-test",
                    version: COOK_VERSION,
                };
                derive_cached(&request, || Ok(ensure_texture.to_bytes())).map(|_| ())
            }),
        )
        .unwrap();
        assert_eq!(
            derived.layout(),
            &texture.layout(),
            "the header read by range is the texture's own layout"
        );
        assert_eq!(derived.size(), (1024, 512));
        assert_eq!(*ensured.lock().unwrap(), 0, "the file was there");

        let memory = MemorySource::new(texture.clone());
        let block = BlockFormat::of(format).unwrap();
        let layout = TileLayout::new(1024, 512).unwrap();
        let bytes_before = derived_stats().bytes_read;
        let from_file = tile_page(derived.reader(), block, &layout, 0, 3, 1).unwrap();
        let read_by_the_tile = derived_stats().bytes_read - bytes_before;
        assert_eq!(
            from_file,
            tile_page(memory.reader(), block, &layout, 0, 3, 1).unwrap()
        );
        assert_eq!(
            micro_page(derived.reader(), block, &layout).unwrap(),
            micro_page(memory.reader(), block, &layout).unwrap()
        );
        let whole_file = texture.to_bytes().len() as u64;
        eprintln!("{format:?}: a tile read {read_by_the_tile} bytes of a {whole_file} byte file");
        assert!(
            read_by_the_tile <= block.page_bytes() as u64,
            "a tile reads its page's blocks and nothing else: {read_by_the_tile}"
        );
        assert!(read_by_the_tile * 8 < whole_file);

        // The file goes (a prune): the next read cooks it again and reads on.
        for entry in std::fs::read_dir(scratch.path().join("cache").join("texture"))
            .unwrap()
            .flatten()
        {
            std::fs::remove_file(entry.path()).unwrap();
        }
        let again = tile_page(derived.reader(), block, &layout, 0, 0, 0).unwrap();
        assert_eq!(
            again,
            tile_page(memory.reader(), block, &layout, 0, 0, 0).unwrap()
        );
        assert_eq!(*ensured.lock().unwrap(), 1, "the file was made again once");
    }
    set_derived_cache_dir(None);
}

#[test]
fn a_header_that_is_not_a_cooked_texture_is_an_error_not_a_tile() {
    assert!(CookedLayout::parse(b"not a cooked texture at all, really").is_err());
    assert!(CookedLayout::parse_size(&[0u8; 24]).is_err());
    let texture = cooked(64, 64, CookFormat::Bc7);
    let bytes = texture.to_bytes();
    let (width, height) = CookedLayout::parse_size(&bytes[..CookedLayout::FIXED_LEN]).unwrap();
    assert_eq!((width, height), (64, 64));
    let header = &bytes[..CookedLayout::header_len(width, height)];
    assert_eq!(CookedLayout::parse(header).unwrap(), texture.layout());
    assert_eq!(texture.layout().total_len(), bytes.len() as u64);
    assert!(
        CookedLayout::parse(&header[..header.len() - 3]).is_err(),
        "truncated"
    );
}
