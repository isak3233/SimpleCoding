// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Text smoothing: the Windows settings, DirectWrite's contrast correction and the LCD filter.
//!
//! The contrast correction is ported from Windows Terminal (`dwrite_helpers.hlsl` and
//! `dwrite_helpers.cpp`), Copyright (c) Microsoft Corporation, MIT license.

// cSpell: ignore cleartype

use crate::RenderingRotation;
use alloc::vec::Vec;
#[allow(unused_imports)]
use num_traits::Float;
use std::sync::LazyLock;

/// Larger text (in physical pixels) is drawn in grayscale.
const MAX_LCD_PIXEL_SIZE: i16 = 40;

/// FreeType's `FT_LCD_FILTER_DEFAULT`. The weights sum to 256, so no energy is added.
const LCD_FILTER: [u32; 5] = [0x08, 0x4D, 0x56, 0x4D, 0x08];

/// DirectWrite's default enhanced contrast for ClearType and grayscale text.
const LCD_CONTRAST: f32 = 0.5;
const GRAY_CONTRAST: f32 = 1.0;

/// Text colors are rounded to this many steps per channel, to share cached glyphs.
const TONE_STEPS: u8 = 7;

/// Order of the color stripes in a screen pixel, from the left.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StripeOrder {
    Rgb,
    Bgr,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Settings {
    /// `None` draws text in grayscale.
    pub order: Option<StripeOrder>,
    /// The ClearType contrast: the gamma in thousandths.
    pub gamma: u32,
}

impl Settings {
    /// From the values of `SPI_GETFONTSMOOTHING`, `-TYPE`, `-ORIENTATION` and `-CONTRAST`.
    fn from_spi(
        smoothing: Option<u32>,
        kind: Option<u32>,
        orientation: Option<u32>,
        contrast: Option<u32>,
    ) -> Self {
        const CLEARTYPE: u32 = 2;
        const BGR: u32 = 0;
        let cleartype = smoothing.is_some_and(|on| on != 0) && kind == Some(CLEARTYPE);
        let order = if orientation == Some(BGR) { StripeOrder::Bgr } else { StripeOrder::Rgb };
        Self {
            order: cleartype.then_some(order),
            gamma: contrast.unwrap_or(1400).clamp(1000, 2200),
        }
    }
}

/// The user's settings, read once.
pub(crate) fn settings() -> &'static Settings {
    static SETTINGS: LazyLock<Settings> = LazyLock::new(system_settings);
    &SETTINGS
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn system_settings() -> Settings {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut u32, flags: u32) -> i32;
    }
    let get = |action: u32| {
        let mut value = 0;
        // SAFETY: the actions passed below all write a single BOOL or UINT.
        (unsafe { SystemParametersInfoW(action, 0, &mut value, 0) } != 0).then_some(value)
    };
    Settings::from_spi(get(0x004a), get(0x200a), get(0x2012), get(0x200c))
}

#[cfg(not(target_os = "windows"))]
fn system_settings() -> Settings {
    Settings::from_spi(None, None, None, None)
}

/// Whether a glyph run may use subpixel rendering. `target` says that the destination can.
pub(crate) fn lcd_eligible(
    order: Option<StripeOrder>,
    target: bool,
    rotation: RenderingRotation,
    skewed: bool,
    stroke: bool,
    pixel_size: i16,
) -> bool {
    order.is_some()
        && target
        && rotation == RenderingRotation::NoRotation
        && !skewed
        && !stroke
        && pixel_size <= MAX_LCD_PIXEL_SIZE
}

/// How a glyph's coverage is prepared. Part of the glyph cache key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Rendering {
    /// As rasterized.
    Raw,
    /// One coverage per pixel, corrected for the lightness of the text.
    Gray(u8),
    /// One coverage per color channel, corrected for the color of the text.
    Lcd([u8; 3]),
}

impl Rendering {
    pub fn for_text([r, g, b]: [u8; 3], lcd: bool) -> Self {
        let tone = |v: u32| ((v * u32::from(TONE_STEPS) + 127) / 255) as u8;
        let [r, g, b] = [u32::from(r), u32::from(g), u32::from(b)];
        if lcd {
            Self::Lcd([tone(r), tone(g), tone(b)])
        } else {
            Self::Gray(tone((r + 2 * g + b + 2) / 4))
        }
    }
}

