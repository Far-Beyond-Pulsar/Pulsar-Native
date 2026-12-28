//! The measures, each with one implementation: an image against a stored
//! reference, an image against a path tracer's, a burst's temporal measures,
//! and numbers from a run's log.

use crate::frames::{linear_to_srgb, luminance, Frame, Linear};
use crate::Result;
use std::path::PathBuf;

/// What a measure gives: names and values.
pub type Values = Vec<(&'static str, f64)>;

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

/// How much brighter (or darker) than what it is held against a pixel must
/// be to count as a speckle, in sRGB-encoded luminance.
pub const SPECKLE: f32 = 40.0 / 255.0;
/// The pixels a speckle has at least: lone ones are edges aliasing.
pub const SPECKLE_CLUSTER: usize = 4;

/// How much more than at rest a pixel must stand out from those around it to
/// count as a dot ([`standing_out`]): a few steps past what the resolve's
/// jitter leaves, as a broken edge has the contrast of its surfaces, often
/// less than a speckle's.
const DOT: f32 = 10.0 / 255.0;

/// Rec. 709 luminance of the sRGB-encoded values, 0 to 1.
fn encoded_luminance(frame: &Frame) -> Vec<f32> {
    frame
        .rgb
        .iter()
        .map(|p| {
            0.2126 * f32::from(p[0]) / 255.0
                + 0.7152 * f32::from(p[1]) / 255.0
                + 0.0722 * f32::from(p[2]) / 255.0
        })
        .collect()
}

/// How far a settled view's edge may lie from a moving one's of the same
/// pose, in pixels: the sub-pixel jitter and the resolve's filter.
const EDGE: usize = 2;

/// What moving did to a picture: a frame of a moving camera against the same
/// view at rest (a camera flight's pairs), both at full size.
///
/// - `bright_share`, `dark_share`: the share of pixels brighter than every
///   pixel of the settled picture within [`EDGE`] of them by over
///   [`SPECKLE`], or darker than all, in clusters of [`SPECKLE_CLUSTER`] or
///   more: noise and late light, noise and late shadow. An edge a pixel off
///   is neither;
/// - `dots_ppm`: pixels in a million standing out from the 3 x 3 around them
///   by over [`DOT`] more than any pixel within [`EDGE`] does in the
///   settled picture ([`standing_out`]): an edge or a thin gap broken into
///   dots or steps, which `bright_share` takes for an edge a pixel off;
/// - `grain`: how much a pixel differs from the mean of the 3 x 3 around it,
///   over what it does in the settled picture: above 1 the moving picture is
///   noisier, below 1 blurred;
/// - [`image`]'s `mad`, `lum_ratio` and `tile_max` of the two, reduced.
pub fn moving(moving: &Frame, settled: &Frame) -> Result<Values> {
    if moving.width != settled.width || moving.height != settled.height {
        return Err("a moving picture and its settled one differ in size".into());
    }
    let (w, h) = (moving.width as usize, moving.height as usize);
    let (a, b) = (encoded_luminance(moving), encoded_luminance(settled));
    let lowest = extreme(&b, w, h, EDGE, f32::min);
    let highest = extreme(&b, w, h, EDGE, f32::max);
    let share =
        |set: Vec<bool>| clustered(&set, w, h, SPECKLE_CLUSTER) as f64 / (w * h).max(1) as f64;
    let bright = share(
        a.iter()
            .zip(&highest)
            .map(|(v, m)| v - m > SPECKLE)
            .collect(),
    );
    let dark = share(
        a.iter()
            .zip(&lowest)
            .map(|(v, m)| m - v > SPECKLE)
            .collect(),
    );
    let out = standing_out(&a, w, h);
    let at_rest = extreme(&standing_out(&b, w, h), w, h, EDGE, f32::max);
    let dots = out
        .iter()
        .zip(&at_rest)
        .filter(|(v, m)| *v - *m > DOT)
        .count();
    let mut values = vec![
        ("bright_share", bright),
        ("dark_share", dark),
        ("dots_ppm", 1.0e6 * dots as f64 / (w * h).max(1) as f64),
        ("grain", grain(&a, w, h) / grain(&b, w, h).max(1e-6)),
    ];
    let reduced = |frame: &Frame| -> Result<Linear> {
        let whole = crate::frames::mean(std::slice::from_ref(frame))?;
        Ok(crate::frames::reduce(
            &whole,
            crate::frames::factor_for(whole.width),
        ))
    };
    values.extend(image(&reduced(moving)?, &reduced(settled)?)?);
    Ok(values)
}

/// [`moving`] of each pair of files in order, an image loaded at a time.
pub fn moving_pairs(moving_files: &[PathBuf], settled_files: &[PathBuf]) -> Result<Vec<Values>> {
    if moving_files.len() != settled_files.len() {
        return Err(format!(
            "{} moving pictures and {} settled ones",
            moving_files.len(),
            settled_files.len()
        )
        .into());
    }
    moving_files
        .iter()
        .zip(settled_files)
        .map(|(a, b)| moving(&crate::frames::load(a)?, &crate::frames::load(b)?))
        .collect()
}

/// Frames of a still camera, well apart: each as [`moving`] measures it, against
/// what most of them show, their median at each pixel. A pale disc or a dot that
/// stands for tens of frames is no change between two of them (`temporal`), and
/// a mean of the burst spreads it out; the median has none of it as long as it
/// stands for less than half of the frames.
pub fn standing(frames: &[Frame]) -> Result<Vec<Values>> {
    let [first, rest @ ..] = frames else {
        return Err("a standing camera's burst has no frames".into());
    };
    if frames.len() < 5 {
        return Err("a standing camera's burst needs 5 frames or more".into());
    }
    if rest
        .iter()
        .any(|f| f.width != first.width || f.height != first.height)
    {
        return Err("a standing camera's frames differ in size".into());
    }
    let mut at = vec![0u8; frames.len()];
    let median = Frame {
        width: first.width,
        height: first.height,
        rgb: (0..first.rgb.len())
            .map(|i| {
                std::array::from_fn(|c| {
                    for (v, f) in at.iter_mut().zip(frames) {
                        *v = f.rgb[i][c];
                    }
                    let middle = at.len() / 2;
                    *at.select_nth_unstable(middle).1
                })
            })
            .collect(),
    };
    frames.iter().map(|f| moving(f, &median)).collect()
}

/// The mean of each value over several measurements of the same kind.
pub fn mean_of(measured: &[Values]) -> Values {
    let Some(first) = measured.first() else {
        return Vec::new();
    };
    first
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let sum: f64 = measured.iter().map(|values| values[i].1).sum();
            (*name, sum / measured.len() as f64)
        })
        .collect()
}

