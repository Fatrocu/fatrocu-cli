//! Adapted from fatrocu-capture/vision.mjs. A file may already fill the frame.
//! This is capture guidance, never extraction confidence or permission to post.
use image::GrayImage;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Quality {
    pub score: u8,
    pub uneven_light: bool,
    pub hint: &'static str,
}

pub fn analyze(source: &GrayImage) -> Quality {
    inspect(source).0
}

pub(crate) fn inspect(source: &GrayImage) -> (Quality, Option<f32>) {
    let invalid = Quality {
        score: 0,
        uneven_light: false,
        hint: "Check page boundaries and lighting",
    };
    let (w, h) = source.dimensions();
    if w.min(h) < 16 {
        return (invalid, None);
    }
    let scale = (480. / w.max(h) as f64).min(1.);
    let (w, h) = (
        (w as f64 * scale).round() as usize,
        (h as f64 * scale).round() as usize,
    );
    if w.min(h) < 16 {
        return (invalid, None);
    }
    let thumb = image::imageops::thumbnail(source, w as u32, h as u32);
    let pixels = thumb.as_raw();
    let mut hist = [0usize; 256];
    for &v in pixels {
        hist[v as usize] += 1;
    }
    let mut above = 0;
    let bright = (0..256)
        .rev()
        .find(|&v| {
            above += hist[v];
            above * 100 >= 8 * w * h
        })
        .unwrap();
    // Capture's rim split. Three bright margins allow a full-bleed letterhead.
    let sides = [&pixels[..w], &pixels[w * (h - 1)..]];
    let avg = |sum: usize, n: usize| sum / n;
    let top_bottom = sides.map(|s| avg(s.iter().map(|&v| v as usize).sum(), w));
    let left_right = [0, w - 1].map(|x| avg((0..h).map(|y| pixels[y * w + x] as usize).sum(), h));
    let mut rim = [top_bottom[0], top_bottom[1], left_right[0], left_right[1]];
    rim.sort_unstable();
    let scan = rim[1] >= 205 || (rim[1] >= 170 && rim[0] >= 130);
    let split = (rim[1] + bright) / 2;
    if !scan && bright < rim[1] + 18 {
        return (invalid, None);
    }
    let mut spans = Vec::with_capacity(h);
    let mut area = 0;
    for row in pixels.chunks_exact(w) {
        let paper = |v: &u8| *v as usize > split;
        let (l, r) = if scan {
            (0, w)
        } else {
            (
                row.iter().position(paper).unwrap_or(w),
                row.iter().rposition(paper).map_or(0, |i| i + 1),
            )
        };
        area += r.saturating_sub(l);
        spans.push((l, r));
    }
    let top = spans.iter().position(|&(l, r)| r > l + 8).unwrap_or(h);
    let bottom = spans
        .iter()
        .rposition(|&(l, r)| r > l + 8)
        .map_or(0, |i| i + 1);
    if bottom < top + 12 || area * 1000 < w * h * 75 {
        return (invalid, None);
    }
    if !scan
        && (top < 2
            || bottom > h - 2
            || spans
                .iter()
                .any(|&(l, r)| r > l + 8 && (l < 2 || r > w - 2)))
    {
        return (
            Quality {
                score: 0,
                uneven_light: false,
                hint: "Check for a cropped page",
            },
            None,
        );
    }
    let (mut high, mut edges, mut strong, mut samples, mut light) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for y in top + 4..bottom - 4 {
        // Ignore the paper outline, even on a slanted desk shot.
        let rows = &spans[y - 3..=y + 3];
        let start = rows.iter().map(|s| s.0).max().unwrap() + 4;
        let end = rows.iter().map(|s| s.1).min().unwrap().saturating_sub(4);
        for x in start..end {
            let i = y * w + x;
            let v = pixels[i];
            let edge = v.abs_diff(pixels[i + 1]).max(v.abs_diff(pixels[i + w]));
            samples += 1;
            light += v as usize;
            if edge > 14 {
                edges += 1;
                high += edge.min(140) as usize;
                strong += usize::from(edge > 42);
            }
        }
    }
    if samples == 0 || edges == 0 {
        return (invalid, None);
    }
    let measures = [
        (
            ((area.saturating_sub(bottom - top) as f64 * (bottom - top - 1) as f64
                / (bottom - top) as f64)
                / (w * h) as f64
                - 0.075)
                / 0.205,
            30.,
            "Move closer",
        ),
        (
            strong as f64 / (samples as f64 * 0.013),
            25.,
            "Check text and glare",
        ),
        (
            (high as f64 / edges as f64 - 20.) / 45.,
            35.,
            "Hold still for focus",
        ),
        (
            light as f64 / (samples as f64 * 100.),
            10.,
            "Add more light",
        ),
    ];
    let mut score = 0.;
    let mut worst = 0.;
    let mut hint = "Check text";
    for (value, weight, reason) in measures {
        let points = value.clamp(0., 1.) * weight;
        score += points;
        if weight - points > worst {
            worst = weight - points;
            hint = reason;
        }
    }
    let score = score.round() as u8;
    let uneven_light = has_shadow(&thumb);
    let quality = Quality {
        score,
        uneven_light,
        hint: if uneven_light && score >= 85 {
            "Uneven lighting"
        } else if score >= 85 {
            "Clear"
        } else {
            hint
        },
    };
    let tilt = if scan {
        None
    } else {
        page_tilt(&spans[top..bottom])
    };
    (quality, tilt)
}

