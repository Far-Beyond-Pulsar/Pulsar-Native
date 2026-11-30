//! The measures, each with one implementation: an image against a stored
//! reference, an image against a path tracer's, a burst's temporal measures,
//! and numbers from a run's log.

use crate::frames::{linear_to_srgb, luminance, Frame, Linear};
use crate::Result;

/// The side of a tile `tile_max` takes, in reduced pixels.
pub const TILE: u32 = 16;

/// An image against its reference, both reduced alike: the mean absolute
/// difference of the sRGB-encoded values (`mad`), the mean luminance's
/// ratio in linear light (`lum_ratio`), and the largest of the tiles'
/// mean absolute differences (`tile_max`: a fault a few tiles across, which
/// a whole-image mean dilutes).
pub fn image(current: &Linear, reference: &Linear) -> Result<Vec<(&'static str, f64)>> {
    if current.width != reference.width || current.height != reference.height {
        return Err(format!(
            "the image is {}x{}, its reference {}x{}",
            current.width, current.height, reference.width, reference.height
        )
        .into());
    }
    let (w, h) = (current.width, current.height);
    let tiles_x = w.div_ceil(TILE);
    let tiles_y = h.div_ceil(TILE);
    let mut tiles = vec![(0.0f64, 0u32); (tiles_x * tiles_y) as usize];
    let (mut sum, mut lum_a, mut lum_b) = (0.0f64, 0.0f64, 0.0f64);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let (a, b) = (current.rgb[i], reference.rgb[i]);
            let d = (0..3)
                .map(|c| f64::from((linear_to_srgb(a[c]) - linear_to_srgb(b[c])).abs()))
                .sum::<f64>()
                / 3.0;
            sum += d;
            lum_a += f64::from(luminance(a));
            lum_b += f64::from(luminance(b));
            let tile = &mut tiles[((y / TILE) * tiles_x + x / TILE) as usize];
            tile.0 += d;
            tile.1 += 1;
        }
    }
    let n = f64::from(w * h).max(1.0);
    let tile_max = tiles
        .iter()
        .filter(|t| t.1 > 0)
        .map(|t| t.0 / f64::from(t.1))
        .fold(0.0, f64::max);
    Ok(vec![
        ("mad", sum / n),
        ("lum_ratio", lum_a / lum_b.max(1e-12)),
        ("tile_max", tile_max),
    ])
}

/// An image against a path tracer's of the same view, both reduced alike
/// (the box is the blur): over the reference's lit pixels (mean linear
/// channel over 1e-3), the ratio of the means (`ratio`) and the mean
/// relative error (`mre`).
pub fn path_traced(current: &Linear, reference: &Linear) -> Result<Vec<(&'static str, f64)>> {
    path_traced_in(current, reference, None)
}

/// [`path_traced`] over the pixels `inside` holds (a region's mask, one
/// flag a reduced pixel), or over every pixel.
pub fn path_traced_in(
    current: &Linear,
    reference: &Linear,
    inside: Option<&[bool]>,
) -> Result<Vec<(&'static str, f64)>> {
    if current.width != reference.width || current.height != reference.height {
        return Err("the image and the path-traced reference differ in size".into());
    }
    if inside.is_some_and(|m| m.len() != reference.rgb.len()) {
        return Err("a region's mask and the path-traced reference differ in size".into());
    }
    let value = |c: [f32; 3]| f64::from(c[0] + c[1] + c[2]) / 3.0;
    let (mut a, mut b, mut rel, mut n) = (0.0f64, 0.0f64, 0.0f64, 0u64);
    for (i, (x, r)) in current.rgb.iter().zip(&reference.rgb).enumerate() {
        if inside.is_some_and(|m| !m[i]) {
            continue;
        }
        let (x, r) = (value(*x), value(*r));
        if r > 1e-3 {
            a += x;
            b += r;
            rel += (x - r).abs() / r;
            n += 1;
        }
    }
    if n == 0 {
        return Err("the path-traced reference has no lit pixels there".into());
    }
    Ok(vec![("ratio", a / b), ("mre", rel / n as f64)])
}

/// A region's mask from its mask image: the pixels whose `channel` (the
/// largest, or one channel's excess over the other two: `Region`) is above
/// `above` in linear light (or, `outside`, the others).
pub fn region_mask(
    mask: &Linear,
    channel: Option<&str>,
    above: f32,
    outside: bool,
) -> Result<Vec<bool>> {
    let measure = |c: &[f32; 3]| -> Result<f32> {
        let excess = |k: usize| c[k] - c[(k + 1) % 3].max(c[(k + 2) % 3]);
        Ok(match channel.unwrap_or("max") {
            "max" => c[0].max(c[1]).max(c[2]),
            "r" => excess(0),
            "g" => excess(1),
            "b" => excess(2),
            other => {
                return Err(format!("a region's channel is max, r, g or b, not {other}").into())
            }
        })
    };
    mask.rgb
        .iter()
        .map(|c| Ok((measure(c)? > above) != outside))
        .collect()
}