/// Maps rasterized coverage to the alpha that gives DirectWrite's weight when sRGB values are
/// blended linearly. `intensity` is the text's value in the channel, `lightness` its luminance.
fn correction_table(gamma: u32, contrast: f32, intensity: f32, lightness: f32) -> [u8; 256] {
    // For gamma 1.0, 1.1, ... 2.2.
    const RATIOS: [[f32; 4]; 13] = [
        [0.0000, 0.0000, 0.0000, 0.0000],
        [0.0166, -0.0807, 0.2227, -0.0751],
        [0.0350, -0.1760, 0.4325, -0.1370],
        [0.0543, -0.2821, 0.6302, -0.1876],
        [0.0739, -0.3963, 0.8167, -0.2287],
        [0.0933, -0.5161, 0.9926, -0.2616],
        [0.1121, -0.6395, 1.1588, -0.2877],
        [0.1300, -0.7649, 1.3159, -0.3080],
        [0.1469, -0.8911, 1.4644, -0.3234],
        [0.1627, -1.0170, 1.6051, -0.3347],
        [0.1773, -1.1420, 1.7385, -0.3426],
        [0.1908, -1.2652, 1.8650, -0.3476],
        [0.2031, -1.3864, 1.9851, -0.3501],
    ];
    const NORM13: f32 = 65536. / (255. * 255.);
    const NORM24: f32 = 256. / 255.;
    let [x, y, z, w] = RATIOS[((gamma + 50) / 100).clamp(10, 22) as usize - 10];
    let c1 = NORM13 * x * intensity + NORM24 * y;
    let c2 = NORM13 * z * intensity + NORM24 * w;
    // Dark text gets the extra contrast; light text on a dark background doesn't.
    let k = contrast * (3. - 4. * lightness).clamp(0., 1.);
    core::array::from_fn(|i| {
        let a = i as f32 / 255.;
        let a = a * (k + 1.) / (a * k + 1.);
        let a = a + a * (1. - a) * (c1 * a + c2);
        (a.clamp(0., 1.) * 255.).round() as u8
    })
}

/// Corrects grayscale coverage for text of the lightness `tone`.
pub(crate) fn correct_gray(coverage: &mut [u8], tone: u8, gamma: u32) {
    let lightness = f32::from(tone) / f32::from(TONE_STEPS);
    let table = correction_table(gamma, GRAY_CONTRAST, lightness, lightness);
    for value in coverage {
        *value = table[usize::from(*value)];
    }
}

/// Coverage per color channel, three bytes per pixel.
pub(crate) struct LcdMask {
    pub data: Vec<u8>,
    /// Pixels from the glyph origin to the first column.
    pub left: i32,
    pub width: usize,
}

