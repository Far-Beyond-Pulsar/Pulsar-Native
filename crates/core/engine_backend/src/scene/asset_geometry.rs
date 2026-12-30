//! The geometry of an asset file, for code that needs it without any object
//! showing it: a shape that simulates a file, or walks on it.
//!
//! [`content_triangles`](super::pick::content_triangles) answers for what the
//! objects of a world show; this answers for a file a component names. The
//! kind that owns a file format registers an [`AssetGeometryRegistration`] for
//! its extension, and the readers name no kind.

/// Indexed triangles in the asset's own space.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AssetGeometry {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Reads the geometry of the files with one extension.
///
/// Both functions take the path as a component states it (absolute, or
/// relative to the project), and are called off the UI thread.
pub struct AssetGeometryRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The file extension, without the dot, lower-case.
    pub extension: &'static str,
    /// Which content the file holds now: it changes when the geometry does.
    /// Cheap (it may read the file's header once). `None` when the file is
    /// missing or is not one of this format.
    pub version: fn(path: &str) -> Option<u128>,
    /// The file's geometry. May read the whole file.
    pub read: fn(path: &str) -> Option<AssetGeometry>,
}

impl pulsar_plugins::Contribution for AssetGeometryRegistration {
    const CATEGORY: &'static str = "asset.geometry";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.extension.to_string()
    }
}

pulsar_plugins::registration!(AssetGeometryRegistration);

fn registration(path: &str) -> Option<&'static AssetGeometryRegistration> {
    let (_, extension) = path.rsplit_once('.')?;
    pulsar_plugins::registered::<AssetGeometryRegistration>()
        .find(|registration| registration.extension.eq_ignore_ascii_case(extension))
}

/// Which content the file at `path` holds now; see
/// [`AssetGeometryRegistration::version`].
pub fn asset_geometry_version(path: &str) -> Option<u128> {
    (registration(path)?.version)(path)
}

/// The geometry of the file at `path`. `None` when no enabled plugin reads its
/// format, or it cannot be read.
pub fn asset_geometry(path: &str) -> Option<AssetGeometry> {
    (registration(path)?.read)(path)
}
