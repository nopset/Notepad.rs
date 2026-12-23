//! Drawing, by the processor alone. DirectWrite draws the text and this file the shapes, in a
//! bitmap that has a strip of the window. Each strip goes to the window when it is ready, so there
//! is no copy of the whole window in memory, and nothing waits for a graphics card.

use notepad_rs::session::Font;
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    slice,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectWrite::*, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

/// The icon of the program in one size, in pixels.
pub struct Icon {
    icon: HICON,
    pub size: i32,
}

impl Icon {
    pub fn new(size: i32) -> Result<Self> {
        unsafe {
            let program = GetModuleHandleW(None)?;
            let icon = LoadImageW(
                Some(program.into()),
                PCWSTR(1 as _),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            )?;
            Ok(Self {
                icon: HICON(icon.0),
                size,
            })
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.icon);
        }
    }
}

pub struct Theme {
    pub paper: u32,
    pub bar: u32,
    pub ink: u32,
    pub soft: u32,
    pub hover: u32,
    pub rust: u32,
    pub selection: u32,
}

pub const LIGHT: Theme = Theme {
    paper: 0xFFFFFF,
    bar: 0xF3F3F3,
    ink: 0x1B1B1B,
    soft: 0x666666,
    hover: 0xE3E3E3,
    rust: 0xB7410E,
    selection: 0xF4C9B5,
};

pub const DARK: Theme = Theme {
    paper: 0x1E1E1E,
    bar: 0x282828,
    ink: 0xE8E8E8,
    soft: 0xA3A3A3,
    hover: 0x3A3A3A,
    rust: 0xF0824F,
    selection: 0x7A3517,
};

/// Rows of pixels in a strip.
const ROWS: i32 = 96;

thread_local! {
    /// One for all windows, as wide as the widest that was drawn.
    static STRIP: RefCell<Option<Strip>> = const { RefCell::new(None) };
}

struct Strip {
    write: IDWriteFactory,
    text: ComObject<Text>,
    dc: HDC,
    pixels: *mut u32,
    width: i32,
}

impl Strip {
    fn new(write: &IDWriteFactory, width: i32) -> Result<Self> {
        unsafe {
            let target = write
                .GetGdiInterop()?
                .CreateBitmapRenderTarget(None, width as u32, ROWS as u32)?;
            // Sizes are in pixels everywhere: the scale of the monitor is applied before.
            target.SetPixelsPerDip(1.0)?;
            let params = smoothing(write, &target)?;
            let dc = target.GetMemoryDC();
            let mut bitmap = DIBSECTION::default();
            let size = size_of::<DIBSECTION>() as i32;
            let found = GetObjectW(GetCurrentObject(dc, OBJ_BITMAP), size, Some((&raw mut bitmap).cast()));
            if found != size || bitmap.dsBm.bmBitsPixel != 32 || bitmap.dsBm.bmWidthBytes != width * 4 {
                return Err(E_UNEXPECTED.into());
            }
            Ok(Self {
                write: write.clone(),
                text: ComObject::new(Text {
                    target,
                    params,
                    colors: write.cast().ok(),
                    ink: Cell::new(0),
                    size: Cell::new((0.0, 0.0)),
                    tall: Cell::new(false),
                }),
                dc,
                pixels: bitmap.dsBm.bmBits.cast(),
                width,
            })
        }
    }
}

/// The rectangles that `BeginPaint` gave to draw, instead of the one around all of them. Other
/// programs may mark more at any time, so asking the window before would miss some.
pub fn marked(dc: HDC, around: RECT) -> Vec<RECT> {
    let mut parts = Vec::new();
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        let mut first = RECT::default();
        // It comes in places of the screen.
        if GetRandomRgn(dc, region, SYSRGN as i32) == 1
            && GetRgnBox(region, &mut first) != RGN_ERROR
            && first.right - first.left == around.right - around.left
            && first.bottom - first.top == around.bottom - around.top
        {
            OffsetRgn(region, around.left - first.left, around.top - first.top);
            let size = GetRegionData(region, 0, None);
            let mut data = vec![0u64; (size as usize).div_ceil(8)];
            if size > 0 && GetRegionData(region, size, Some(data.as_mut_ptr().cast())) == size {
                let header = &*data.as_ptr().cast::<RGNDATAHEADER>();
                let first = data.as_ptr().cast::<u8>().add(header.dwSize as usize).cast::<RECT>();
                parts.extend_from_slice(slice::from_raw_parts(first, header.nCount as usize));
            }
        }
        let _ = DeleteObject(region.into());
    }
    if parts.is_empty() {
        parts.push(around);
    }
    parts
}