/// Filters `mask`, rasterized with three samples per pixel, `width` samples wide and starting
/// `left` samples from the glyph origin.
///
/// (`swash::zeno::Format::Subpixel` isn't that: it gives three whole-pixel masks shifted by
/// 0.3 px, in RGBA.)
pub(crate) fn filter_lcd(
    mask: &[u8],
    width: usize,
    left: i32,
    order: StripeOrder,
    tone: [u8; 3],
    gamma: u32,
) -> LcdMask {
    if width == 0 {
        return LcdMask { data: Vec::new(), left: 0, width: 0 };
    }
    let color = tone.map(|t| f32::from(t) / f32::from(TONE_STEPS));
    let lightness = 0.30 * color[0] + 0.59 * color[1] + 0.11 * color[2];
    let tables = color.map(|c| correction_table(gamma, LCD_CONTRAST, c, lightness));

    // The filter reaches two samples past each end.
    let first = (left - 2).div_euclid(3);
    let end = (left + width as i32 + 4).div_euclid(3);
    let pixels = (end - first) as usize;
    let mut data = Vec::with_capacity(pixels * 3 * (mask.len() / width));
    for row in mask.chunks_exact(width) {
        for x in first..end {
            let mut channels: [u8; 3] = core::array::from_fn(|stripe| {
                let center = 3 * x + stripe as i32 - left;
                let sum: u32 = (-2..)
                    .zip(LCD_FILTER)
                    .map(|(offset, weight)| {
                        let sample = usize::try_from(center + offset).ok();
                        weight * u32::from(sample.and_then(|i| row.get(i)).map_or(0, |v| *v))
                    })
                    .sum();
                ((sum + 128) >> 8) as u8
            });
            if order == StripeOrder::Bgr {
                channels.swap(0, 2);
            }
            data.extend(channels.iter().zip(&tables).map(|(v, t)| t[usize::from(*v)]));
        }
    }
    LcdMask { data, left: first, width: pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_windows() {
        let on = |orientation| Settings::from_spi(Some(1), Some(2), Some(orientation), Some(1200));
        assert_eq!(on(1), Settings { order: Some(StripeOrder::Rgb), gamma: 1200 });
        assert_eq!(on(0).order, Some(StripeOrder::Bgr));
        // Smoothing off, or standard (grayscale) smoothing.
        assert_eq!(Settings::from_spi(Some(0), Some(2), Some(1), None).order, None);
        assert_eq!(Settings::from_spi(Some(1), Some(1), Some(1), None).order, None);
        assert_eq!(Settings::from_spi(None, None, None, None).gamma, 1400);
        assert_eq!(Settings::from_spi(None, None, None, Some(9000)).gamma, 2200);
    }

    #[test]
    fn lcd_falls_back_to_gray() {
        let on = Some(StripeOrder::Rgb);
        let none = RenderingRotation::NoRotation;
        assert!(lcd_eligible(on, true, none, false, false, 13));
        assert!(lcd_eligible(on, true, none, false, false, MAX_LCD_PIXEL_SIZE));
        // ClearType off, an unsuitable target, rotation, skew, stroke, large text.
        assert!(!lcd_eligible(None, true, none, false, false, 13));
        assert!(!lcd_eligible(on, false, none, false, false, 13));
        assert!(!lcd_eligible(on, true, RenderingRotation::Rotate90, false, false, 13));
        assert!(!lcd_eligible(on, true, RenderingRotation::Rotate180, false, false, 13));
        assert!(!lcd_eligible(on, true, none, true, false, 13));
        assert!(!lcd_eligible(on, true, none, false, true, 13));
        assert!(!lcd_eligible(on, true, none, false, false, MAX_LCD_PIXEL_SIZE + 1));
    }

    #[test]
    fn correction_keeps_the_ends_and_only_moves_the_middle() {
        for gamma in [1000, 1200, 1800, 2200] {
            for tone in 0..=TONE_STEPS {
                let mut values: Vec<u8> = (0..=255).collect();
                correct_gray(&mut values, tone, gamma);
                assert_eq!((values[0], values[255]), (0, 255));
                assert!(values.is_sorted(), "gamma {gamma} tone {tone}");
            }
        }
    }

    #[test]
    fn correction_thickens_light_text_and_thins_dark_text() {
        let mid = |tone| {
            let mut value = [128];
            correct_gray(&mut value, tone, 1800);
            value[0]
        };
        assert!(mid(TONE_STEPS) > 140, "{}", mid(TONE_STEPS));
        // The enhanced contrast of dark text offsets some of the thinning.
        assert!(mid(0) < 140, "{}", mid(0));
    }

    #[test]
    fn tones() {
        assert_eq!(Rendering::for_text([255, 0, 128], true), Rendering::Lcd([7, 0, 4]));
        assert_eq!(Rendering::for_text([255, 255, 255], false), Rendering::Gray(7));
        assert_eq!(Rendering::for_text([0, 0, 0], false), Rendering::Gray(0));
    }

    /// A mask with one lit sample at `at` samples from the origin.
    fn one_sample(at: i32, order: StripeOrder) -> LcdMask {
        filter_lcd(&[255], 1, at, order, [7, 7, 7], 1000)
    }

    /// The channel values around the origin, as one run of subpixels.
    fn subpixels(mask: &LcdMask) -> Vec<(i32, u8)> {
        (mask.left * 3..).zip(mask.data.iter().copied()).filter(|(_, v)| *v != 0).collect()
    }

    #[test]
    fn filter_spreads_a_sample_over_five_subpixels() {
        for at in -4..5 {
            let mask = one_sample(at, StripeOrder::Rgb);
            assert_eq!(mask.data.len(), mask.width * 3);
            // Light text at gamma 1.0 isn't corrected, so these are the filter's own values.
            let expected: Vec<(i32, u8)> = (at - 2..=at + 2).zip([8, 77, 86, 77, 8]).collect();
            assert_eq!(subpixels(&mask), expected, "sample {at}");
        }
    }

    #[test]
    fn bgr_swaps_red_and_blue() {
        for at in 0..3 {
            let rgb = one_sample(at, StripeOrder::Rgb);
            let bgr = one_sample(at, StripeOrder::Bgr);
            assert_eq!((rgb.left, rgb.width), (bgr.left, bgr.width));
            for (a, b) in rgb.data.as_chunks::<3>().0.iter().zip(bgr.data.as_chunks::<3>().0) {
                assert_eq!([a[0], a[1], a[2]], [b[2], b[1], b[0]]);
            }
        }
    }

    #[test]
    fn a_full_row_stays_neutral_inside() {
        let mask = filter_lcd(&[255; 30], 30, 0, StripeOrder::Rgb, [3, 3, 3], 1400);
        let inside = &mask.data[(1 - mask.left) as usize * 3..(9 - mask.left) as usize * 3];
        assert!(inside.iter().all(|v| *v == 255));
    }

    #[test]
    fn an_empty_mask_stays_empty() {
        let mask = filter_lcd(&[], 0, 5, StripeOrder::Rgb, [0; 3], 1400);
        assert_eq!((mask.width, mask.data.len()), (0, 0));
    }
}
