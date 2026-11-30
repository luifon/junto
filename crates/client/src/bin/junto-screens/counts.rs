//! The check of the corner counts of a screen (ADR 0703). Each count lies inside the element
//! that placed it at its corner, so that the layout keeps room for it and no neighbour of
//! that element is drawn over it, and inside the part of the window in which it can be seen,
//! so that no container cuts it. No line is drawn across a count: inside the circle every
//! pixel is the colour of the circle, the colour of its digits or a blend of the two at the
//! edge of a digit, and a thin run of other pixels with the colour of the circle on both sides
//! of it is a part of a line across the count, such as a border drawn after the count. A layer that lies over a count, such as a
//! menu or the cover of a dialog, covers it from an edge or entirely, and is no line.

use junto_client::ui::DrawnCount;

/// How far a pixel may lie from the colour of the circle, and from a blend of it with the
/// colour of the digits, in steps of 0 to 255. The edges of the digits lie within a step or
/// two of a blend; a light border, such as the edge of a button, lies about 25 steps away.
const FILL_TOLERANCE: f32 = 12.0;
const DIGIT_TOLERANCE: f32 = 10.0;
/// The band at the edge of the circle that is left out, in logical pixels: its pixels blend
/// with what is around the count.
const EDGE: f32 = 1.5;
/// The thickest line, and the length of a line in sum, in logical pixels.
const THICKEST: f32 = 3.0;
const LONGEST: f32 = 3.0;

/// A pixel inside the circle of a count.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pixel {
    /// The colour of the circle.
    Fill,
    /// The colour of the digits, or a blend of it with the colour of the circle.
    Digit,
    Foreign,
}

/// The problems of the counts of a screen whose image has `factor` pixels per logical pixel.
pub(crate) fn problems(
    image: &image::RgbaImage,
    counts: &[DrawnCount],
    factor: f32,
) -> Vec<String> {
    counts
        .iter()
        .filter_map(|count| problem(image, count, factor))
        .collect()
}

fn inside(inner: gpui::Bounds<gpui::Pixels>, outer: gpui::Bounds<gpui::Pixels>) -> bool {
    let edge = gpui::px(0.5);
    inner.left() >= outer.left() - edge
        && inner.top() >= outer.top() - edge
        && inner.right() <= outer.right() + edge
        && inner.bottom() <= outer.bottom() + edge
}

fn problem(image: &image::RgbaImage, count: &DrawnCount, factor: f32) -> Option<String> {
    let bounds = count.bounds;
    if let Some(owner) = count.owner
        && !inside(bounds, owner)
    {
        return Some(format!(
            "the count {} at {bounds:?} reaches past the element at {owner:?} that placed it",
            count.text
        ));
    }
    if !inside(bounds, count.clip) {
        return Some(format!(
            "the count {} at {bounds:?} is cut by a container that shows only {:?}",
            count.text, count.clip
        ));
    }
    let pixels = pixels(image, count, factor);
    crossed(&pixels, factor).map(|line| {
        format!(
            "the count {} at {bounds:?} is crossed by a {line} line",
            count.text
        )
    })
}

/// The pixels of the circle of the count, without its edge: a row of the circle per pixel row
/// of the image, `None` outside the circle.
fn pixels(image: &image::RgbaImage, count: &DrawnCount, factor: f32) -> Vec<Vec<Option<Pixel>>> {
    let bounds = count.bounds;
    let (left, top) = (f32::from(bounds.left()), f32::from(bounds.top()));
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let radius = height / 2.0;
    let inner = radius - EDGE;
    let fill = [count.fill.r, count.fill.g, count.fill.b].map(|part| part * 255.0);
    let ink = [count.ink.r, count.ink.g, count.ink.b].map(|part| part * 255.0);
    let first_x = (left * factor).floor().max(0.0) as u32;
    let first_y = (top * factor).floor().max(0.0) as u32;
    let last_x = (((left + width) * factor).ceil() as u32).min(image.width());
    let last_y = (((top + height) * factor).ceil() as u32).min(image.height());
    (first_y..last_y)
        .map(|y| {
            (first_x..last_x)
                .map(|x| {
                    // The centre of the pixel in logical pixels, against the line between the
                    // centres of the two ends of the pill.
                    let (px, py) = ((x as f32 + 0.5) / factor, (y as f32 + 0.5) / factor);
                    let along = px.clamp(left + radius, left + width - radius);
                    let distance = ((px - along).powi(2) + (py - (top + radius)).powi(2)).sqrt();
                    (distance <= inner).then(|| {
                        let pixel = image.get_pixel(x, y).0;
                        let colour = [pixel[0], pixel[1], pixel[2]].map(f32::from);
                        if from_blend(colour, fill, fill) <= FILL_TOLERANCE {
                            Pixel::Fill
                        } else if from_blend(colour, fill, ink) <= DIGIT_TOLERANCE {
                            Pixel::Digit
                        } else {
                            Pixel::Foreign
                        }
                    })
                })
                .collect()
        })
        .collect()
}

