// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Subpixel text, from a rasterized stem to the pixels.

use super::*;
use crate::draw_functions::{LineCommand, blend_lcd_xrgb, supports_subpixel_text};
use crate::fonts::smoothing::{self, LcdMask, Rendering, StripeOrder};
use alloc::vec::Vec;
use i_slint_core::graphics::Rgb8Pixel;
use zeno::{Command, Point};

const SIZE: PhysicalSize = PhysicalSize::new(32, 12);
const BACKGROUND: Rgb8Pixel = Rgb8Pixel::new(32, 32, 32);

fn rectangle(x: f32, y: f32, width: f32, height: f32) -> [Command; 5] {
    [
        Command::MoveTo(Point::new(x, y)),
        Command::LineTo(Point::new(x + width, y)),
        Command::LineTo(Point::new(x + width, y + height)),
        Command::LineTo(Point::new(x, y + height)),
        Command::Close,
    ]
}

/// Two slanted-off stems as the glyph rasterizer would give them: three samples per pixel.
fn glyph(order: StripeOrder) -> (LcdMask, usize) {
    let mut path = Vec::from(rectangle(1.4 * 3., 0., 1.3 * 3., 8.));
    path.extend(rectangle(6.8 * 3., 0., 2.1 * 3., 8.));
    let (mask, placement) = zeno::Mask::new(&path[..]).render();
    let width = placement.width as usize;
    let mask = smoothing::filter_lcd(&mask, width, placement.left, order, [7; 3], 1200);
    (mask, placement.height as usize)
}

const GLYPH_X: i16 = 5;
const GLYPH_Y: i16 = 2;

/// The glyph at (`GLYPH_X`, `GLYPH_Y`), clipped to `clip`, the way `draw_glyph_run` does it.
fn clipped_glyph(clip: PhysicalRect, color: Color) -> Option<(PhysicalRect, LcdGlyphTexture)> {
    let (mask, height) = glyph(StripeOrder::Rgb);
    let origin = PhysicalPoint::new(GLYPH_X + mask.left as i16, GLYPH_Y);
    let rect = PhysicalRect::new(origin, PhysicalSize::new(mask.width as i16, height as i16));
    let clipped = clip.intersection(&rect)?;
    let skip = (clipped.origin - rect.origin).cast::<usize>();
    let texture = LcdGlyphTexture::new(mask.data.into(), mask.width, (skip.x, skip.y), color);
    Some((clipped, texture))
}

/// Fills the dirty `region` with the background and draws the glyph into it.
fn draw(
    data: &mut [Rgb8Pixel],
    region: &[PhysicalRect],
    clip: PhysicalRect,
    rounded: &[RoundedClip],
    color: Color,
) {
    for r in region {
        for y in r.y_range() {
            let line = &mut data[y as usize * SIZE.width as usize..];
            line[r.min_x() as usize..r.max_x() as usize].fill(BACKGROUND);
        }
    }
    let mut rectangles = [euclid::Box2D::default(); PHYSICAL_REGION_MAX_SIZE];
    for (r, dst) in region.iter().zip(rectangles.iter_mut()) {
        *dst = r.to_box2d();
    }
    let mut buffer = TargetPixelSlice { data, pixel_stride: SIZE.width as usize };
    let mut processor = RenderToBuffer {
        buffer: &mut buffer,
        dirty_range_cache: Vec::new(),
        dirty_region: PhysicalRegion { rectangles, count: region.len() },
        scale_factor: ScaleFactor::new(1.),
        clips: Vec::new(),
    };
    let (geometry, texture) = clipped_glyph(clip, color).unwrap();
    processor.process_shared_buffer(geometry, BufferedTexture::Lcd(texture), rounded);
}

fn frame(clip: PhysicalRect, color: Color) -> Vec<Rgb8Pixel> {
    let mut data = alloc::vec![BACKGROUND; SIZE.area() as usize];
    draw(&mut data, &[PhysicalRect::from_size(SIZE)], clip, &[], color);
    data
}

fn position(index: usize) -> PhysicalPoint {
    let width = SIZE.width as usize;
    PhysicalPoint::new((index % width) as i16, (index / width) as i16)
}

fn white() -> Color {
    Color::from_rgb_u8(255, 255, 255)
}

#[test]
fn each_channel_has_its_own_coverage() {
    let mut pixel = Rgb8Pixel::new(0, 0, 0);
    pixel.blend_lcd(white(), [255, 128, 0]);
    assert_eq!(pixel, Rgb8Pixel::new(255, 128, 0));

    // Partial opacity scales every channel's coverage.
    let mut pixel = Rgb8Pixel::new(10, 20, 30);
    pixel.blend_lcd(Color::from_argb_u8(128, 210, 220, 230), [255, 255, 0]);
    assert_eq!(pixel, Rgb8Pixel::new(110, 120, 30));

    let lit = frame(PhysicalRect::from_size(SIZE), white());
    assert!(lit.iter().any(|p| p.r != p.b), "a stem's edges differ between channels");
}

#[test]
fn types_that_can_show_subpixel_text() {
    assert!(supports_subpixel_text::<Rgb8Pixel>());
    assert!(supports_subpixel_text::<Rgb565Pixel>());
    assert!(!supports_subpixel_text::<PremultipliedRgbaColor>());

    // The layout of the winit backend's pixel, under another name.
    #[derive(Clone, Copy)]
    struct LookAlike(u32);
    impl TargetPixel for LookAlike {
        fn blend(&mut self, _: PremultipliedRgbaColor) {
            self.0 = 0;
        }
        fn from_rgb(r: u8, g: u8, b: u8) -> Self {
            Self(u32::from_be_bytes([0xff, r, g, b]))
        }
    }
    assert!(!supports_subpixel_text::<LookAlike>());
}