/// How letters are drawn, as the user chose in Windows: with the colors of each pixel, in shades of
/// one color, or without smooth edges.
fn smoothing(write: &IDWriteFactory, target: &IDWriteBitmapRenderTarget) -> Result<IDWriteRenderingParams> {
    let ask = |what: SYSTEM_PARAMETERS_INFO_ACTION, otherwise: u32| {
        let mut value = otherwise;
        let _ = unsafe { SystemParametersInfoW(what, 0, Some((&raw mut value).cast()), Default::default()) };
        value
    };
    let smooth = ask(SPI_GETFONTSMOOTHING, 1) != 0;
    unsafe {
        let params = write.CreateRenderingParams()?;
        if smooth && ask(SPI_GETFONTSMOOTHINGTYPE, FE_FONTSMOOTHINGCLEARTYPE) == FE_FONTSMOOTHINGCLEARTYPE {
            return Ok(params);
        }
        if let Ok(target) = target.cast::<IDWriteBitmapRenderTarget1>() {
            target.SetTextAntialiasMode(DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE)?;
        }
        if smooth {
            return Ok(params);
        }
        let (gamma, contrast) = (params.GetGamma(), params.GetEnhancedContrast());
        write.CreateCustomRenderingParams(
            gamma,
            contrast,
            0.0,
            DWRITE_PIXEL_GEOMETRY_FLAT,
            DWRITE_RENDERING_MODE_ALIASED,
        )
    }
}

/// Draws a part of a window. `draw` runs once for each strip, always with the places of the window.
pub fn draw(write: &IDWriteFactory, dc: HDC, part: RECT, draw: impl Fn(&Canvas)) {
    let width = part.right - part.left;
    if width <= 0 || part.top >= part.bottom {
        return;
    }
    STRIP.with_borrow_mut(|strip| {
        if strip.as_ref().is_none_or(|strip| strip.width < width) {
            *strip = Strip::new(write, width).ok();
        }
        let Some(strip) = strip else { return };
        let mut top = part.top;
        while top < part.bottom {
            let bottom = (top + ROWS).min(part.bottom);
            let area = RECT { top, bottom, ..part };
            strip.text.size.set((width as f32, (bottom - top) as f32));
            draw(&Canvas { strip, area });
            unsafe {
                let _ = BitBlt(dc, part.left, top, width, bottom - top, Some(strip.dc), 0, 0, SRCCOPY);
                // The next strip is drawn without GDI, which may still have this one to copy.
                let _ = GdiFlush();
            }
            top = bottom;
        }
    });
}

/// Gives the memory back until something is drawn again. DirectWrite also has to go before the
/// program ends, while its library is still loaded.
pub fn release() {
    STRIP.take();
}

/// Receives the text of a layout, in runs of one font each.
#[implement(IDWriteTextRenderer)]
struct Text {
    target: IDWriteBitmapRenderTarget,
    params: IDWriteRenderingParams,
    /// Draws emoji in color, from Windows 8.1 on.
    colors: Option<IDWriteFactory2>,
    ink: Cell<u32>,
    /// Of what is in the strip now.
    size: Cell<(f32, f32)>,
    /// The ink of the text may go far from its row.
    tall: Cell<bool>,
}

