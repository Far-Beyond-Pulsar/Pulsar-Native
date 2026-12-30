//! Scratch, never merged: what is solid of the real plants in the projects on a PC.
//! LOOK_IN: folders with `;` between. LOOK_OUT: where the pictures go.
use crate::common::session::session;
use std::path::{Path, PathBuf};

use engine_backend::scene::asset_geometry::asset_geometry;
use installed_plugins::foliage_plugin::foliage_component::solid::PlantShape;

fn meshes(folder: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(all) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in all.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                meshes(&path, depth - 1, out);
            }
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let is_plant = [
            "tree", "rock", "boulder", "stump", "log", "fern", "shrub", "bush", "grass", "pine",
            "fir", "oak", "sapling", "branch",
        ];
        if name.ends_with(".mesh")
            && is_plant.iter().any(|w| name.contains(w))
            && !out.iter().any(|o| o.file_name() == path.file_name())
        {
            out.push(path);
        }
    }
}

#[test]
#[ignore = "reads the projects of a PC"]
fn look_at_real_plants() {
    let _session = session();
    let project = tempfile::tempdir().unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    let mut found = Vec::new();
    for root in std::env::var("LOOK_IN").unwrap().split(';') {
        meshes(Path::new(root), 7, &mut found);
    }
    found.truncate(60);
    let out = PathBuf::from(std::env::var("LOOK_OUT").unwrap());
    for path in found {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let Some(mesh) = asset_geometry(&path.display().to_string()) else {
            println!("{name}: not read");
            continue;
        };
        let started = std::time::Instant::now();
        let shape = PlantShape::of(&mesh.vertices, &mesh.triangles);
        let took = started.elapsed().as_millis();
        let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &mesh.vertices {
            for i in 0..3 {
                low[i] = low[i].min(v[i]);
                high[i] = high[i].max(v[i]);
            }
        }
        let size: Vec<f32> = (0..3).map(|i| high[i] - low[i]).collect();
        let tubes: Vec<String> = shape
            .iter()
            .flat_map(|s| {
                s.tubes.iter().map(|t| {
                    let v = &s.vertices[t.vertices.clone()];
                    let ends = |axis: usize| {
                        v.iter().fold((f32::MAX, f32::MIN), |(a, b), v| {
                            (a.min(v[axis]), b.max(v[axis]))
                        })
                    };
                    let (x, y, z) = (ends(0), ends(1), ends(2));
                    format!(
                        "{:.2}x{:.2}, y {:.2}..{:.2}",
                        x.1 - x.0,
                        z.1 - z.0,
                        y.0,
                        y.1
                    )
                })
            })
            .collect();
        println!(
            "{name}: size {size:.2?}, {} triangles, {took} ms, {} solid triangles, tubes {tubes:?}",
            mesh.triangles.len(),
            shape.as_ref().map_or(0, |s| s.triangles.len())
        );
        // From the front and from the side, a mesh's corners grey and the shape's edges red.
        const SIDE: f32 = 500.0;
        let scale = (SIDE - 20.0) / size[0].max(size[1]).max(size[2]).max(0.01);
        let mut picture =
            image::RgbImage::from_pixel(2 * SIDE as u32, SIDE as u32, image::Rgb([255; 3]));
        for (view, axis) in [0, 2].into_iter().enumerate() {
            let at = |v: [f32; 3]| {
                [
                    10.0 + view as f32 * SIDE + (v[axis] - low[axis]) * scale,
                    SIDE - 10.0 - (v[1] - low[1]) * scale,
                ]
            };
            let mut dot = |p: [f32; 2], colour: [u8; 3]| {
                let (x, y) = (p[0] as u32, p[1] as u32);
                if x < picture.width() && y < picture.height() {
                    picture.put_pixel(x, y, image::Rgb(colour));
                }
            };
            let mut line = |a: [f32; 3], b: [f32; 3], colour| {
                let (a, b) = (at(a), at(b));
                let n = (b[0] - a[0])
                    .abs()
                    .max((b[1] - a[1]).abs())
                    .ceil()
                    .clamp(1.0, 2000.0);
                for i in 0..=n as u32 {
                    let t = i as f32 / n;
                    dot([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], colour);
                }
            };
            for t in mesh
                .triangles
                .iter()
                .step_by((mesh.triangles.len() / 60_000).max(1))
            {
                let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
                line(a, b, [175; 3]);
                line(b, c, [175; 3]);
            }
            for s in &shape {
                for t in &s.triangles {
                    let [a, b, c] = t.map(|i| s.vertices[i as usize].to_array());
                    line(a, b, [220, 30, 30]);
                    line(b, c, [220, 30, 30]);
                }
            }
        }
        picture.save(out.join(format!("{name}.png"))).unwrap();
    }
}