/// `pick` over the square of `radius` around each pixel, a row pass and a
/// column pass.
fn extreme(
    values: &[f32],
    w: usize,
    h: usize,
    radius: usize,
    pick: fn(f32, f32) -> f32,
) -> Vec<f32> {
    let pass = |source: &[f32], across: bool| -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let (at, last, stride) = if across { (x, w - 1, 1) } else { (y, h - 1, w) };
                let from = at.saturating_sub(radius);
                let to = (at + radius).min(last);
                (from..=to)
                    .map(|k| source[i + k * stride - at * stride])
                    .reduce(pick)
                    .unwrap_or(source[i])
            })
            .collect()
    };
    pass(&pass(values, true), false)
}

/// How far each pixel is from the median of the 3 x 3 around it: nothing on a
/// flat surface and along an edge, the whole contrast for a dot of up to
/// 2 x 2 pixels and for a line a pixel wide. 0 on the border.
fn standing_out(values: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0; w * h];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut around = [0.0f32; 9];
            for (k, row) in (y - 1..=y + 1).enumerate() {
                around[k * 3..k * 3 + 3]
                    .copy_from_slice(&values[row * w + x - 1..=row * w + x + 1]);
            }
            let (_, median, _) = around.select_nth_unstable_by(4, f32::total_cmp);
            out[y * w + x] = (values[y * w + x] - *median).abs();
        }
    }
    out
}