impl Text {
    fn run(&self, x: f32, y: f32, mode: DWRITE_MEASURING_MODE, run: &DWRITE_GLYPH_RUN, rgb: u32) -> Result<()> {
        let ink = COLORREF((rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16);
        unsafe { self.target.DrawGlyphRun(x, y, mode, run, &self.params, ink, None) }
    }

    /// The part of a run that is in view, and where it starts. A line that is not wrapped goes far
    /// past the side of the window.
    fn in_view(&self, x: f32, run: &DWRITE_GLYPH_RUN) -> (f32, DWRITE_GLYPH_RUN) {
        // SAFETY: the copy does not own the font, and is gone before the run is.
        let mut part = unsafe { std::ptr::read(run) };
        if run.glyphCount > 256 && run.bidiLevel.is_multiple_of(2) && !run.glyphAdvances.is_null() {
            let advances = unsafe { slice::from_raw_parts(run.glyphAdvances, run.glyphCount as usize) };
            // A sign may be drawn past its own place.
            let past = run.fontEmSize * 2.0;
            let (mut start, mut first) = (x, 0);
            while first < advances.len() && start + advances[first] < -past {
                start += advances[first];
                first += 1;
            }
            let (mut end, mut last) = (start, first);
            while last < advances.len() && end < self.size.get().0 + past {
                end += advances[last];
                last += 1;
            }
            unsafe {
                part.glyphIndices = part.glyphIndices.add(first);
                part.glyphAdvances = part.glyphAdvances.add(first);
                if !part.glyphOffsets.is_null() {
                    part.glyphOffsets = part.glyphOffsets.add(first);
                }
            }
            part.glyphCount = (last - first) as u32;
            return (start, part);
        }
        (x, part)
    }
}

impl IDWritePixelSnapping_Impl for Text_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        Ok(false.into())
    }

    fn GetCurrentTransform(&self, _: *const c_void, transform: *mut DWRITE_MATRIX) -> Result<()> {
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m22: 1.0,
                ..Default::default()
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Text_Impl {
    fn DrawGlyphRun(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        _: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        // SAFETY: DirectWrite gives a run that stays until this returns.
        let run = unsafe { &*run };
        let near = run.fontEmSize * 2.0;
        if !self.tall.get() && (y < -near || y > self.size.get().1 + near) {
            return Ok(()); // a row of a long line that is in another strip
        }
        let (x, run) = self.in_view(x, run);
        let face = run
            .fontFace
            .as_ref()
            .and_then(|face| face.cast::<IDWriteFontFace2>().ok());
        if let (Some(colors), Some(true)) = (&self.colors, face.map(|face| unsafe { face.IsColorFont() }.as_bool()))
            && let Ok(layers) = unsafe { colors.TranslateColorGlyphRun(x, y, &run, None, mode, None, 0) }
        {
            // Each color of the signs is a run of its own.
            while unsafe { layers.MoveNext()? }.as_bool() {
                let layer = unsafe { &*layers.GetCurrentRun()? };
                let part = |value: f32| (value * 255.0).round() as u32;
                let DWRITE_COLOR_F { r, g, b, .. } = layer.runColor;
                let rgb = if layer.paletteIndex == 0xFFFF {
                    self.ink.get()
                } else {
                    part(r) << 16 | part(g) << 8 | part(b)
                };
                self.run(layer.baselineOriginX, layer.baselineOriginY, mode, &layer.glyphRun, rgb)?;
            }
            return Ok(());
        }
        self.run(x, y, mode, &run, self.ink.get())
    }

    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        Ok(())
    }

    /// The three dots at the end of a name that does not fit.
    fn DrawInlineObject(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        object: Ref<IDWriteInlineObject>,
        sideways: BOOL,
        to_the_left: BOOL,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        let ours: IDWriteTextRenderer = self.to_interface();
        unsafe {
            object
                .ok()?
                .Draw(None, &ours, x, y, sideways.as_bool(), to_the_left.as_bool(), None)
        }
    }
}

pub fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn mix(below: u32, above: u32, cover: f32) -> u32 {
    let part = |shift: u32| {
        let (below, above) = ((below >> shift & 0xFF) as f32, (above >> shift & 0xFF) as f32);
        ((below + (above - below) * cover).round() as u32) << shift
    };
    part(16) | part(8) | part(0)
}

/// The strip that is being drawn, with the places of the window.
pub struct Canvas<'a> {
    strip: &'a Strip,
    pub area: RECT,
}