// Ignore the desk around the sheet and one outlier in each direction.
fn has_shadow(thumb: &GrayImage) -> bool {
    let grid = image::imageops::thumbnail(thumb, 5, 5);
    let mut center = [0u8; 9];
    for (i, v) in center.iter_mut().enumerate() {
        *v = grid.get_pixel(1 + i as u32 % 3, 1 + i as u32 / 3)[0];
    }
    center.sort_unstable();
    center[1] >= 95 && center[7] >= 185 && center[7] - center[1] >= 65
}

// Fit both paper edges away from the corners. Reject perspective and broken outlines.
fn page_tilt(rows: &[(usize, usize)]) -> Option<f32> {
    let rows = &rows[rows.len() / 4..rows.len() * 3 / 4];
    if rows.len() < 32 || rows.iter().any(|&(l, r)| r <= l + 8) {
        return None;
    }
    let mid = (rows.len() - 1) as f32 / 2.;
    let mut sum = [0.; 2];
    let mut cross = [0.; 2];
    let mut variance = 0.;
    for (i, &(l, r)) in rows.iter().enumerate() {
        let y = i as f32 - mid;
        variance += y * y;
        for (j, x) in [l, r].into_iter().enumerate() {
            sum[j] += x as f32;
            cross[j] += x as f32 * y;
        }
    }
    let [left, right] = cross.map(|v| v / variance);
    let slope = (left + right) / 2.;
    if (left - right).abs() > 0.015 || !(0.015..=0.2).contains(&slope.abs()) {
        return None;
    }
    for (i, &(l, r)) in rows.iter().enumerate() {
        let offset = (i as f32 - mid) * slope;
        for (j, x) in [l, r].into_iter().enumerate() {
            if (x as f32 - sum[j] / rows.len() as f32 - offset).abs() > 2. {
                return None;
            }
        }
    }
    Some(slope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;
    #[test]
    fn lighting_ignores_a_single_dark_patch_and_the_desk() {
        let mut page = GrayImage::from_fn(100, 100, |x, y| {
            Luma([if (20..80).contains(&x) && (20..80).contains(&y) {
                225
            } else {
                30
            }])
        });
        for x in 20..40 {
            for y in 20..40 {
                page.put_pixel(x, y, Luma([120]));
            }
        }
        assert!(!has_shadow(&page));
        for x in 20..40 {
            for y in 20..80 {
                page.put_pixel(x, y, Luma([120]));
            }
        }
        assert!(has_shadow(&page));
    }
    #[test]
    fn only_straight_parallel_edges_are_used_for_rotation() {
        for direction in [-1, 1] {
            let mut edges: Vec<_> = (0..200)
                .map(|y| {
                    let x = (32 + direction * y / 20) as usize;
                    (x, x + 100)
                })
                .collect();
            assert!((page_tilt(&edges).unwrap() - direction as f32 * 0.05).abs() < 0.003);
            edges[100].1 -= 12;
            assert!(page_tilt(&edges).is_none());
        }
        assert!(page_tilt(&[(20, 120); 200]).is_none());
    }

    #[test]
    fn capture_threshold_and_full_bleed() {
        // Same threshold fixtures as Capture's vision.test.mjs.
        for (width, expected) in [(83, 84), (84, 85)] {
            let mut im = GrayImage::from_pixel(220, 300, Luma([35]));
            for y in 0..140 {
                for x in 0..width {
                    let ink =
                        x > 12 && x < width - 12 && y > 14 && y < 125 && y % 12 < 3 && x % 31 < 26;
                    im.put_pixel(40 + x, 36 + y, Luma([if ink { 25 } else { 235 }]));
                }
            }
            let result = analyze(&im);
            assert_eq!(result.score, expected);
            assert_eq!(result.hint == "Clear", expected >= 85);
            assert!(analyze(&image::imageops::blur(&im, 4.)).score < 85);
            let scan = image::imageops::crop_imm(&im, 40, 36, width, 140).to_image();
            assert!(analyze(&scan).score >= 85);
            let mut letterhead = scan.clone();
            for x in 0..width {
                for y in 0..6 {
                    letterhead.put_pixel(x, y, Luma([30]));
                }
            }
            assert!(analyze(&letterhead).score >= 85);
            assert!(analyze(&image::imageops::crop_imm(&im, 0, 0, 220, 130).to_image()).score < 85);
        }
        assert_eq!(
            analyze(&GrayImage::from_pixel(255, 400, Luma([255]))).score,
            0
        );
        assert_eq!(analyze(&GrayImage::new(0, 0)).score, 0);
    }
}