/// A line across the circle: thin runs of pixels of another colour with the colour of the
/// circle on both sides, along at least [`LONGEST`] logical pixels in sum. A layer over the
/// count covers it from an edge or entirely, and leaves no circle on both sides of a thin run.
/// `None` when there is none.
fn crossed(pixels: &[Vec<Option<Pixel>>], factor: f32) -> Option<&'static str> {
    let width = pixels.iter().map(Vec::len).max().unwrap_or(0);
    let columns: Vec<Vec<Option<Pixel>>> = (0..width)
        .map(|x| {
            pixels
                .iter()
                .map(|row| row.get(x).copied().flatten())
                .collect()
        })
        .collect();
    let thickest = (THICKEST * factor).ceil() as usize;
    let longest = (LONGEST * factor).ceil() as usize;
    // A run down a column is a part of a horizontal line, and a run along a row a part of a
    // vertical one.
    if columns
        .iter()
        .filter(|column| thin_run(column, thickest))
        .count()
        >= longest
    {
        Some("horizontal")
    } else if pixels.iter().filter(|row| thin_run(row, thickest)).count() >= longest {
        Some("vertical")
    } else {
        None
    }
}

/// True when the pixels hold a run of at most `thickest` pixels of another colour with the
/// colour of the circle just before and just after it.
fn thin_run(pixels: &[Option<Pixel>], thickest: usize) -> bool {
    let mut start = None;
    for (at, pixel) in pixels.iter().enumerate() {
        match pixel {
            Some(Pixel::Foreign) => {}
            _ => {
                if let Some(first) = start.take()
                    && at - first <= thickest
                    && first > 0
                    && pixels[first - 1] == Some(Pixel::Fill)
                    && *pixel == Some(Pixel::Fill)
                {
                    return true;
                }
            }
        }
        if *pixel == Some(Pixel::Foreign) && start.is_none() {
            start = Some(at);
        }
    }
    false
}