impl Canvas<'_> {
    pub fn shows(&self, area: RECT) -> bool {
        let ours = self.area;
        area.left < ours.right && area.right > ours.left && area.top < ours.bottom && area.bottom > ours.top
    }

    /// The pixels of `area` that are in the strip, row by row, each with the place of its first one.
    fn rows(&self, area: RECT, mut paint: impl FnMut(i32, i32, &mut [u32])) {
        let ours = self.area;
        let (left, right) = (area.left.max(ours.left), area.right.min(ours.right));
        if left >= right {
            return;
        }
        for y in area.top.max(ours.top)..area.bottom.min(ours.bottom) {
            let first = (y - ours.top) * self.strip.width + left - ours.left;
            // SAFETY: the strip has the size of `ours` or more, and nothing else uses it now.
            let row = unsafe {
                let first = self.strip.pixels.add(first as usize);
                slice::from_raw_parts_mut(first, (right - left) as usize)
            };
            paint(left, y, row);
        }
    }

    pub fn fill(&self, area: RECT, rgb: u32) {
        self.rows(area, |_, _, row| row.fill(rgb));
    }

    /// Colors each pixel by how much of it is inside a shape. `distance` is how far a point is
    /// from the edge, and is negative inside.
    fn shape(&self, around: RECT, rgb: u32, distance: impl Fn(f32, f32) -> f32) {
        self.rows(around, |left, y, row| {
            for (x, pixel) in (left..).zip(row) {
                let cover = 0.5 - distance(x as f32 + 0.5, y as f32 + 0.5);
                if cover >= 1.0 {
                    *pixel = rgb;
                } else if cover > 0.0 {
                    *pixel = mix(*pixel, rgb, cover);
                }
            }
        });
    }

    pub fn fill_round(&self, area: RECT, radius: f32, rgb: u32) {
        self.shape(area, rgb, round_box(area, radius));
    }

    pub fn outline(&self, area: RECT, radius: f32, width: f32, rgb: u32) {
        let edge = round_box(area, radius);
        let past = width.ceil() as i32;
        let around = rect(area.left - past, area.top - past, area.right + past, area.bottom + past);
        self.shape(around, rgb, |x, y| edge(x, y).abs() - width / 2.0);
    }

    pub fn dot(&self, x: f32, y: f32, radius: f32, rgb: u32) {
        self.line((x, y), (x, y), radius * 2.0, rgb);
    }

    /// A line with round ends.
    pub fn line(&self, from: (f32, f32), to: (f32, f32), width: f32, rgb: u32) {
        let past = width / 2.0 + 1.0;
        let around = rect(
            (from.0.min(to.0) - past).floor() as i32,
            (from.1.min(to.1) - past).floor() as i32,
            (from.0.max(to.0) + past).ceil() as i32,
            (from.1.max(to.1) + past).ceil() as i32,
        );
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).max(f32::MIN_POSITIVE);
        self.shape(around, rgb, |x, y| {
            let (x, y) = (x - from.0, y - from.1);
            // The nearest point of the line.
            let along = ((x * dx + y * dy) / length).clamp(0.0, 1.0);
            (x - dx * along).hypot(y - dy * along) - width / 2.0
        });
    }

    pub fn icon(&self, x: i32, y: i32, icon: &Icon) {
        let size = icon.size;
        if !self.shows(rect(x, y, x + size, y + size)) {
            return;
        }
        unsafe {
            let (x, y) = (x - self.area.left, y - self.area.top);
            let _ = DrawIconEx(self.strip.dc, x, y, icon.icon, size, size, 0, None, DI_NORMAL);
            // What comes next is drawn without GDI.
            let _ = GdiFlush();
        }
    }

    pub fn layout(&self, x: i32, y: i32, layout: &IDWriteTextLayout, rgb: u32, tall: bool) {
        self.strip.text.ink.set(rgb);
        self.strip.text.tall.set(tall);
        let text: IDWriteTextRenderer = self.strip.text.to_interface();
        let (x, y) = ((x - self.area.left) as f32, (y - self.area.top) as f32);
        unsafe {
            let _ = layout.Draw(None, &text, x, y);
        }
    }

    /// One row of text inside `area`, as its format says.
    pub fn text(&self, area: RECT, text: &str, format: &IDWriteTextFormat, rgb: u32) {
        if !self.shows(area) {
            return;
        }
        let text: Vec<u16> = text.encode_utf16().collect();
        let (width, height) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
        if let Ok(layout) = unsafe { self.strip.write.CreateTextLayout(&text, format, width, height) } {
            self.layout(area.left, area.top, &layout, rgb, false);
        }
    }
}

/// How far a point is from the edge of a box with round corners.
fn round_box(area: RECT, radius: f32) -> impl Fn(f32, f32) -> f32 {
    let half = (
        (area.right - area.left) as f32 / 2.0,
        (area.bottom - area.top) as f32 / 2.0,
    );
    let middle = (area.left as f32 + half.0, area.top as f32 + half.1);
    let radius = radius.min(half.0).min(half.1);
    move |x, y| {
        let (x, y) = (
            (x - middle.0).abs() - half.0 + radius,
            (y - middle.1).abs() - half.1 + radius,
        );
        x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius
    }
}

