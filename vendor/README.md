# Vendored crates

## i-slint-renderer-software 1.19.1

The software renderer of [Slint](https://slint.dev), copied from crates.io and patched so that
text looks like it does in native Windows apps. The root `Cargo.toml` uses it through
`[patch.crates-io]` and excludes it from the workspace. It has no code specific to this app, so the
directory can be copied into another Slint app as it is.

### Why

The original rasterizes glyphs as unhinted grayscale coverage and blends it linearly. Next to
ClearType text that looks soft, and the weight is off (more so for dark text than for light).

### License

Copyright © SixtyFPS GmbH. `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR
LicenseRef-Slint-Software-3.0` (GPL, royalty-free or commercial). The notices in the files are
kept, and the license texts are in the crate's `LICENSES/`.

**Modified in December 2026** (first for SimpleBrowser), as listed below. The changes are under the same
licenses. The contrast correction is ported from
[Windows Terminal](https://github.com/microsoft/terminal) (MIT, Copyright © Microsoft Corporation,
see `LICENSES/MIT-Windows-Terminal.txt`). The LCD filter uses the weights of FreeType's default
filter.

### What changed

- **Subpixel text.** Outlines are rasterized three times as wide and filtered with a 5-tap FIR
  filter into red, green and blue coverage, each blended on its own (`fonts/smoothing.rs`).
- **Contrast correction** of coverage by text color, as DirectWrite does for linear blending, for
  both subpixel and grayscale text.
- **Vertical hinting** up to 40 px. Advances and layout are the same as before.
- **Windows settings**, read once: subpixel only with ClearType on, the panel's RGB or BGR order,
  and the ClearType contrast as the gamma.
- **Grayscale** remains for: ClearType off, other systems, rotated screens, rotated, scaled or
  skewed text, strokes, text above 40 physical pixels, windows without an opaque background, and
  pixel types other than those below. Color glyphs are drawn as before.
- **Dirty regions** grow by a pixel to each side when subpixel text is possible, as the filter
  reaches past a glyph's box.
- **`TargetPixel`** has two new items with defaults, `SUBPIXEL_TEXT` and `blend_lcd`. `Rgb8Pixel`
  and both RGB565 types opt in.
- Tests in `subpixel_tests.rs` and `fonts/smoothing.rs`.

The winit backend draws into a private pixel type that can't opt in. It is recognized by its type
name and layout (`SOFTBUFFER_PIXEL` in `draw_functions.rs`).

### Test

```sh
cargo test --manifest-path vendor/i-slint-renderer-software/Cargo.toml --target-dir target/vendor-test
```

### Update

The version must be the one `slint` resolves to. With any other, Cargo only warns that the patch
was not used, and the app silently gets the original renderer.

1. Commit the new crate, unchanged, over this directory.
2. Re-apply the changes: the diff from the previous "Vendor the Slint ... software renderer"
   commit to the last commit before the update, limited to this directory.
3. Check that the winit backend still has
   `#[repr(transparent)] struct SoftBufferPixel(u32)` with `0xAARRGGBB` in `renderer/sw.rs`. If it
   moved or changed, update `SOFTBUFFER_PIXEL`; otherwise text quietly turns grayscale.
4. Run the tests and look at the app.