/// The temporal measures reported, not checked: means of the small,
/// quantized changes a still burst has left, whose spread between runs of one
/// build under a loaded machine (5-8% on voxel_flight's holds) is wider than
/// three quiet runs measure. The speckles and the events are checked.
pub const TEMPORAL_REPORTED: &[&str] = &[
    "temporal_sd",
    "temporal_sd_p99",
    "mean_dl",
    "changing_share",
];

/// A burst's temporal measures, on the sRGB-encoded luminance of
/// consecutive frames (the definitions voxel_craft's flicker work settled):
///
/// - `speckle_px`: pixels brighter by over 40/255 than both the frames before
///   and after, in 8-connected clusters of 4 or more (a leaf cell or two lit
///   for a frame; lone pixels are edges aliasing), a frame;
/// - `temporal_sd`: each pixel's standard deviation over the burst, its mean
///   (and `temporal_sd_p99`);
/// - `mean_dl`: the mean absolute luminance change a frame, and
///   `changing_share`: the share of pixels changing by over 2% a frame;
/// - `events`: frames where over 5% of the image changed at once (an event,
///   such as NVIDIA's lost G-buffer writes, not flicker: the run is retaken).
pub fn temporal(frames: &[Frame]) -> Result<Vec<(&'static str, f64)>> {
    if frames.len() < 3 {
        return Err("a burst needs 3 frames or more".into());
    }
    let lum: Vec<Vec<f32>> = frames
        .iter()
        .map(|f| {
            f.rgb
                .iter()
                .map(|p| {
                    0.2126 * f32::from(p[0]) / 255.0
                        + 0.7152 * f32::from(p[1]) / 255.0
                        + 0.0722 * f32::from(p[2]) / 255.0
                })
                .collect()
        })
        .collect();
    let (w, h) = (frames[0].width as usize, frames[0].height as usize);
    let pixels = (w * h) as f64;
    let (mut mean_dl, mut changing, mut events) = (0.0f64, 0.0f64, 0u32);
    for pair in lum.windows(2) {
        let (mut sum, mut big) = (0.0f64, 0u64);
        for (a, b) in pair[0].iter().zip(&pair[1]) {
            let d = (b - a).abs();
            sum += f64::from(d);
            big += u64::from(d > 0.02);
        }
        mean_dl += sum / pixels;
        changing += big as f64 / pixels;
        events += u32::from(big as f64 / pixels > 0.05);
    }
    let pairs = (lum.len() - 1) as f64;
    let mut sd: Vec<f32> = (0..w * h)
        .map(|i| {
            let n = lum.len() as f32;
            let m = lum.iter().map(|l| l[i]).sum::<f32>() / n;
            (lum.iter().map(|l| (l[i] - m) * (l[i] - m)).sum::<f32>() / n).sqrt()
        })
        .collect();
    let sd_mean = sd.iter().map(|v| f64::from(*v)).sum::<f64>() / pixels;
    sd.sort_by(f32::total_cmp);
    let sd_p99 = f64::from(percentile(&sd, 0.99));
    let mut speckles = 0.0f64;
    for k in 1..lum.len() - 1 {
        let pops: Vec<bool> = (0..w * h)
            .map(|i| (lum[k][i] - lum[k - 1][i].max(lum[k + 1][i])) * 255.0 > 40.0)
            .collect();
        speckles += clustered(&pops, w, h, 4) as f64;
    }
    speckles /= (lum.len() - 2) as f64;
    Ok(vec![
        ("speckle_px", speckles),
        ("temporal_sd", sd_mean),
        ("temporal_sd_p99", sd_p99),
        ("mean_dl", mean_dl / pairs),
        ("changing_share", changing / pairs),
        ("events", f64::from(events)),
    ])
}

/// numpy's default percentile (linear between the closest ranks) of sorted
/// values.
fn percentile(sorted: &[f32], q: f64) -> f32 {
    let rank = q * (sorted.len() - 1) as f64;
    let (lo, hi) = (rank.floor() as usize, rank.ceil() as usize);
    let t = (rank - lo as f64) as f32;
    sorted[lo] + (sorted[hi] - sorted[lo]) * t
}