fn format(write: &IDWriteFactory, name: &HSTRING, weight: u16, size: f32) -> Result<IDWriteTextFormat> {
    unsafe {
        write.CreateTextFormat(
            name,
            None,
            DWRITE_FONT_WEIGHT(weight.into()),
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )
    }
}

/// How far a font goes above the line that its letters stand on and below it, in parts of its size.
fn extent(write: &IDWriteFactory, font: &Font) -> Option<(f32, f32)> {
    unsafe {
        let (mut fonts, mut place, mut found) = (None, 0, BOOL(0));
        write.GetSystemFontCollection(&mut fonts, false).ok()?;
        let fonts = fonts?;
        fonts
            .FindFamilyName(&HSTRING::from(&font.name), &mut place, &mut found)
            .ok()?;
        let family = found.as_bool().then(|| fonts.GetFontFamily(place).ok())??;
        let (weight, stretch) = (DWRITE_FONT_WEIGHT(font.weight.into()), DWRITE_FONT_STRETCH_NORMAL);
        let one = family.GetFirstMatchingFont(weight, stretch, DWRITE_FONT_STYLE_NORMAL);
        let mut metrics = DWRITE_FONT_METRICS::default();
        one.ok()?.GetMetrics(&mut metrics);
        let part = |size: u16| f32::from(size) / f32::from(metrics.designUnitsPerEm.max(1));
        Some((part(metrics.ascent), part(metrics.descent)))
    }
}

/// How the text is written.
pub struct Letters {
    /// The font that is used, which is not the chosen one when that is not installed any more.
    pub font: Font,
    pub format: IDWriteTextFormat,
    /// The height of all rows, whatever fonts their characters come from.
    pub row: i32,
    /// The width of a digit.
    pub digit: f32,
}

impl Letters {
    /// Rows are `row` pixels high, or more when the font needs it.
    pub fn new(write: &IDWriteFactory, font: &Font, size: f32, row: i32) -> Result<Self> {
        Self::of(write, font, size, row).or_else(|_| Self::of(write, &Font::default(), size, row))
    }

    fn of(write: &IDWriteFactory, font: &Font, size: f32, row: i32) -> Result<Self> {
        // Without the usual font, Windows finds another one by itself.
        let usual = || (*font == Font::default()).then_some((0.92, 0.25));
        let (up, down) = extent(write, font).or_else(usual).ok_or(E_INVALIDARG)?;
        let (up, down) = (up * size, down * size);
        let row = row.max((up + down).ceil() as i32);
        let format = format(write, &HSTRING::from(&font.name), font.weight, size)?;
        let base = ((row as f32 - up - down) / 2.0 + up).round();
        unsafe {
            format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, row as f32, base)?;
            let probe = write.CreateTextLayout(&[b'0' as u16; 4], &format, 10_000.0, 1000.0)?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            probe.GetMetrics(&mut metrics)?;
            let four = metrics.width.max(4.0);
            format.SetIncrementalTabStop(four)?;
            Ok(Self {
                font: font.clone(),
                format,
                row,
                digit: four / 4.0,
            })
        }
    }
}

/// For the words of the program, each in the middle of its place.
pub fn label_format(write: &IDWriteFactory, size: f32) -> Result<IDWriteTextFormat> {
    let format = format(write, h!("Segoe UI"), 400, size)?;
    unsafe { format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)? };
    one_row(write, format)
}

/// For names in letters of any font, which stand on the same line in rows of this height.
pub fn name_format(write: &IDWriteFactory, font: &Font, size: f32, row: f32) -> Result<IDWriteTextFormat> {
    let format = format(write, &HSTRING::from(&font.name), font.weight, size)?;
    let base = (row / 2.0 + size * 0.36).round();
    unsafe { format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, row, base)? };
    one_row(write, format)
}

/// Text that does not fit ends with three dots.
fn one_row(write: &IDWriteFactory, format: IDWriteTextFormat) -> Result<IDWriteTextFormat> {
    unsafe {
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let sign = write.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        format.SetTrimming(&trimming, &sign)?;
        Ok(format)
    }
}
