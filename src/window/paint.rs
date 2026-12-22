//! Drawing. Direct2D draws by software into a bitmap in memory, and only the parts that changed
//! are drawn and copied to the window. No graphics card is used, so nothing waits for one.

use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::*,
            Gdi::*,
        },
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2};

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

/// The bitmap that has a copy of the whole window.
struct Bitmap {
    dc: HDC,
    handle: HBITMAP,
    before: HGDIOBJ,
    width: i32,
    height: i32,
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.handle.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Surface {
    window: HWND,
    /// Nothing is drawn before they are here.
    pub tools: Option<Tools>,
    bitmap: Option<Bitmap>,
}

/// What Direct2D draws with. It takes long to load, for a program that starts this fast.
pub struct Tools {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
}

// SAFETY: these objects belong to no thread. They only cannot be used by two at the same time, and
// there is one Tools, which is given from one thread to the other.
unsafe impl Send for Tools {}

impl Tools {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                // Sizes are in pixels everywhere: the scale of the monitor is applied before.
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            })?;
            let brush = target.CreateSolidColorBrush(&color(0), None)?;
            let round = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            };
            let round = factory.CreateStrokeStyle(&round, None)?;
            Ok(Self { target, brush, round })
        }
    }
}

impl Surface {
    pub fn new(window: HWND, tools: Option<Tools>) -> Self {
        Self {
            window,
            tools,
            bitmap: None,
        }
    }

    /// True when everything must be drawn again.
    pub fn resize(&mut self, width: i32, height: i32) -> bool {
        if self
            .bitmap
            .as_ref()
            .is_some_and(|b| (b.width, b.height) == (width, height))
        {
            return false;
        }
        self.bitmap = None;
        if width <= 0 || height <= 0 {
            return false;
        }
        unsafe {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(handle) => {
                    let before = SelectObject(dc, handle.into());
                    self.bitmap = Some(Bitmap {
                        dc,
                        handle,
                        before,
                        width,
                        height,
                    });
                }
                Err(_) => {
                    let _ = DeleteDC(dc);
                }
            }
        }
        true
    }

    /// Gives the memory back while the window is minimized.
    pub fn release(&mut self) {
        self.bitmap = None;
    }

    /// Draws one part of the window and copies it there.
    pub fn draw(&self, part: RECT, draw: impl FnOnce(&Canvas)) {
        let (Some(bitmap), Some(Tools { target, brush, round })) = (&self.bitmap, &self.tools) else {
            return;
        };
        unsafe {
            if target.BindDC(bitmap.dc, &part).is_err() {
                return;
            }
            target.BeginDraw();
            target.SetTransform(&Matrix3x2::translation(-part.left as f32, -part.top as f32));
            draw(&Canvas { target, brush, round });
            let _ = target.EndDraw(None, None);
        }
        self.copy(part);
    }

    fn copy(&self, part: RECT) {
        let Some(bitmap) = &self.bitmap else { return };
        unsafe {
            let dc = GetDC(Some(self.window));
            let (width, height) = (part.right - part.left, part.bottom - part.top);
            let _ = BitBlt(
                dc,
                part.left,
                part.top,
                width,
                height,
                Some(bitmap.dc),
                part.left,
                part.top,
                SRCCOPY,
            );
            ReleaseDC(Some(self.window), dc);
        }
    }

    /// Moves what is already drawn in `area` up by `by` pixels, or down when it is negative.
    pub fn shift(&self, area: RECT, by: i32) {
        let Some(bitmap) = &self.bitmap else { return };
        let kept = area.bottom - area.top - by.abs();
        let (from, to) = if by > 0 {
            (area.top + by, area.top)
        } else {
            (area.top, area.top - by)
        };
        unsafe {
            let width = area.right - area.left;
            let _ = BitBlt(
                bitmap.dc,
                area.left,
                to,
                width,
                kept,
                Some(bitmap.dc),
                area.left,
                from,
                SRCCOPY,
            );
        }
        self.copy(RECT {
            top: to,
            bottom: to + kept,
            ..area
        });
    }

    /// Copies the window as it is, for whoever asks Windows for a picture of it.
    pub fn print(&self, dc: HDC) {
        if let Some(b) = &self.bitmap {
            unsafe {
                let _ = BitBlt(dc, 0, 0, b.width, b.height, Some(b.dc), 0, 0, SRCCOPY);
            }
        }
    }
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    let part = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F {
        r: part(16),
        g: part(8),
        b: part(0),
        a: 1.0,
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

fn float(r: RECT) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left as f32,
        top: r.top as f32,
        right: r.right as f32,
        bottom: r.bottom as f32,
    }
}

pub struct Canvas<'a> {
    target: &'a ID2D1DCRenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    round: &'a ID2D1StrokeStyle,
}

impl Canvas<'_> {
    pub fn fill(&self, area: RECT, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            self.target.FillRectangle(&float(area), self.brush);
        }
    }

    pub fn fill_round(&self, area: RECT, radius: f32, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            let shape = D2D1_ROUNDED_RECT {
                rect: float(area),
                radiusX: radius,
                radiusY: radius,
            };
            self.target.FillRoundedRectangle(&shape, self.brush);
        }
    }

    pub fn outline(&self, area: RECT, radius: f32, width: f32, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            let shape = D2D1_ROUNDED_RECT {
                rect: float(area),
                radiusX: radius,
                radiusY: radius,
            };
            self.target.DrawRoundedRectangle(&shape, self.brush, width, None);
        }
    }

    pub fn dot(&self, x: f32, y: f32, radius: f32, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            let shape = D2D1_ELLIPSE {
                point: Vector2 { X: x, Y: y },
                radiusX: radius,
                radiusY: radius,
            };
            self.target.FillEllipse(&shape, self.brush);
        }
    }

    pub fn line(&self, from: (f32, f32), to: (f32, f32), width: f32, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            let point = |(x, y)| Vector2 { X: x, Y: y };
            self.target
                .DrawLine(point(from), point(to), self.brush, width, self.round);
        }
    }

    pub fn layout(&self, x: i32, y: i32, layout: &IDWriteTextLayout, rgb: u32) {
        unsafe {
            self.brush.SetColor(&color(rgb));
            let at = Vector2 {
                X: x as f32,
                Y: y as f32,
            };
            self.target
                .DrawTextLayout(at, layout, self.brush, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }

    /// One row of text inside `area`, as its format says.
    pub fn text(&self, area: RECT, text: &str, format: &IDWriteTextFormat, rgb: u32) {
        let text: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&color(rgb));
            let options = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
            self.target.DrawText(
                &text,
                format,
                &float(area),
                self.brush,
                options,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

pub fn text_format(write: &IDWriteFactory, size: f32, row: i32) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = write.CreateTextFormat(
            w!("Consolas"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        // Every row has the same height, whatever fonts its characters come from.
        let row = row as f32;
        format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, row, (row * 0.72).round())?;
        let probe = write.CreateTextLayout(&[b' ' as u16; 4], &format, 1000.0, 1000.0)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        probe.GetMetrics(&mut metrics)?;
        format.SetIncrementalTabStop(metrics.widthIncludingTrailingWhitespace)?;
        Ok(format)
    }
}

pub fn label_format(write: &IDWriteFactory, size: f32, right: bool) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = write.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        if right {
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
        let sign = write.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            ..Default::default()
        };
        format.SetTrimming(&trimming, &sign)?;
        Ok(format)
    }
}