/// The mean absolute difference of a pixel from the 3 x 3 around it, over
/// the pixels that have one.
fn grain(values: &[f32], w: usize, h: usize) -> f64 {
    let (mut sum, mut n) = (0.0f64, 0u64);
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let mut box_sum = 0.0f32;
            for row in y - 1..=y + 1 {
                box_sum += values[row * w + x - 1..=row * w + x + 1]
                    .iter()
                    .sum::<f32>();
            }
            sum += f64::from((values[y * w + x] - box_sum / 9.0).abs());
            n += 1;
        }
    }
    sum / n.max(1) as f64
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
/// - `speckle_px`: pixels brighter by over [`SPECKLE`] than both the frames before
///   and after, in 8-connected clusters of [`SPECKLE_CLUSTER`] or more (a leaf cell or two lit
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
    let lum: Vec<Vec<f32>> = frames.iter().map(encoded_luminance).collect();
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
            .map(|i| lum[k][i] - lum[k - 1][i].max(lum[k + 1][i]) > SPECKLE)
            .collect();
        speckles += clustered(&pops, w, h, SPECKLE_CLUSTER) as f64;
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

    /// A noisy patch, a missing shadow's and a picture a pixel aside: the
    /// first two are found, the last is not a fault.
    #[test]
    fn moving_finds_speckles_and_lost_light_but_not_a_shifted_edge() {
        // Half a stripe at the end: moving a pixel brings no new one in.
        let (w, h) = (72u32, 64u32);
        let picture = |change: &dyn Fn(usize, usize, u8) -> u8, shift: usize| {
            let mut rgb = Vec::new();
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let base = if (x + shift) / 16 % 2 == 0 { 60 } else { 200 };
                    rgb.push([change(x, y, base); 3]);
                }
            }
            Frame {
                width: w,
                height: h,
                rgb,
            }
        };
        let value =
            |m: &[(&str, f64)], name: &str| m.iter().find(|(n, _)| *n == name).expect(name).1;
        let settled = picture(&|_, _, v| v, 0);
        let same = moving(&settled, &settled).expect("measures");
        assert_eq!(value(&same, "bright_share"), 0.0);
        assert_eq!(value(&same, "grain"), 1.0);
        let shifted = moving(&picture(&|_, _, v| v, 1), &settled).expect("measures");
        assert_eq!(value(&shifted, "bright_share"), 0.0);
        assert_eq!(value(&shifted, "dark_share"), 0.0);
        // A 4 x 4 block of light on a dark stripe, one of shadow on a light one.
        let block = |x: usize, y: usize, at: usize| (at..at + 4).contains(&x) && y / 4 == 5;
        let faulty = picture(
            &|x, y, v| {
                if block(x, y, 4) {
                    250
                } else if block(x, y, 22) {
                    20
                } else {
                    v
                }
            },
            0,
        );
        let found = moving(&faulty, &settled).expect("measures");
        let blocks = 16.0 / f64::from(w * h);
        assert_eq!(value(&found, "bright_share"), blocks);
        assert_eq!(value(&found, "dark_share"), blocks);
        assert_eq!(value(&same, "dots_ppm"), 0.0);
        assert_eq!(value(&shifted, "dots_ppm"), 0.0);
        assert!(value(&found, "grain") > 1.0);
    }

    /// A disc that stands for three of nine frames is measured in each of them,
    /// which `temporal`, frame against frame, sees nothing of.
    #[test]
    fn a_disc_that_stands_in_a_still_picture_is_measured() {
        let (w, h) = (32u32, 32u32);
        let disc: Vec<(usize, u8)> = (0..16)
            .map(|k| ((8 + k / 4) * w as usize + 8 + k % 4, 250))
            .collect();
        let frames: Vec<Frame> = (0..9)
            .map(|k| frame(w, h, if (3..6).contains(&k) { &disc } else { &[] }))
            .collect();
        let measured = standing(&frames).expect("measures");
        let share = 16.0 / f64::from(w * h);
        for (k, values) in measured.iter().enumerate() {
            let bright = if (3..6).contains(&k) { share } else { 0.0 };
            assert_eq!(values[0], ("bright_share", bright), "frame {k}");
        }
        assert_eq!(temporal(&frames).expect("measures")[0], ("speckle_px", 0.0));
        assert!(standing(&frames[..4]).is_err());
    }

    #[test]
    fn an_edge_that_breaks_into_dots_in_motion_is_measured() {
        // A bright gap three pixels wide down a dark wall, beside a lit half.
        let (w, h) = (64u32, 48u32);
        let picture = |gap: &dyn Fn(usize, usize) -> bool| Frame {
            width: w,
            height: h,
            rgb: (0..(w * h) as usize)
                .map(|i| {
                    let (x, y) = (i % w as usize, i / w as usize);
                    [if x >= 40 || gap(x, y) { 200 } else { 60 }; 3]
                })
                .collect(),
        };
        let value =
            |m: &[(&str, f64)], name: &str| m.iter().find(|(n, _)| *n == name).expect(name).1;
        let settled = picture(&|x, _| (20..23).contains(&x));
        let moved = moving(&picture(&|x, _| (21..24).contains(&x)), &settled).expect("measures");
        assert_eq!(value(&moved, "dots_ppm"), 0.0, "a gap a pixel off");
        // The same gap in motion: 2 x 2 dots, two rows apart.
        let dotted = picture(&|x, y| (20..22).contains(&x) && y / 2 % 2 == 0);
        let found = moving(&dotted, &settled).expect("measures");
        assert_eq!(value(&found, "bright_share"), 0.0);
        // Every pixel of the 12 dots but the first one's row on the border.
        assert_eq!(
            value(&found, "dots_ppm"),
            1.0e6 * (12 * 4 - 2) as f64 / f64::from(w * h)
        );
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