#[test]
fn packed_pixels_blend_like_rgb8() {
    let color = Color::from_argb_u8(200, 250, 120, 10);
    let coverage = [[0; 3], [255, 128, 3], [9, 200, 255]];
    let mut packed = [0xff203040; 3];
    blend_lcd_xrgb(&mut packed, color, &coverage);
    for (packed, coverage) in packed.into_iter().zip(coverage) {
        let mut rgb = Rgb8Pixel::new(0x20, 0x30, 0x40);
        rgb.blend_lcd(color, coverage);
        assert_eq!(packed.to_be_bytes(), [0xff, rgb.r, rgb.g, rgb.b]);
    }
}

#[test]
fn alpha_pixels_get_one_coverage() {
    let mut pixel = PremultipliedRgbaColor::background();
    pixel.blend_lcd(white(), [255, 90, 0]);
    assert_eq!((pixel.red, pixel.green, pixel.blue), (pixel.alpha, pixel.alpha, pixel.alpha));
    assert_eq!(pixel.alpha, 115);
}

#[test]
fn cleartype_off_covers_all_channels_alike() {
    let lcd = smoothing::lcd_eligible(None, true, RenderingRotation::NoRotation, false, false, 13);
    let Rendering::Gray(tone) = Rendering::for_text([255; 3], lcd) else { panic!("not gray") };
    let (mut coverage, _) = zeno::Mask::new(&rectangle(1.4, 0., 2.3, 3.)[..]).render();
    smoothing::correct_gray(&mut coverage, tone, 1200);
    assert!(coverage.iter().any(|c| *c > 0 && *c < 255));
    for c in coverage {
        let mut pixel = BACKGROUND;
        pixel.blend(Color::from_argb_u8(c, 255, 255, 255).into());
        assert!(pixel.r == pixel.g && pixel.g == pixel.b);
    }
}

#[test]
fn clipping_cuts_left_and_right() {
    let screen = PhysicalRect::from_size(SIZE);
    let full = frame(screen, white());
    // Cuts through both stems, and through the top rows.
    let clip = euclid::rect(7, 4, 6, 20);
    let clipped = frame(clip, white());
    let mut lit = 0;
    for (i, (clipped, full)) in clipped.iter().zip(&full).enumerate() {
        if clip.contains(position(i)) {
            assert_eq!(clipped, full, "{:?}", position(i));
            lit += (*full != BACKGROUND) as usize;
        } else {
            assert_eq!(*clipped, BACKGROUND, "{:?}", position(i));
        }
    }
    assert!(lit > 10);
}

#[test]
fn redrawing_dirty_regions_matches_a_full_redraw() {
    let screen = PhysicalRect::from_size(SIZE);
    let color = Color::from_argb_u8(180, 255, 200, 40);
    let full = frame(screen, color);
    let mut data = full.clone();
    // Regions whose edges go through the stems and their fringes, redrawn repeatedly.
    let region = [euclid::rect(6, 0, 2, 7), euclid::rect(12, 3, 3, 9)];
    for _ in 0..3 {
        draw(&mut data, &region, screen, &[], color);
        assert!(data == full);
    }
}

#[test]
fn a_rounded_clip_only_grays_its_edge() {
    let screen = PhysicalRect::from_size(SIZE);
    let full = frame(screen, white());
    let rounded = [RoundedClip {
        rect: euclid::rect(6, 2, 12, 8),
        radius: PhysicalBorderRadius::new_uniform(4),
    }];
    let mut data = alloc::vec![BACKGROUND; SIZE.area() as usize];
    let clip = rounded[0].rect;
    draw(&mut data, &[screen], clip, &rounded, white());
    // Between the corners the glyph is untouched.
    let middle = euclid::rect(10, 2, 4, 8);
    for (i, (a, b)) in data.iter().zip(&full).enumerate() {
        if middle.contains(position(i)) {
            assert_eq!(a, b, "{:?}", position(i));
        } else if !clip.contains(position(i)) {
            assert_eq!(*a, BACKGROUND, "{:?}", position(i));
        }
    }
}

/// The line-by-line renderer draws a line in pieces.
#[test]
fn a_line_does_not_depend_on_its_split() {
    let (rect, texture) = clipped_glyph(PhysicalRect::from_size(SIZE), white()).unwrap();
    let width = rect.size.width as usize;
    for line in rect.y_range() {
        let line = PhysicalLength::new(line);
        let mut whole = alloc::vec![BACKGROUND; width];
        texture.draw_line(&rect, line, &mut whole, 0, 0);
        for split in 1..width {
            let mut pieces = alloc::vec![BACKGROUND; width];
            let (left, right) = pieces.split_at_mut(split);
            texture.draw_line(&rect, line, left, 0, (width - split) as i16);
            texture.draw_line(&rect, line, right, split as i16, 0);
            assert!(pieces == whole, "split at {split}");
        }
    }
}

/// Why the glyphs are rasterized three times as wide instead.
#[test]
fn zeno_subpixel_format_is_not_a_third_of_a_pixel_per_channel() {
    let (mask, placement) =
        zeno::Mask::new(&rectangle(0., 0., 1., 1.)[..]).format(zeno::Format::Subpixel).render();
    // One covered pixel: three whole-pixel masks, moved 0.3 px, in four bytes.
    assert_eq!(mask.len(), (placement.width * placement.height) as usize * 4);
    let pixel = &mask[(-placement.left) as usize * 4..][..3];
    assert!(pixel[1] == 255 && (170..190).contains(&pixel[0]) && (170..190).contains(&pixel[2]));
}