/// The distance of a colour from the blends of two colours.
fn from_blend(colour: [f32; 3], one: [f32; 3], other: [f32; 3]) -> f32 {
    let line: Vec<f32> = (0..3).map(|part| other[part] - one[part]).collect();
    let length = line.iter().map(|part| part * part).sum::<f32>();
    let share = if length == 0.0 {
        0.0
    } else {
        ((0..3)
            .map(|part| (colour[part] - one[part]) * line[part])
            .sum::<f32>()
            / length)
            .clamp(0.0, 1.0)
    };
    (0..3)
        .map(|part| (colour[part] - (one[part] + share * line[part])).powi(2))
        .sum::<f32>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    use super::*;

    const FILL: [u8; 3] = [190, 90, 60];
    const INK: [u8; 3] = [255, 250, 245];
    const GREY: image::Rgba<u8> = image::Rgba([120, 120, 120, 255]);

    fn count(clip_top: f32, owner_top: f32) -> DrawnCount {
        let rgba = |colour: [u8; 3]| gpui::Rgba {
            r: f32::from(colour[0]) / 255.0,
            g: f32::from(colour[1]) / 255.0,
            b: f32::from(colour[2]) / 255.0,
            a: 1.0,
        };
        DrawnCount {
            text: "3".into(),
            bounds: Bounds::new(point(px(20.0), px(10.0)), size(px(16.0), px(16.0))),
            clip: Bounds::new(point(px(0.0), px(clip_top)), size(px(100.0), px(100.0))),
            owner: Some(Bounds::new(
                point(px(0.0), px(owner_top)),
                size(px(50.0), px(40.0)),
            )),
            fill: rgba(FILL),
            ink: rgba(INK),
        }
    }

    /// A picture of a count at twice the logical size: the circle, a digit with blended
    /// edges, and the grey of the window around it.
    fn picture() -> image::RgbaImage {
        let mut image = image::RgbaImage::from_pixel(100, 100, image::Rgba([200, 200, 200, 255]));
        for y in 20..52 {
            for x in 40..72 {
                image.put_pixel(x, y, image::Rgba([FILL[0], FILL[1], FILL[2], 255]));
            }
        }
        for y in 28..44 {
            let blend = |part: usize| ((u16::from(FILL[part]) + u16::from(INK[part])) / 2) as u8;
            image.put_pixel(55, y, image::Rgba([INK[0], INK[1], INK[2], 255]));
            image.put_pixel(56, y, image::Rgba([blend(0), blend(1), blend(2), 255]));
        }
        image
    }

    #[test]
    fn a_count_with_its_digit_passes_and_a_line_across_it_fails() {
        assert_eq!(
            problems(&picture(), &[count(0.0, 0.0)], 2.0),
            Vec::<String>::new()
        );
        let mut across = picture();
        for x in 0..100 {
            across.put_pixel(x, 26, GREY);
            across.put_pixel(x, 27, GREY);
        }
        let crossed = problems(&across, &[count(0.0, 0.0)], 2.0);
        assert_eq!(crossed.len(), 1);
        assert!(crossed[0].contains("horizontal"), "{crossed:?}");
        let mut down = picture();
        for y in 0..100 {
            down.put_pixel(62, y, GREY);
            down.put_pixel(63, y, GREY);
        }
        let crossed = problems(&down, &[count(0.0, 0.0)], 2.0);
        assert!(crossed[0].contains("vertical"), "{crossed:?}");
    }

    /// The border of a button drawn after its count: a part of a horizontal line and a part
    /// of a vertical one, each across a part of the circle.
    #[test]
    fn a_border_across_a_corner_of_the_count_fails() {
        // A light tan, which lies near the blends of the circle and its digits.
        let tan = image::Rgba([215, 200, 170, 255]);
        let mut border = picture();
        for x in 0..58 {
            border.put_pixel(x, 30, tan);
            border.put_pixel(x, 31, tan);
        }
        for y in 30..100 {
            border.put_pixel(58, y, tan);
            border.put_pixel(59, y, tan);
        }
        let crossed = problems(&border, &[count(0.0, 0.0)], 2.0);
        assert_eq!(crossed.len(), 1, "{crossed:?}");
    }

    /// A menu that lies over a part of the count from one side, and the cover of a dialog
    /// over all of it, are layers and no line.
    #[test]
    fn a_layer_over_a_count_is_no_line() {
        let mut menu = picture();
        for y in 0..100 {
            for x in 60..100 {
                menu.put_pixel(x, y, image::Rgba([250, 245, 235, 255]));
            }
        }
        assert_eq!(
            problems(&menu, &[count(0.0, 0.0)], 2.0),
            Vec::<String>::new()
        );
        // A light panel over all of the count, with a line of dark text across it: the light
        // colour lies between the colours of the count, and is no colour of its circle.
        let mut panel = image::RgbaImage::from_pixel(100, 100, image::Rgba([226, 216, 195, 255]));
        for x in 0..100 {
            panel.put_pixel(x, 34, image::Rgba([90, 70, 40, 255]));
            panel.put_pixel(x, 35, image::Rgba([90, 70, 40, 255]));
        }
        assert_eq!(
            problems(&panel, &[count(0.0, 0.0)], 2.0),
            Vec::<String>::new()
        );
        let mut covered = picture();
        for pixel in covered.pixels_mut() {
            pixel.0 = [pixel.0[0] / 2, pixel.0[1] / 2, pixel.0[2] / 2, 255];
        }
        assert_eq!(
            problems(&covered, &[count(0.0, 0.0)], 2.0),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_count_past_its_element_or_cut_by_a_container_fails() {
        let past = problems(&picture(), &[count(0.0, 14.0)], 2.0);
        assert!(past[0].contains("reaches past"), "{past:?}");
        let cut = problems(&picture(), &[count(14.0, 0.0)], 2.0);
        assert!(cut[0].contains("is cut"), "{cut:?}");
    }
}