/// The set pixels in 8-connected clusters of at least `min` pixels.
fn clustered(set: &[bool], w: usize, h: usize, min: usize) -> usize {
    let mut seen = vec![false; set.len()];
    let mut total = 0;
    let mut stack = Vec::new();
    for start in 0..set.len() {
        if !set[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut size = 0;
        while let Some(i) = stack.pop() {
            size += 1;
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for dy in -1..=1i64 {
                for dx in -1..=1i64 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if set[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        if size >= min {
            total += size;
        }
    }
    total
}

/// The number right after `prefix` (spaces between) on the last line of
/// `log` where one follows it.
pub fn log_number(log: &str, prefix: &str) -> Option<f64> {
    log.lines().rev().find_map(|line| {
        line.match_indices(prefix).find_map(|(at, _)| {
            let rest = line[at + prefix.len()..].trim_start();
            let number: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E'))
                .collect();
            number.parse().ok()
        })
    })
}

/// [`log_number`] of `prefix`, over the sum of those of `over` when given
/// (a share: the pixels' hits a cell lit, of all their hits).
pub fn log_value(log: &str, prefix: &str, over: &[String]) -> Option<f64> {
    let value = log_number(log, prefix)?;
    if over.is_empty() {
        return Some(value);
    }
    let total: f64 = over.iter().filter_map(|p| log_number(log, p)).sum();
    (total > 0.0).then(|| value / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, lit: &[(usize, u8)]) -> Frame {
        let mut rgb = vec![[10u8; 3]; (w * h) as usize];
        for &(i, v) in lit {
            rgb[i] = [v; 3];
        }
        Frame {
            width: w,
            height: h,
            rgb,
        }
    }

    #[test]
    fn a_cluster_of_four_bright_pixels_for_one_frame_is_a_speckle() {
        let block = [(0, 200), (1, 200), (8, 200), (9, 200)];
        let lone = [(30, 200)];
        let frames = vec![
            frame(8, 8, &[]),
            frame(8, 8, &[block.as_slice(), lone.as_slice()].concat()),
            frame(8, 8, &[]),
        ];
        let m = temporal(&frames).expect("measures");
        assert_eq!(m[0], ("speckle_px", 4.0));
    }

    #[test]
    fn an_image_against_itself_differs_by_nothing() {
        let image = Linear {
            width: 40,
            height: 20,
            rgb: (0..800).map(|i| [i as f32 / 800.0; 3]).collect(),
        };
        let m = image_values(&image, &image);
        assert_eq!(m, vec![("mad", 0.0), ("lum_ratio", 1.0), ("tile_max", 0.0)]);
    }

    fn image_values(a: &Linear, b: &Linear) -> Vec<(&'static str, f64)> {
        image(a, b).expect("same size")
    }

    #[test]
    fn a_region_measures_only_its_pixels() {
        let image = |v: [f32; 4]| Linear {
            width: 2,
            height: 2,
            rgb: v.iter().map(|x| [*x; 3]).collect(),
        };
        let reference = image([1.0, 1.0, 1.0, 1.0]);
        let current = image([2.0, 2.0, 1.0, 1.0]);
        let mask = region_mask(&image([0.0, 0.0, 0.5, 0.5]), None, 0.1, false).expect("max");
        assert_eq!(mask, vec![false, false, true, true]);
        let inside = path_traced_in(&current, &reference, Some(&mask)).expect("lit");
        assert_eq!(inside, vec![("ratio", 1.0), ("mre", 0.0)]);
        let outside = region_mask(&image([0.0, 0.0, 0.5, 0.5]), None, 0.1, true).expect("max");
        let rest = path_traced_in(&current, &reference, Some(&outside)).expect("lit");
        assert_eq!(rest, vec![("ratio", 2.0), ("mre", 1.0)]);
    }

    #[test]
    fn a_channel_region_takes_its_excess_over_the_others() {
        let mask = Linear {
            width: 3,
            height: 1,
            rgb: vec![[0.1, 0.3, 0.1], [0.3, 0.3, 0.4], [0.0, 0.0, 0.0]],
        };
        let green = region_mask(&mask, Some("g"), 0.05, false).expect("g");
        assert_eq!(green, vec![true, false, false]);
        assert!(region_mask(&mask, Some("alpha"), 0.05, false).is_err());
    }

    #[test]
    fn a_log_number_is_the_last_lines() {
        let log = "[timings] GIGather 2.5 ms (10 frames)\n[timings] GIGather 2.25 ms (20 frames)\n";
        assert_eq!(log_number(log, "[timings] GIGather "), Some(2.25));
        assert_eq!(log_number(log, "[timings] Denoise "), None);
    }
}
