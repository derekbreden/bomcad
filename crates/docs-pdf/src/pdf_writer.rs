//! Pure-Rust PDF 1.7 + PDF/A-3b multi-page document writer, vector QR & Code128B renderer,
//! and real PDF embedded-XML parser.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;
use std::io::{Read, Write};

use bomcad_erp_core::CompanyBranding;
use chrono::{DateTime, Utc};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use qrcode::{Color as QrColor, EcLevel, QrCode};

use crate::{PdfError, PdfResult};

/// BOMCAD industrial teal accent (`#007A76`).
pub const TEAL_ACCENT: Color = Color::from_rgb8(0x00, 0x7A, 0x76);
pub const TEAL_LIGHT_BG: Color = Color::from_rgb8(0xEE, 0xF5, 0xF4);
pub const TEAL_BADGE_BG: Color = Color::from_rgb8(0xCC, 0xFB, 0xF1);
pub const SLATE_DARK: Color = Color::from_rgb8(0x11, 0x18, 0x27);
pub const SLATE_MUTED: Color = Color::from_rgb8(0x4B, 0x55, 0x63);
pub const BORDER_LIGHT: Color = Color::from_rgb8(0xCB, 0xD5, 0xE1);
pub const ZEBRA_BG: Color = Color::from_rgb8(0xF8, 0xFA, 0xFC);
pub const WHITE: Color = Color::from_rgb8(0xFF, 0xFF, 0xFF);
pub const BLACK: Color = Color::from_rgb8(0x00, 0x00, 0x00);

const MARGIN_X: f64 = 36.0;
const MARGIN_TOP: f64 = 36.0;
const FOOTER_HEIGHT: f64 = 34.0;
const MARGIN_BOTTOM: f64 = 48.0;

/// Standard paper sizes in PDF points (`1 pt = 1/72 inch`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PageSize {
    /// US Letter (`612 x 792 pt`, `8.5 x 11 in`).
    Letter,
    /// ISO A4 (`595.28 x 841.89 pt`, `210 x 297 mm`).
    A4,
}

impl PageSize {
    pub const fn width(self) -> f64 {
        match self {
            Self::Letter => 612.0,
            Self::A4 => 595.28,
        }
    }

    pub const fn height(self) -> f64 {
        match self {
            Self::Letter => 792.0,
            Self::A4 => 841.89,
        }
    }
}

/// RGB color in normalized `[0.0, 1.0]` PDF DeviceRGB coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl Color {
    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f64 / 255.0,
            g: g as f64 / 255.0,
            b: b as f64 / 255.0,
        }
    }
}

/// Built-in PDF Base-14 Type1 fonts configured with WinAnsiEncoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Helvetica,
    HelveticaBold,
    Courier,
}

impl Font {
    pub const fn pdf_name(self) -> &'static str {
        match self {
            Self::Helvetica => "/F1",
            Self::HelveticaBold => "/F2",
            Self::Courier => "/F3",
        }
    }
}

/// Text alignment inside columns and boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The EPC069-12 code a banking app reads to fill in a SEPA credit transfer: the only kind of
/// code a document prints besides the barcode of its own number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SepaTransferCode {
    payload: String,
}

impl SepaTransferCode {
    /// `amount` is in `currency_code` (ISO 4217); `reference` is the remittance text the payee
    /// sees, such as the invoice number.
    pub fn new(
        bic: &str,
        account_holder: &str,
        iban: &str,
        currency_code: &str,
        amount: rust_decimal::Decimal,
        reference: &str,
    ) -> Self {
        Self {
            payload: format!(
                "BCD\n002\n1\nSCT\n{}\n{}\n{}\n{}{:.2}\n\n{}\n",
                bic.trim(),
                account_holder.trim(),
                iban.replace(' ', ""),
                currency_code.trim(),
                amount.round_dp(2),
                reference.trim()
            ),
        }
    }

    pub fn payload(&self) -> &str {
        &self.payload
    }
}

/// Visual status badge palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeStyle {
    Pass,
    Fail,
    Warn,
    Teal,
    Neutral,
}

impl BadgeStyle {
    pub const fn colors(self) -> (Color, Color) {
        match self {
            Self::Pass => (
                Color::from_rgb8(0xDC, 0xFC, 0xE7),
                Color::from_rgb8(0x16, 0x65, 0x34),
            ),
            Self::Fail => (
                Color::from_rgb8(0xFE, 0xE2, 0xE2),
                Color::from_rgb8(0x99, 0x1B, 0x1B),
            ),
            Self::Warn => (
                Color::from_rgb8(0xFE, 0xF3, 0xC7),
                Color::from_rgb8(0x92, 0x40, 0x0E),
            ),
            Self::Teal => (TEAL_BADGE_BG, TEAL_ACCENT),
            Self::Neutral => (
                Color::from_rgb8(0xF1, 0xF5, 0xF9),
                Color::from_rgb8(0x33, 0x41, 0x55),
            ),
        }
    }
}

/// PDF document metadata stamped into `/Info` and XMP packets.
#[derive(Debug, Clone)]
pub struct DocumentMeta {
    pub title: String,
    pub subject: String,
    pub author: String,
    pub creator: String,
    pub footer_left: String,
    pub created_at: DateTime<Utc>,
    /// Optional white-label brand eyebrow displayed above the document title in `draw_header_banner`.
    /// When `None`, falls back to `author` (the issuing company's legal name).
    pub header_eyebrow: Option<String>,
    /// Controls whether the top-right Code 128 barcode is rendered when a barcode value is supplied.
    /// Defaults to `false` (opt-in for warehouse packing slips, shop-floor travelers, etc.).
    pub show_barcode: bool,
}

impl DocumentMeta {
    pub fn new(title: impl Into<String>, footer_left: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subject: "Business Document".into(),
            author: String::new(),
            creator: concat!("bomcad-docs-pdf ", env!("CARGO_PKG_VERSION")).into(),
            footer_left: footer_left.into(),
            created_at: Utc::now(),
            header_eyebrow: None,
            show_barcode: false,
        }
    }

    /// Creates white-label [`DocumentMeta`] populated from customer [`CompanyBranding`].
    pub fn from_branding(
        title: impl Into<String>,
        footer_left: impl Into<String>,
        branding: &CompanyBranding,
    ) -> Self {
        let mut meta = Self::new(title, footer_left);
        let legal = branding.legal_name.trim();
        if !legal.is_empty() {
            meta.author = legal.to_string();
            meta.header_eyebrow = Some(legal.to_string());
        }
        meta.show_barcode = branding.show_barcode;
        meta
    }

    pub fn with_header_eyebrow(mut self, eyebrow: impl Into<String>) -> Self {
        let s = eyebrow.into();
        self.header_eyebrow = if s.trim().is_empty() { None } else { Some(s) };
        self
    }

    pub fn with_show_barcode(mut self, show_barcode: bool) -> Self {
        self.show_barcode = show_barcode;
        self
    }
}

/// PDF/A-3b hybrid XML attachment descriptor (Factur-X / ZUGFeRD EN 16931).
#[derive(Debug, Clone)]
pub struct PdfA3Attachment {
    /// Embedded filename, e.g. `factur-x.xml` or `zugferd-invoice.xml`.
    pub filename: String,
    /// Human-readable description for `/Filespec /Desc`.
    pub description: String,
    /// Raw XML bytes to embed verbatim.
    pub xml_bytes: Vec<u8>,
    /// Factur-X `fx:DocumentType` value (standard: `"INVOICE"`).
    pub document_type: String,
    /// Factur-X `fx:Version` value (standard: `"1.0"`).
    pub version: String,
    /// Factur-X `fx:ConformanceLevel` value (standard: `"EN 16931"`).
    pub conformance_level: String,
    /// Whether to Flate-compress the embedded XML stream (defaults to `true`).
    pub compress_stream: bool,
}

impl PdfA3Attachment {
    pub fn facturx_en16931(filename: impl Into<String>, xml_bytes: Vec<u8>) -> Self {
        Self {
            filename: filename.into(),
            description: "Factur-X / ZUGFeRD EN 16931 Cross-Industry Invoice XML".into(),
            xml_bytes,
            document_type: "INVOICE".into(),
            version: "1.0".into(),
            conformance_level: "EN 16931".into(),
            compress_stream: true,
        }
    }
}

/// Column definition for structured tables.
#[derive(Debug, Clone)]
pub struct TableColumn {
    pub header: String,
    pub width: f64,
    pub align: Align,
}

impl TableColumn {
    pub fn new(header: impl Into<String>, width: f64, align: Align) -> Self {
        Self {
            header: header.into(),
            width,
            align,
        }
    }
}

/// Individual cell payload inside a [`TableRow`].
#[derive(Debug, Clone)]
pub enum CellContent {
    Text(String),
    Bold(String),
    Monospace(String),
    Badge(String, BadgeStyle),
    /// Boxed field for handwritten shop-floor sign-offs, actuals, or checkboxes.
    WriteBox { label: String, checkbox: bool },
}

impl From<String> for CellContent {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for CellContent {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

/// Row inside a structured table.
#[derive(Debug, Clone)]
pub struct TableRow {
    pub cells: Vec<CellContent>,
    pub highlight: Option<Color>,
}

impl TableRow {
    pub fn new(cells: Vec<CellContent>) -> Self {
        Self {
            cells,
            highlight: None,
        }
    }

    pub fn texts<I, S>(cells: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            cells: cells.into_iter().map(|s| CellContent::Text(s.into())).collect(),
            highlight: None,
        }
    }
}

/// Multi-page pure-Rust PDF 1.7 + PDF/A-3b layout & rendering engine.
pub struct PdfDocument {
    page_size: PageSize,
    meta: DocumentMeta,
    pages: Vec<String>,
    cursor_y: f64,
    continuation_title: String,
    continuation_ref: String,
    pdfa3: Option<PdfA3Attachment>,
    suppress_footer: bool,
}

impl PdfDocument {
    pub fn new(page_size: PageSize, meta: DocumentMeta) -> Self {
        let mut doc = Self {
            page_size,
            meta,
            pages: vec![String::with_capacity(4096)],
            cursor_y: page_size.height() - MARGIN_TOP,
            continuation_title: String::new(),
            continuation_ref: String::new(),
            pdfa3: None,
            suppress_footer: false,
        };
        doc.cursor_y = page_size.height() - MARGIN_TOP;
        doc
    }

    /// Suppresses the automatic bottom rule and `Page X of Y` footer (e.g., for exact-geometry laser checks).
    pub fn set_suppress_footer(&mut self, suppress: bool) {
        self.suppress_footer = suppress;
    }

    pub fn set_pdfa3_attachment(&mut self, attachment: PdfA3Attachment) -> PdfResult<()> {
        if attachment.filename.trim().is_empty() {
            return Err(PdfError::InvalidInput(
                "PDF/A-3b attachment filename must not be empty".into(),
            ));
        }
        if attachment.filename.bytes().any(|b| b < 0x20 || b == 0x7F) {
            return Err(PdfError::InvalidInput(
                "PDF/A-3b attachment filename must not contain ASCII control characters".into(),
            ));
        }
        if attachment.xml_bytes.is_empty() {
            return Err(PdfError::InvalidInput(
                "PDF/A-3b attachment XML payload must not be empty".into(),
            ));
        }
        self.pdfa3 = Some(attachment);
        Ok(())
    }

    pub fn page_size(&self) -> PageSize {
        self.page_size
    }

    pub fn page_width(&self) -> f64 {
        self.page_size.width()
    }

    pub fn page_height(&self) -> f64 {
        self.page_size.height()
    }

    pub fn margin_left(&self) -> f64 {
        MARGIN_X
    }

    pub fn margin_right(&self) -> f64 {
        self.page_size.width() - MARGIN_X
    }

    pub fn content_width(&self) -> f64 {
        self.page_size.width() - 2.0 * MARGIN_X
    }

    pub fn cursor_y(&self) -> f64 {
        self.cursor_y
    }

    pub fn set_cursor_y(&mut self, y: f64) {
        self.cursor_y = y;
    }

    pub fn advance_y(&mut self, pts: f64) {
        self.cursor_y -= pts;
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn set_continuation_header(&mut self, title: impl Into<String>, doc_ref: impl Into<String>) {
        self.continuation_title = title.into();
        self.continuation_ref = doc_ref.into();
    }

    fn current_stream(&mut self) -> &mut String {
        self.pages.last_mut().expect("PdfDocument always has >= 1 page")
    }

    /// Starts a new page and draws a compact industrial continuation header.
    pub fn add_page(&mut self) {
        self.pages.push(String::with_capacity(4096));
        let top = self.page_height();
        let w = self.page_width();

        // Top industrial teal accent strip on continuation pages.
        self.draw_rect(0.0, top - 4.0, w, 4.0, Some(TEAL_ACCENT), None);
        let y = top - 24.0;
        let title = if self.continuation_title.is_empty() {
            self.meta.title.clone()
        } else {
            self.continuation_title.clone()
        };
        let doc_ref = self.continuation_ref.clone();
        self.draw_text(MARGIN_X, y, &title, Font::HelveticaBold, 9.5, SLATE_DARK);
        if !doc_ref.is_empty() {
            self.draw_text_aligned(
                MARGIN_X,
                y,
                self.content_width(),
                &format!("{doc_ref} (continued)"),
                Font::Courier,
                8.5,
                SLATE_MUTED,
                Align::Right,
            );
        }
        self.draw_line(
            MARGIN_X,
            y - 6.0,
            self.margin_right(),
            y - 6.0,
            TEAL_ACCENT,
            1.0,
        );
        self.cursor_y = y - 18.0;
    }

    /// Ensures at least `needed_pts` vertical space remain above the bottom footer margin.
    /// Returns `true` if a page break occurred.
    pub fn ensure_space(&mut self, needed_pts: f64) -> bool {
        if self.cursor_y - needed_pts < MARGIN_BOTTOM {
            self.add_page();
            true
        } else {
            false
        }
    }

    /// Draws a filled and/or stroked rectangle with bottom-left corner `(x, y)`.
    pub fn draw_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        fill: Option<Color>,
        stroke: Option<(Color, f64)>,
    ) {
        let s = self.current_stream();
        let _ = writeln!(s, "q");
        if let Some(c) = fill {
            let _ = writeln!(s, "{:.4} {:.4} {:.4} rg", c.r, c.g, c.b);
        }
        if let Some((c, lw)) = stroke {
            let _ = writeln!(s, "{:.4} {:.4} {:.4} RG {:.3} w", c.r, c.g, c.b, lw);
        }
        let op = match (fill.is_some(), stroke.is_some()) {
            (true, true) => "B",
            (true, false) => "f",
            (false, true) => "S",
            (false, false) => "n",
        };
        let _ = writeln!(s, "{x:.2} {y:.2} {w:.2} {h:.2} re {op}");
        let _ = writeln!(s, "Q");
    }

    /// Draws a straight line segment.
    pub fn draw_line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: Color, width: f64) {
        let s = self.current_stream();
        let _ = writeln!(
            s,
            "q {:.4} {:.4} {:.4} RG {:.3} w {:.2} {:.2} m {:.2} {:.2} l S Q",
            color.r, color.g, color.b, width, x1, y1, x2, y2
        );
    }

    /// Draws a dashed line segment (e.g., voucher check perforation guides).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_dashed_line(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        color: Color,
        width: f64,
        dash_on: f64,
        dash_off: f64,
    ) {
        let s = self.current_stream();
        let _ = writeln!(
            s,
            "q {:.4} {:.4} {:.4} RG {:.3} w [{:.2} {:.2}] 0 d {:.2} {:.2} m {:.2} {:.2} l S Q",
            color.r, color.g, color.b, width, dash_on, dash_off, x1, y1, x2, y2
        );
    }

    /// Draws a single line of left-aligned text at baseline `(x, y)`.
    pub fn draw_text(
        &mut self,
        x: f64,
        y: f64,
        text: &str,
        font: Font,
        size: f64,
        color: Color,
    ) {
        if text.is_empty() {
            return;
        }
        let encoded = encode_pdf_string(text);
        let s = self.current_stream();
        let _ = writeln!(
            s,
            "BT {} {:.2} Tf {:.4} {:.4} {:.4} rg 1 0 0 1 {:.2} {:.2} Tm ({}) Tj ET",
            font.pdf_name(),
            size,
            color.r,
            color.g,
            color.b,
            x,
            y,
            encoded
        );
    }

    /// Draws text aligned inside `[x, x + width]` at baseline `y`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        text: &str,
        font: Font,
        size: f64,
        color: Color,
        align: Align,
    ) {
        let tw = measure_text_width(text, font, size);
        let draw_x = match align {
            Align::Left => x,
            Align::Center => x + ((width - tw) * 0.5).max(0.0),
            Align::Right => x + (width - tw).max(0.0),
        };
        self.draw_text(draw_x, y, text, font, size, color);
    }

    /// Draws a compact industrial status badge with top edge `y_top` and returns its rendered width.
    pub fn draw_badge(&mut self, x: f64, y_top: f64, label: &str, style: BadgeStyle) -> f64 {
        let (bg, fg) = style.colors();
        let font = Font::HelveticaBold;
        let size = 7.5;
        let pad_x = 6.0;
        let h = 14.0;
        let w = measure_text_width(label, font, size) + 2.0 * pad_x;
        let y_bottom = y_top - h;
        self.draw_rect(x, y_bottom, w, h, Some(bg), Some((fg, 0.6)));
        self.draw_text(x + pad_x, y_bottom + 4.2, label, font, size, fg);
        w
    }

    /// Draws a vector QR code as PDF rectangles (`re f`) inside `(x, y_bottom, size_pt, size_pt)`.
    fn draw_qr_code(
        &mut self,
        x: f64,
        y_bottom: f64,
        size_pt: f64,
        payload: &str,
    ) -> PdfResult<()> {
        if payload.is_empty() {
            return Err(PdfError::Qr("QR payload cannot be empty".into()));
        }
        let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M)
            .or_else(|_| QrCode::new(payload.as_bytes()))
            .map_err(|e| PdfError::Qr(e.to_string()))?;

        let modules = code.width();
        let quiet = 2usize;
        let total = modules + 2 * quiet;
        let mod_pt = size_pt / total as f64;
        let colors = code.to_colors();

        let s = self.current_stream();
        let _ = writeln!(s, "q");
        // White quiet-zone background with crisp hairline frame.
        let _ = writeln!(
            s,
            "1 1 1 rg {:.4} {:.4} {:.4} RG 0.4 w {:.2} {:.2} {:.2} {:.2} re B",
            BORDER_LIGHT.r, BORDER_LIGHT.g, BORDER_LIGHT.b, x, y_bottom, size_pt, size_pt
        );
        // Dark QR modules (horizontal run-length merged per row for compact crisp vectors).
        let _ = writeln!(s, "0 0 0 rg");
        let y_top = y_bottom + size_pt;
        for row in 0..modules {
            let mut col = 0;
            while col < modules {
                if colors[row * modules + col] == QrColor::Dark {
                    let start = col;
                    while col < modules && colors[row * modules + col] == QrColor::Dark {
                        col += 1;
                    }
                    let rx = x + (quiet + start) as f64 * mod_pt;
                    let rw = (col - start) as f64 * mod_pt;
                    let ry = y_top - (quiet + row + 1) as f64 * mod_pt;
                    let _ = writeln!(s, "{rx:.3} {ry:.3} {rw:.3} {mod_pt:.3} re f");
                } else {
                    col += 1;
                }
            }
        }
        let _ = writeln!(s, "Q");
        Ok(())
    }

    /// Draws a real ISO/IEC 15417 Code128B vector barcode with 10-module quiet zones and optional human-readable label.
    pub fn draw_code128_barcode(
        &mut self,
        x: f64,
        y_bottom: f64,
        max_width_pt: f64,
        bar_height_pt: f64,
        data: &str,
        show_label: bool,
    ) -> PdfResult<()> {
        let bars = encode_code128b(data)?;
        let quiet_modules: u32 = 10;
        let data_modules: u32 = bars.iter().map(|&w| u32::from(w)).sum();
        let total_modules = data_modules + 2 * quiet_modules;

        // Fit inside max_width_pt while preserving crisp bar module width.
        let mod_w = (max_width_pt / f64::from(total_modules)).min(1.6);
        let actual_w = mod_w * f64::from(total_modules);
        let offset_x = x + (max_width_pt - actual_w).max(0.0);
        let label_h = if show_label { 10.0 } else { 0.0 };
        let bars_y = y_bottom + label_h;

        let s = self.current_stream();
        let _ = writeln!(s, "q");
        // White quiet-zone background.
        let _ = writeln!(
            s,
            "1 1 1 rg {:.2} {:.2} {:.2} {:.2} re f",
            offset_x,
            bars_y,
            actual_w,
            bar_height_pt
        );
        let _ = writeln!(s, "0 0 0 rg");

        let mut cur_x = offset_x + f64::from(quiet_modules) * mod_w;
        for (idx, &run_mods) in bars.iter().enumerate() {
            let run_w = f64::from(run_mods) * mod_w;
            // Even indices are dark bars, odd indices are white spaces.
            if idx % 2 == 0 {
                let _ = writeln!(
                    s,
                    "{cur_x:.3} {bars_y:.3} {run_w:.3} {bar_height_pt:.3} re f"
                );
            }
            cur_x += run_w;
        }
        let _ = writeln!(s, "Q");

        if show_label {
            self.draw_text_aligned(
                offset_x,
                y_bottom + 1.5,
                actual_w,
                data,
                Font::Courier,
                7.5,
                SLATE_DARK,
                Align::Center,
            );
        }
        Ok(())
    }

    /// Draws the document header: the company's name (from [`DocumentMeta::header_eyebrow`], else
    /// [`DocumentMeta::author`]), the document type and number, a subtitle, status badges, and,
    /// when the company prints barcodes ([`DocumentMeta::show_barcode`]), a Code128 barcode of the
    /// document number.
    pub fn draw_header_banner(
        &mut self,
        doc_type: &str,
        doc_number: &str,
        subtitle: &str,
        badges: &[(&str, BadgeStyle)],
        barcode_value: Option<&str>,
    ) -> PdfResult<()> {
        self.draw_header(doc_type, doc_number, subtitle, badges, None, barcode_value)
    }

    /// Draws the document header with a SEPA payment code at its right edge, for an invoice whose
    /// reader pays it by scanning the code in a banking app.
    pub fn draw_header_banner_with_payment_code(
        &mut self,
        doc_type: &str,
        doc_number: &str,
        subtitle: &str,
        badges: &[(&str, BadgeStyle)],
        payment_code: &SepaTransferCode,
        barcode_value: Option<&str>,
    ) -> PdfResult<()> {
        self.draw_header(
            doc_type,
            doc_number,
            subtitle,
            badges,
            Some(payment_code),
            barcode_value,
        )
    }

    fn draw_header(
        &mut self,
        doc_type: &str,
        doc_number: &str,
        subtitle: &str,
        badges: &[(&str, BadgeStyle)],
        payment_code: Option<&SepaTransferCode>,
        barcode_value: Option<&str>,
    ) -> PdfResult<()> {
        let header_eyebrow = self
            .meta
            .header_eyebrow
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                let a = self.meta.author.trim();
                (!a.is_empty()).then(|| a.to_string())
            });
        let header_eyebrow = header_eyebrow.as_deref();
        let show_barcode = self.meta.show_barcode;
        let top = self.page_height();
        let w = self.page_width();

        // Top full-bleed accent rule.
        self.draw_rect(0.0, top - 6.0, w, 6.0, Some(TEAL_ACCENT), None);

        let header_top = top - 20.0;
        let qr_size = if payment_code.is_some() { 58.0 } else { 0.0 };
        let effective_barcode = if show_barcode { barcode_value } else { None };
        let barcode_w = if effective_barcode.is_some() { 132.0 } else { 0.0 };

        // Right-aligned payment code and opt-in Code128 barcode.
        let mut right_edge = self.margin_right();
        if let Some(code) = payment_code {
            let qr_x = right_edge - qr_size;
            let qr_y = header_top - qr_size - 4.0;
            self.draw_qr_code(qr_x, qr_y, qr_size, &code.payload)?;
            right_edge = qr_x - 10.0;
        }
        if let Some(bc) = effective_barcode {
            let sanitized = sanitize_code128b_ascii(bc);
            if !sanitized.is_empty() {
                let bc_x = right_edge - barcode_w;
                let bc_y = header_top - 48.0;
                self.draw_code128_barcode(bc_x, bc_y, barcode_w, 30.0, &sanitized, true)?;
            }
        }

        let left_max_w = (right_edge - barcode_w - MARGIN_X - 12.0).max(180.0);

        // Left side white-label typography block.
        if let Some(eyebrow) = header_eyebrow.map(str::trim).filter(|s| !s.is_empty()) {
            self.draw_text(
                MARGIN_X,
                header_top - 10.0,
                &truncate_to_width(eyebrow, Font::HelveticaBold, 8.5, left_max_w),
                Font::HelveticaBold,
                8.5,
                TEAL_ACCENT,
            );
        }
        let mut doc_type_size = 17.5_f64;
        while doc_type_size > 12.5
            && measure_text_width(doc_type, Font::HelveticaBold, doc_type_size) > left_max_w
        {
            doc_type_size -= 0.5;
        }
        self.draw_text(
            MARGIN_X,
            header_top - 28.0,
            &truncate_to_width(doc_type, Font::HelveticaBold, doc_type_size, left_max_w),
            Font::HelveticaBold,
            doc_type_size,
            SLATE_DARK,
        );
        self.draw_text(
            MARGIN_X,
            header_top - 42.5,
            &truncate_to_width(doc_number, Font::Courier, 10.5, left_max_w),
            Font::Courier,
            10.5,
            SLATE_DARK,
        );
        if !subtitle.is_empty() {
            self.draw_text(
                MARGIN_X,
                header_top - 55.0,
                &truncate_to_width(subtitle, Font::Helvetica, 8.2, left_max_w),
                Font::Helvetica,
                8.2,
                SLATE_MUTED,
            );
        }

        // Optional status / WBS pills below subtitle.
        let mut badge_bottom = header_top - 62.0;
        if !badges.is_empty() {
            let mut bx = MARGIN_X;
            let by_top = header_top - 62.0;
            for &(label, style) in badges {
                let bw = self.draw_badge(bx, by_top, label, style);
                bx += bw + 6.0;
            }
            badge_bottom = by_top - 18.0;
        }

        let rule_y = badge_bottom.min(header_top - qr_size - 10.0);
        self.draw_line(
            MARGIN_X,
            rule_y,
            self.margin_right(),
            rule_y,
            TEAL_ACCENT,
            1.6,
        );
        self.cursor_y = rule_y - 12.0;

        self.set_continuation_header(doc_type, doc_number);
        Ok(())
    }

    /// Draws a horizontal key-value metadata bar with proportional column widths, automatic
    /// multi-row splitting when >4 cells would crowd the page, and multi-line wrapping so values
    /// such as date ranges (`2025-01-01 to 2025-12-31`) or long part numbers never truncate.
    pub fn draw_kv_strip(&mut self, items: &[(&str, String)]) {
        if items.is_empty() {
            return;
        }
        let cw = self.content_width();
        let pad_x = 6.0;
        let key_size = 6.4;
        let val_size = 8.4;
        let line_h = 10.2;

        // Measure desired width per cell; if > 4 items and single-row demand exceeds page width,
        // split cleanly into balanced rows of at most 4 cells so every value stays legible.
        let total_needed: f64 = items
            .iter()
            .map(|(k, v)| {
                let kw = measure_text_width(&k.to_ascii_uppercase(), Font::HelveticaBold, key_size);
                let vw = measure_text_width(v, Font::HelveticaBold, val_size);
                kw.max(vw) + 2.0 * pad_x + 4.0
            })
            .sum();

        let chunks: Vec<&[(&str, String)]> = if items.len() > 4 && total_needed > cw {
            let split_at = items.len().div_ceil(2).min(4);
            let mut out = Vec::new();
            let mut start = 0;
            while start < items.len() {
                let end = (start + split_at).min(items.len());
                out.push(&items[start..end]);
                start = end;
            }
            out
        } else {
            vec![items]
        };

        for (row_idx, row_items) in chunks.iter().enumerate() {
            let weights: Vec<f64> = row_items
                .iter()
                .map(|(k, v)| {
                    let kw =
                        measure_text_width(&k.to_ascii_uppercase(), Font::HelveticaBold, key_size);
                    let vw = measure_text_width(v, Font::HelveticaBold, val_size);
                    (kw.max(vw) + 2.0 * pad_x + 4.0).max(58.0)
                })
                .collect();
            let weight_sum: f64 = weights.iter().sum();
            let col_widths: Vec<f64> = weights
                .iter()
                .map(|w| cw * (*w / weight_sum.max(1.0)))
                .collect();

            let mut wrapped_vals: Vec<Vec<String>> = Vec::with_capacity(row_items.len());
            let mut max_lines = 1usize;
            for ((_, v), &col_w) in row_items.iter().zip(col_widths.iter()) {
                let inner_w = (col_w - 2.0 * pad_x).max(24.0);
                let lines = wrap_text(v, Font::HelveticaBold, val_size, inner_w);
                max_lines = max_lines.max(lines.len().max(1));
                wrapped_vals.push(lines);
            }

            let h = 18.0 + max_lines as f64 * line_h;
            self.ensure_space(h + 8.0);
            let y_bottom = self.cursor_y - h;
            self.draw_rect(
                MARGIN_X,
                y_bottom,
                cw,
                h,
                Some(ZEBRA_BG),
                Some((BORDER_LIGHT, 0.5)),
            );

            let mut x = MARGIN_X;
            for (i, ((k, _), &col_w)) in row_items.iter().zip(col_widths.iter()).enumerate() {
                if i > 0 {
                    self.draw_line(x, y_bottom, x, y_bottom + h, BORDER_LIGHT, 0.5);
                }
                let inner_w = (col_w - 2.0 * pad_x).max(24.0);
                let key_txt = truncate_to_width(
                    &k.to_ascii_uppercase(),
                    Font::HelveticaBold,
                    key_size,
                    inner_w,
                );
                self.draw_text(
                    x + pad_x,
                    y_bottom + h - 10.0,
                    &key_txt,
                    Font::HelveticaBold,
                    key_size,
                    SLATE_MUTED,
                );
                let mut ly = y_bottom + h - 21.5;
                for line in &wrapped_vals[i] {
                    self.draw_text(
                        x + pad_x,
                        ly,
                        line,
                        Font::HelveticaBold,
                        val_size,
                        SLATE_DARK,
                    );
                    ly -= line_h;
                }
                x += col_w;
            }
            self.cursor_y = if row_idx + 1 < chunks.len() {
                y_bottom - 3.0
            } else {
                y_bottom - 10.0
            };
        }
    }

    /// Draws three side-by-side info cards (e.g. Vendor / Ship To / Bill To on Purchase Orders).
    pub fn draw_three_column_cards(
        &mut self,
        col1_title: &str,
        col1_lines: &[String],
        col2_title: &str,
        col2_lines: &[String],
        col3_title: &str,
        col3_lines: &[String],
    ) {
        let gap = 9.0;
        let card_w = (self.content_width() - 2.0 * gap) / 3.0;
        let inner_w = card_w - 12.0;
        let font_size = 7.8;
        let line_h = 10.2;

        let wrap_block = |lines: &[String]| -> Vec<(String, bool)> {
            let mut out = Vec::new();
            for (idx, l) in lines.iter().enumerate() {
                let is_bold = idx == 0;
                let font = if is_bold {
                    Font::HelveticaBold
                } else {
                    Font::Helvetica
                };
                for wrapped in wrap_text(l, font, font_size, inner_w) {
                    out.push((wrapped, is_bold));
                }
            }
            out
        };

        let w1 = wrap_block(col1_lines);
        let w2 = wrap_block(col2_lines);
        let w3 = wrap_block(col3_lines);
        let max_lines = w1.len().max(w2.len()).max(w3.len()).max(1);
        let header_h = 15.5;
        let body_h = max_lines as f64 * line_h + 9.0;
        let total_h = header_h + body_h;

        self.ensure_space(total_h + 10.0);

        let y_top = self.cursor_y;
        let y_bottom = y_top - total_h;
        let cols = [
            (MARGIN_X, col1_title, w1),
            (MARGIN_X + card_w + gap, col2_title, w2),
            (MARGIN_X + 2.0 * (card_w + gap), col3_title, w3),
        ];

        for &(cx, title, ref wrapped) in &cols {
            self.draw_rect(
                cx,
                y_bottom,
                card_w,
                total_h,
                Some(WHITE),
                Some((BORDER_LIGHT, 0.6)),
            );
            self.draw_rect(
                cx,
                y_top - header_h,
                card_w,
                header_h,
                Some(TEAL_LIGHT_BG),
                Some((BORDER_LIGHT, 0.5)),
            );
            self.draw_text(
                cx + 6.0,
                y_top - header_h + 4.6,
                &truncate_to_width(&title.to_ascii_uppercase(), Font::HelveticaBold, 7.2, inner_w),
                Font::HelveticaBold,
                7.2,
                TEAL_ACCENT,
            );
            let mut ly = y_top - header_h - 11.0;
            for (line, is_bold) in wrapped {
                let font = if *is_bold {
                    Font::HelveticaBold
                } else {
                    Font::Helvetica
                };
                let color = if *is_bold { SLATE_DARK } else { SLATE_MUTED };
                self.draw_text(cx + 6.0, ly, line, font, font_size, color);
                ly -= line_h;
            }
        }

        self.cursor_y = y_bottom - 12.0;
    }

    /// Draws two side-by-side info cards (e.g. Vendor / Ship-To, Exporter / Importer).
    pub fn draw_two_column_cards(
        &mut self,
        left_title: &str,
        left_lines: &[String],
        right_title: &str,
        right_lines: &[String],
    ) {
        let gap = 12.0;
        let card_w = (self.content_width() - gap) * 0.5;
        let inner_w = card_w - 14.0;
        let font_size = 8.2;
        let line_h = 10.8;

        let wrap_block = |lines: &[String]| -> Vec<(String, bool)> {
            let mut out = Vec::new();
            for (idx, l) in lines.iter().enumerate() {
                let is_bold = idx == 0;
                let font = if is_bold {
                    Font::HelveticaBold
                } else {
                    Font::Helvetica
                };
                for wrapped in wrap_text(l, font, font_size, inner_w) {
                    out.push((wrapped, is_bold));
                }
            }
            out
        };

        let left_wrapped = wrap_block(left_lines);
        let right_wrapped = wrap_block(right_lines);
        let max_lines = left_wrapped.len().max(right_wrapped.len()).max(1);
        let header_h = 16.0;
        let body_h = max_lines as f64 * line_h + 10.0;
        let total_h = header_h + body_h;

        self.ensure_space(total_h + 10.0);

        let y_top = self.cursor_y;
        let y_bottom = y_top - total_h;
        let right_x = MARGIN_X + card_w + gap;

        for &(cx, title, ref wrapped) in &[
            (MARGIN_X, left_title, left_wrapped),
            (right_x, right_title, right_wrapped),
        ] {
            self.draw_rect(
                cx,
                y_bottom,
                card_w,
                total_h,
                Some(WHITE),
                Some((BORDER_LIGHT, 0.6)),
            );
            self.draw_rect(
                cx,
                y_top - header_h,
                card_w,
                header_h,
                Some(TEAL_LIGHT_BG),
                Some((BORDER_LIGHT, 0.5)),
            );
            self.draw_text(
                cx + 7.0,
                y_top - header_h + 4.8,
                &title.to_ascii_uppercase(),
                Font::HelveticaBold,
                7.5,
                TEAL_ACCENT,
            );
            let mut ly = y_top - header_h - 11.5;
            for (line, is_bold) in wrapped {
                let font = if *is_bold {
                    Font::HelveticaBold
                } else {
                    Font::Helvetica
                };
                let color = if *is_bold { SLATE_DARK } else { SLATE_MUTED };
                self.draw_text(cx + 7.0, ly, line, font, font_size, color);
                ly -= line_h;
            }
        }

        self.cursor_y = y_bottom - 12.0;
    }

    /// Draws one titled card across the content width, for a party whose counterpart is not on
    /// record.
    pub fn draw_card(&mut self, title: &str, lines: &[String]) {
        let cw = self.content_width();
        let inner_w = cw - 14.0;
        let font_size = 8.2;
        let line_h = 10.8;
        let mut wrapped: Vec<(String, bool)> = Vec::new();
        for (idx, l) in lines.iter().enumerate() {
            let font = if idx == 0 {
                Font::HelveticaBold
            } else {
                Font::Helvetica
            };
            for w in wrap_text(l, font, font_size, inner_w) {
                wrapped.push((w, idx == 0));
            }
        }
        let header_h = 16.0;
        let total_h = header_h + wrapped.len().max(1) as f64 * line_h + 10.0;
        self.ensure_space(total_h + 10.0);

        let y_top = self.cursor_y;
        let y_bottom = y_top - total_h;
        self.draw_rect(
            MARGIN_X,
            y_bottom,
            cw,
            total_h,
            Some(WHITE),
            Some((BORDER_LIGHT, 0.6)),
        );
        self.draw_rect(
            MARGIN_X,
            y_top - header_h,
            cw,
            header_h,
            Some(TEAL_LIGHT_BG),
            Some((BORDER_LIGHT, 0.5)),
        );
        self.draw_text(
            MARGIN_X + 7.0,
            y_top - header_h + 4.8,
            &title.to_ascii_uppercase(),
            Font::HelveticaBold,
            7.5,
            TEAL_ACCENT,
        );
        let mut ly = y_top - header_h - 11.5;
        for (line, is_bold) in &wrapped {
            let (font, color) = if *is_bold {
                (Font::HelveticaBold, SLATE_DARK)
            } else {
                (Font::Helvetica, SLATE_MUTED)
            };
            self.draw_text(MARGIN_X + 7.0, ly, line, font, font_size, color);
            ly -= line_h;
        }
        self.cursor_y = y_bottom - 12.0;
    }

    /// Draws an industrial section heading with teal accent indicator bar.
    pub fn draw_section_heading(&mut self, title: &str) {
        self.ensure_space(44.0);
        let y = self.cursor_y;
        self.draw_rect(MARGIN_X, y - 11.0, 3.0, 11.0, Some(TEAL_ACCENT), None);
        self.draw_text(
            MARGIN_X + 7.0,
            y - 9.0,
            &title.to_ascii_uppercase(),
            Font::HelveticaBold,
            9.0,
            SLATE_DARK,
        );
        self.draw_line(
            MARGIN_X,
            y - 14.0,
            self.margin_right(),
            y - 14.0,
            BORDER_LIGHT,
            0.6,
        );
        self.cursor_y = y - 20.0;
    }

    /// Draws a structured, word-wrapping, auto-paginating table with repeated headers on page breaks.
    pub fn draw_table(&mut self, columns: &[TableColumn], rows: &[TableRow]) {
        if columns.is_empty() {
            return;
        }
        let header_h = 18.0;
        let pad_x = 4.0;
        let pad_y = 4.0;
        let font_size = 7.8;
        let line_h = 9.8;

        // Normalize column widths to fit content_width cleanly.
        let sum_w: f64 = columns.iter().map(|c| c.width).sum();
        let scale = if sum_w > 0.0 {
            self.content_width() / sum_w
        } else {
            1.0
        };
        let col_widths: Vec<f64> = columns.iter().map(|c| c.width * scale).collect();

        self.ensure_space(header_h + 24.0);
        self.draw_table_header(columns, &col_widths, header_h, pad_x);

        for (row_idx, row) in rows.iter().enumerate() {
            // Measure wrapped lines per cell to compute row height.
            let mut wrapped_cells: Vec<Vec<String>> = Vec::with_capacity(columns.len());
            let mut max_lines = 1usize;

            for (ci, col_w) in col_widths.iter().enumerate() {
                let inner_w = (col_w - 2.0 * pad_x).max(12.0);
                let cell = row.cells.get(ci);
                let lines = match cell {
                    Some(CellContent::Text(t)) => wrap_text(t, Font::Helvetica, font_size, inner_w),
                    Some(CellContent::Bold(t)) => {
                        wrap_text(t, Font::HelveticaBold, font_size, inner_w)
                    }
                    Some(CellContent::Monospace(t)) => {
                        wrap_text(t, Font::Courier, font_size - 0.3, inner_w)
                    }
                    Some(CellContent::Badge(t, _)) => vec![t.clone()],
                    Some(CellContent::WriteBox { label, .. }) => vec![label.clone()],
                    None => vec![String::new()],
                };
                max_lines = max_lines.max(lines.len().max(1));
                wrapped_cells.push(lines);
            }

            let has_write_box = row
                .cells
                .iter()
                .any(|c| matches!(c, CellContent::WriteBox { .. }));
            let has_badge = row
                .cells
                .iter()
                .any(|c| matches!(c, CellContent::Badge(_, _)));
            let min_row_h = if has_write_box {
                22.0
            } else if has_badge {
                19.0
            } else {
                16.0
            };
            let row_h = (max_lines as f64 * line_h + 2.0 * pad_y).max(min_row_h);

            if self.ensure_space(row_h + 4.0) {
                self.draw_table_header(columns, &col_widths, header_h, pad_x);
            }

            let y_top = self.cursor_y;
            let y_bottom = y_top - row_h;

            let bg = row.highlight.or(if row_idx % 2 == 1 {
                Some(ZEBRA_BG)
            } else {
                None
            });
            if let Some(fill) = bg {
                self.draw_rect(MARGIN_X, y_bottom, self.content_width(), row_h, Some(fill), None);
            }

            let mut cx = MARGIN_X;
            for (ci, col) in columns.iter().enumerate() {
                let cw = col_widths[ci];
                let cell = row.cells.get(ci);
                match cell {
                    Some(CellContent::Badge(label, style)) => {
                        let (bbg, bfg) = style.colors();
                        let bfont = Font::HelveticaBold;
                        let bsize = 6.8;
                        let bw = (measure_text_width(label, bfont, bsize) + 8.0).min(cw - 4.0);
                        let bh = 12.5;
                        let bx = match col.align {
                            Align::Left => cx + pad_x,
                            Align::Center => cx + (cw - bw) * 0.5,
                            Align::Right => cx + cw - pad_x - bw,
                        };
                        let by = y_bottom + (row_h - bh) * 0.5;
                        self.draw_rect(bx, by, bw, bh, Some(bbg), Some((bfg, 0.5)));
                        self.draw_text_aligned(
                            bx,
                            by + 3.6,
                            bw,
                            label,
                            bfont,
                            bsize,
                            bfg,
                            Align::Center,
                        );
                    }
                    Some(CellContent::WriteBox { label, checkbox }) => {
                        if *checkbox {
                            let bsize = 10.0;
                            let bx = cx + (cw - bsize) * 0.5;
                            let by = y_bottom + (row_h - bsize) * 0.5;
                            self.draw_rect(
                                bx,
                                by,
                                bsize,
                                bsize,
                                Some(WHITE),
                                Some((SLATE_DARK, 0.8)),
                            );
                            if !label.is_empty() {
                                self.draw_text(
                                    bx + bsize + 3.0,
                                    by + 2.0,
                                    label,
                                    Font::Helvetica,
                                    7.0,
                                    SLATE_MUTED,
                                );
                            }
                        } else {
                            let bx = cx + 3.0;
                            let bw = (cw - 6.0).max(8.0);
                            let bh = (row_h - 6.0).max(12.0);
                            let by = y_bottom + 3.0;
                            self.draw_rect(
                                bx,
                                by,
                                bw,
                                bh,
                                Some(WHITE),
                                Some((BORDER_LIGHT, 0.7)),
                            );
                            if !label.is_empty() {
                                self.draw_text(
                                    bx + 3.0,
                                    by + 3.5,
                                    &truncate_to_width(label, Font::Helvetica, 6.5, bw - 6.0),
                                    Font::Helvetica,
                                    6.5,
                                    SLATE_MUTED,
                                );
                            }
                        }
                    }
                    Some(CellContent::Bold(_)) => {
                        let mut ly = y_top - pad_y - font_size;
                        for line in &wrapped_cells[ci] {
                            self.draw_text_aligned(
                                cx + pad_x,
                                ly,
                                cw - 2.0 * pad_x,
                                line,
                                Font::HelveticaBold,
                                font_size,
                                SLATE_DARK,
                                col.align,
                            );
                            ly -= line_h;
                        }
                    }
                    Some(CellContent::Monospace(_)) => {
                        let mut ly = y_top - pad_y - (font_size - 0.3);
                        for line in &wrapped_cells[ci] {
                            self.draw_text_aligned(
                                cx + pad_x,
                                ly,
                                cw - 2.0 * pad_x,
                                line,
                                Font::Courier,
                                font_size - 0.3,
                                SLATE_DARK,
                                col.align,
                            );
                            ly -= line_h;
                        }
                    }
                    Some(CellContent::Text(_)) | None => {
                        let mut ly = y_top - pad_y - font_size;
                        for line in &wrapped_cells[ci] {
                            self.draw_text_aligned(
                                cx + pad_x,
                                ly,
                                cw - 2.0 * pad_x,
                                line,
                                Font::Helvetica,
                                font_size,
                                SLATE_DARK,
                                col.align,
                            );
                            ly -= line_h;
                        }
                    }
                }
                cx += cw;
            }

            // Bottom hairline divider.
            self.draw_line(
                MARGIN_X,
                y_bottom,
                self.margin_right(),
                y_bottom,
                BORDER_LIGHT,
                0.4,
            );
            self.cursor_y = y_bottom;
        }

        self.cursor_y -= 10.0;
    }

    fn draw_table_header(
        &mut self,
        columns: &[TableColumn],
        col_widths: &[f64],
        header_h: f64,
        pad_x: f64,
    ) {
        let y_top = self.cursor_y;
        let y_bottom = y_top - header_h;
        self.draw_rect(
            MARGIN_X,
            y_bottom,
            self.content_width(),
            header_h,
            Some(TEAL_LIGHT_BG),
            None,
        );
        self.draw_line(
            MARGIN_X,
            y_bottom,
            self.margin_right(),
            y_bottom,
            TEAL_ACCENT,
            1.1,
        );

        let mut cx = MARGIN_X;
        for (col, &cw) in columns.iter().zip(col_widths.iter()) {
            let fitted =
                truncate_to_width(&col.header.to_ascii_uppercase(), Font::HelveticaBold, 7.0, cw - 2.0 * pad_x);
            self.draw_text_aligned(
                cx + pad_x,
                y_bottom + 5.6,
                cw - 2.0 * pad_x,
                &fitted,
                Font::HelveticaBold,
                7.0,
                TEAL_ACCENT,
                col.align,
            );
            cx += cw;
        }
        self.cursor_y = y_bottom;
    }

    /// Draws a right-aligned totals summary box; entries with `emphasized == true` get a teal highlight.
    pub fn draw_totals_box(&mut self, rows: &[(&str, String, bool)]) {
        if rows.is_empty() {
            return;
        }
        let box_w = 240.0_f64.min(self.content_width());
        let row_h = 17.0;
        let total_h = rows.len() as f64 * row_h + 6.0;
        self.ensure_space(total_h + 10.0);

        let x = self.margin_right() - box_w;
        let y_top = self.cursor_y;
        let y_bottom = y_top - total_h;
        self.draw_rect(
            x,
            y_bottom,
            box_w,
            total_h,
            Some(WHITE),
            Some((BORDER_LIGHT, 0.6)),
        );

        let mut ry = y_top - 3.0;
        for &(label, ref val, emphasized) in rows {
            let row_bottom = ry - row_h;
            if emphasized {
                self.draw_rect(x, row_bottom, box_w, row_h, Some(TEAL_LIGHT_BG), None);
                self.draw_line(x, ry, x + box_w, ry, TEAL_ACCENT, 1.0);
            }
            let font = if emphasized {
                Font::HelveticaBold
            } else {
                Font::Helvetica
            };
            let size = if emphasized { 9.0 } else { 8.2 };
            let color = if emphasized { SLATE_DARK } else { SLATE_MUTED };
            self.draw_text(x + 8.0, row_bottom + 5.0, label, font, size, color);
            self.draw_text_aligned(
                x + 8.0,
                row_bottom + 5.0,
                box_w - 16.0,
                val,
                if emphasized {
                    Font::HelveticaBold
                } else {
                    Font::Courier
                },
                size,
                SLATE_DARK,
                Align::Right,
            );
            ry = row_bottom;
        }
        self.cursor_y = y_bottom - 12.0;
    }

    /// Draws a bordered callout box (terms, customs declarations, special notes).
    pub fn draw_callout_box(&mut self, title: &str, paragraphs: &[String]) {
        if paragraphs.is_empty() {
            return;
        }
        let cw = self.content_width();
        let inner_w = cw - 16.0;
        let font_size = 7.8;
        let line_h = 10.2;
        let mut lines = Vec::new();
        for p in paragraphs {
            lines.extend(wrap_text(p, Font::Helvetica, font_size, inner_w));
        }
        let h = 18.0 + lines.len() as f64 * line_h + 8.0;
        self.ensure_space(h + 8.0);

        let y_top = self.cursor_y;
        let y_bottom = y_top - h;
        self.draw_rect(
            MARGIN_X,
            y_bottom,
            cw,
            h,
            Some(ZEBRA_BG),
            Some((BORDER_LIGHT, 0.6)),
        );
        self.draw_rect(MARGIN_X, y_bottom, 3.0, h, Some(TEAL_ACCENT), None);
        self.draw_text(
            MARGIN_X + 9.0,
            y_top - 13.0,
            &title.to_ascii_uppercase(),
            Font::HelveticaBold,
            7.5,
            TEAL_ACCENT,
        );
        let mut ly = y_top - 25.0;
        for l in &lines {
            self.draw_text(MARGIN_X + 9.0, ly, l, Font::Helvetica, font_size, SLATE_DARK);
            ly -= line_h;
        }
        self.cursor_y = y_bottom - 10.0;
    }

    /// Draws a quiet wrapped paragraph across the content width.
    pub fn draw_paragraph(&mut self, text: &str) {
        let size = 7.8;
        let line_h = 10.2;
        let lines = wrap_text(text.trim(), Font::Helvetica, size, self.content_width());
        if lines.is_empty() {
            return;
        }
        self.ensure_space(lines.len() as f64 * line_h + 8.0);
        let mut y = self.cursor_y - size;
        for l in &lines {
            self.draw_text(MARGIN_X, y, l, Font::Helvetica, size, SLATE_MUTED);
            y -= line_h;
        }
        self.cursor_y = y - 6.0;
    }

    /// Draws a multi-column signature / approval block.
    pub fn draw_signature_block(&mut self, slots: &[(&str, Option<String>)]) {
        if slots.is_empty() {
            return;
        }
        let block_h = 46.0;
        self.ensure_space(block_h + 10.0);
        let gap = 16.0;
        let n = slots.len() as f64;
        let slot_w = (self.content_width() - gap * (n - 1.0)) / n;
        let y_top = self.cursor_y;
        let line_y = y_top - 26.0;

        for (i, (label, value)) in slots.iter().enumerate() {
            let x = MARGIN_X + i as f64 * (slot_w + gap);
            if let Some(val) = value {
                self.draw_text(
                    x + 2.0,
                    line_y + 6.0,
                    &truncate_to_width(val, Font::Helvetica, 8.0, slot_w - 4.0),
                    Font::Helvetica,
                    8.0,
                    SLATE_DARK,
                );
            }
            self.draw_line(x, line_y, x + slot_w, line_y, SLATE_DARK, 0.7);
            self.draw_text(
                x,
                line_y - 11.0,
                &label.to_ascii_uppercase(),
                Font::HelveticaBold,
                7.0,
                SLATE_MUTED,
            );
        }
        self.cursor_y = y_top - block_h;
    }

    /// Stamps `Page X of Y` footers on every page and serializes the complete PDF 1.7 (or PDF/A-3b) bytes.
    pub fn finish(mut self) -> PdfResult<Vec<u8>> {
        let total_pages = self.pages.len();
        let footer_left = self.meta.footer_left.clone();
        let w = self.page_width();
        let h = self.page_height();
        let right_x = self.margin_right();
        let cw = self.content_width();

        // Stamp footer onto every page stream before compression (unless suppressed for exact-form docs).
        if !self.suppress_footer {
            for (idx, page_stream) in self.pages.iter_mut().enumerate() {
                let page_no = idx + 1;
                let rule_y = FOOTER_HEIGHT;
                let text_y = FOOTER_HEIGHT - 13.0;
                let _ = writeln!(
                    page_stream,
                    "q {:.4} {:.4} {:.4} RG 0.5 w {:.2} {:.2} m {:.2} {:.2} l S Q",
                    BORDER_LIGHT.r, BORDER_LIGHT.g, BORDER_LIGHT.b, MARGIN_X, rule_y, right_x, rule_y
                );
                let left_enc = encode_pdf_string(&footer_left);
                let _ = writeln!(
                    page_stream,
                    "BT /F1 7.20 Tf {:.4} {:.4} {:.4} rg 1 0 0 1 {:.2} {:.2} Tm ({}) Tj ET",
                    SLATE_MUTED.r, SLATE_MUTED.g, SLATE_MUTED.b, MARGIN_X, text_y, left_enc
                );
                let right_label = format!("Page {page_no} of {total_pages}");
                let rw = measure_text_width(&right_label, Font::HelveticaBold, 7.5);
                let rx = MARGIN_X + (cw - rw).max(0.0);
                let right_enc = encode_pdf_string(&right_label);
                let _ = writeln!(
                    page_stream,
                    "BT /F2 7.50 Tf {:.4} {:.4} {:.4} rg 1 0 0 1 {:.2} {:.2} Tm ({}) Tj ET",
                    SLATE_DARK.r, SLATE_DARK.g, SLATE_DARK.b, rx, text_y, right_enc
                );
            }
        }

        // Assemble PDF indirect objects cleanly.
        let mut objects: Vec<Vec<u8>> = Vec::new();
        let reserve = |objs: &mut Vec<Vec<u8>>| -> usize {
            objs.push(Vec::new());
            objs.len() // 1-based object number
        };

        let catalog_id = reserve(&mut objects);
        let pages_id = reserve(&mut objects);
        let font_f1_id = reserve(&mut objects);
        let font_f2_id = reserve(&mut objects);
        let font_f3_id = reserve(&mut objects);
        let info_id = reserve(&mut objects);

        // Shared WinAnsi /ToUnicode CMap stream (ISO 32000-1 §9.10.3 / ISO 19005-3 §6.2.11.7.2).
        let tounicode_bytes = crate::ttf::build_winansi_tounicode_cmap();
        let tounicode_id = reserve(&mut objects);
        let mut tounicode_obj = Vec::with_capacity(tounicode_bytes.len() + 64);
        let _ = write!(
            tounicode_obj,
            "<< /Length {} >>\nstream\n",
            tounicode_bytes.len()
        );
        tounicode_obj.extend_from_slice(&tounicode_bytes);
        tounicode_obj.extend_from_slice(b"\nendstream");
        objects[tounicode_id - 1] = tounicode_obj;

        // Real embedded SIL OFL 1.1 TrueType fonts (LiberationSans-Regular, LiberationSans-Bold,
        // LiberationMono-Regular) with /FontDescriptor, FlateDecode /FontFile2 (/Length1),
        // exact /FirstChar 32 /LastChar 255 /Widths, /Encoding /WinAnsiEncoding, and /ToUnicode.
        for (font_obj_id, font_kind) in [
            (font_f1_id, Font::Helvetica),
            (font_f2_id, Font::HelveticaBold),
            (font_f3_id, Font::Courier),
        ] {
            let ttf = crate::ttf::embedded_font(font_kind);
            let ff2_id = reserve(&mut objects);
            let mut ff2_obj = Vec::with_capacity(ttf.flate_bytes.len() + 96);
            let _ = write!(
                ff2_obj,
                "<< /Filter /FlateDecode /Length {} /Length1 {} >>\nstream\n",
                ttf.flate_bytes.len(),
                ttf.raw_len
            );
            ff2_obj.extend_from_slice(&ttf.flate_bytes);
            ff2_obj.extend_from_slice(b"\nendstream");
            objects[ff2_id - 1] = ff2_obj;

            let fd_id = reserve(&mut objects);
            let fd_dict = format!(
                "<< /Type /FontDescriptor /FontName /{} /Flags {} /FontBBox [{} {} {} {}] \
                 /ItalicAngle {:.2} /Ascent {} /Descent {} /CapHeight {} /StemV {} \
                 /FontFile2 {} 0 R >>",
                ttf.base_font,
                ttf.flags,
                ttf.bbox[0],
                ttf.bbox[1],
                ttf.bbox[2],
                ttf.bbox[3],
                ttf.italic_angle,
                ttf.ascent,
                ttf.descent,
                ttf.cap_height,
                ttf.stem_v,
                ff2_id
            );
            objects[fd_id - 1] = fd_dict.into_bytes();

            let widths_str = ttf
                .winansi_widths
                .iter()
                .map(|w| w.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            let font_dict = format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /{} /FirstChar 32 /LastChar 255 \
                 /Widths [ {} ] /Encoding /WinAnsiEncoding /FontDescriptor {} 0 R \
                 /ToUnicode {} 0 R >>",
                ttf.base_font, widths_str, fd_id, tounicode_id
            );
            objects[font_obj_id - 1] = font_dict.into_bytes();
        }

        // Pages & Flate-compressed content streams.
        let mut page_obj_ids = Vec::with_capacity(total_pages);
        for page_stream in &self.pages {
            let compressed = flate_compress(page_stream.as_bytes())?;
            let stream_id = reserve(&mut objects);
            let mut stream_obj = Vec::with_capacity(compressed.len() + 96);
            let _ = write!(
                stream_obj,
                "<< /Filter /FlateDecode /Length {} >>\nstream\n",
                compressed.len()
            );
            stream_obj.extend_from_slice(&compressed);
            stream_obj.extend_from_slice(b"\nendstream");
            objects[stream_id - 1] = stream_obj;

            let page_id = reserve(&mut objects);
            let page_dict = format!(
                "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {w:.2} {h:.2}] \
                 /Resources << /Font << /F1 {font_f1_id} 0 R /F2 {font_f2_id} 0 R /F3 {font_f3_id} 0 R >> >> \
                 /Contents {stream_id} 0 R >>"
            );
            objects[page_id - 1] = page_dict.into_bytes();
            page_obj_ids.push(page_id);
        }

        let kids_str = page_obj_ids
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");
        objects[pages_id - 1] =
            format!("<< /Type /Pages /Kids [ {kids_str} ] /Count {total_pages} >>").into_bytes();

        // /Info dictionary (UTF-16BE hex with BOM whenever non-ASCII per ISO 32000-1 §7.9.2.2
        // & ISO 19005-3 §6.6.2.3.1 so /Info matches UTF-8 XMP losslessly).
        let pdf_date = format_pdf_date(self.meta.created_at);
        let producer = "BOMCAD Pure-Rust PDF 1.7 / PDF/A-3b Engine";
        objects[info_id - 1] = format!(
            "<< /Title {} /Subject {} /Author {} /Creator {} /Producer {} /CreationDate ({}) /ModDate ({}) >>",
            encode_pdf_text_token(&self.meta.title),
            encode_pdf_text_token(&self.meta.subject),
            encode_pdf_text_token(&self.meta.author),
            encode_pdf_text_token(&self.meta.creator),
            encode_pdf_text_token(producer),
            pdf_date,
            pdf_date,
        )
        .into_bytes();

        // Optional PDF/A-3b hybrid XML attachment, OutputIntents (sRGB ICC), and XMP Metadata.
        let catalog_body = if let Some(att) = &self.pdfa3 {
            // 1. EmbeddedFile stream.
            let ef_stream_id = reserve(&mut objects);
            let raw_len = att.xml_bytes.len();
            let (payload, filter_clause) = if att.compress_stream {
                (flate_compress(&att.xml_bytes)?, "/Filter /FlateDecode ")
            } else {
                (att.xml_bytes.clone(), "")
            };
            let mut ef_obj = Vec::with_capacity(payload.len() + 256);
            let _ = write!(
                ef_obj,
                "<< /Type /EmbeddedFile /Subtype /text#2Fxml {filter_clause}/Length {} \
                 /Params << /Size {raw_len} /CreationDate ({pdf_date}) /ModDate ({pdf_date}) >> >>\nstream\n",
                payload.len()
            );
            ef_obj.extend_from_slice(&payload);
            ef_obj.extend_from_slice(b"\nendstream");
            objects[ef_stream_id - 1] = ef_obj;

            // 2. Filespec with /AFRelationship /Alternative.
            let filespec_id = reserve(&mut objects);
            let fname_enc = encode_pdf_string(&att.filename);
            let uf_token = if att.filename.is_ascii() {
                format!("({fname_enc})")
            } else {
                encode_pdf_utf16be_hex(&att.filename)
            };
            let desc_token = encode_pdf_text_token(&att.description);
            objects[filespec_id - 1] = format!(
                "<< /Type /Filespec /F ({fname_enc}) /UF {uf_token} /Desc {desc_token} \
                 /AFRelationship /Alternative /EF << /F {ef_stream_id} 0 R /UF {ef_stream_id} 0 R >> >>"
            )
            .into_bytes();

            // 3. Real minimal valid sRGB ICC v2.1 profile stream + /OutputIntent.
            let icc_raw = build_minimal_srgb_icc_profile();
            let icc_compressed = flate_compress(&icc_raw)?;
            let icc_id = reserve(&mut objects);
            let mut icc_obj = Vec::with_capacity(icc_compressed.len() + 128);
            let _ = write!(
                icc_obj,
                "<< /N 3 /Filter /FlateDecode /Length {} >>\nstream\n",
                icc_compressed.len()
            );
            icc_obj.extend_from_slice(&icc_compressed);
            icc_obj.extend_from_slice(b"\nendstream");
            objects[icc_id - 1] = icc_obj;

            let output_intent_id = reserve(&mut objects);
            objects[output_intent_id - 1] = format!(
                "<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier (sRGB IEC61966-2.1) \
                 /RegistryName (http://www.color.org) /Info (sRGB IEC61966-2.1) \
                 /DestOutputProfile {icc_id} 0 R >>"
            )
            .into_bytes();

            // 4. Uncompressed XMP Metadata stream (PDF/A-3b forbids compressing /Metadata).
            let xmp_bytes = build_pdfa3_facturx_xmp(&self.meta, producer, att);
            let xmp_id = reserve(&mut objects);
            let mut xmp_obj = Vec::with_capacity(xmp_bytes.len() + 96);
            let _ = write!(
                xmp_obj,
                "<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n",
                xmp_bytes.len()
            );
            xmp_obj.extend_from_slice(&xmp_bytes);
            xmp_obj.extend_from_slice(b"\nendstream");
            objects[xmp_id - 1] = xmp_obj;

            format!(
                "<< /Type /Catalog /Version /1.7 /Pages {pages_id} 0 R \
                 /Names << /EmbeddedFiles << /Names [ {uf_token} {filespec_id} 0 R ] >> >> \
                 /AF [ {filespec_id} 0 R ] \
                 /OutputIntents [ {output_intent_id} 0 R ] \
                 /Metadata {xmp_id} 0 R >>"
            )
        } else {
            format!("<< /Type /Catalog /Version /1.7 /Pages {pages_id} 0 R >>")
        };

        objects[catalog_id - 1] = catalog_body.into_bytes();

        // Serialize final PDF 1.7 file with exact byte offsets in xref.
        let mut out = Vec::with_capacity(16_384);
        // Header + 4 high-bit binary comment bytes (per PDF 1.7 §7.5.2 & ISO 19005-3).
        out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

        let mut offsets = Vec::with_capacity(objects.len());
        for (idx, body) in objects.iter().enumerate() {
            let obj_num = idx + 1;
            offsets.push(out.len());
            let _ = writeln!(out, "{obj_num} 0 obj");
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = out.len();
        let total_objs = objects.len() + 1;
        let _ = writeln!(out, "xref");
        let _ = writeln!(out, "0 {total_objs}");
        out.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            let _ = writeln!(out, "{off:010} 00000 n ");
        }

        let doc_id = compute_pdf_file_id(&self.meta, total_objs, xref_offset);
        let _ = write!(
            out,
            "trailer\n<< /Size {total_objs} /Root {catalog_id} 0 R /Info {info_id} 0 R /ID [<{doc_id}> <{doc_id}>] >>\nstartxref\n{xref_offset}\n%%EOF\n"
        );

        Ok(out)
    }
}

pub(crate) fn flate_compress(data: &[u8]) -> PdfResult<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| PdfError::Compression(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| PdfError::Compression(e.to_string()))
}

pub(crate) fn format_pdf_date(dt: DateTime<Utc>) -> String {
    dt.format("D:%Y%m%d%H%M%SZ").to_string()
}

fn compute_pdf_file_id(meta: &DocumentMeta, total_objs: usize, xref_offset: usize) -> String {
    // Deterministic 128-bit hex file identifier derived via FNV-1a (two independent lanes).
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for b in meta
        .title
        .as_bytes()
        .iter()
        .chain(meta.footer_left.as_bytes())
        .chain(meta.created_at.to_rfc3339().as_bytes())
        .chain(&(total_objs as u64).to_le_bytes())
        .chain(&(xref_offset as u64).to_le_bytes())
    {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= u64::from(*b).rotate_left(3);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    format!("{h1:016X}{h2:016X}")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if matches!(
                c as u32,
                0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0xFFFE | 0xFFFF
            ) => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Builds a valid UTF-8 PDF/A-3b + Factur-X 1.0 / ZUGFeRD 2.x XMP metadata packet.
fn build_pdfa3_facturx_xmp(
    meta: &DocumentMeta,
    producer: &str,
    att: &PdfA3Attachment,
) -> Vec<u8> {
    let iso_date = meta.created_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let title = xml_escape(&meta.title);
    let subject = xml_escape(&meta.subject);
    let author = xml_escape(&meta.author);
    let creator = xml_escape(&meta.creator);
    let producer = xml_escape(producer);
    let filename = xml_escape(&att.filename);
    let doc_type = xml_escape(&att.document_type);
    let version = xml_escape(&att.version);
    let conformance = xml_escape(&att.conformance_level);

    let xmp = format!(
        r#"<?xpacket begin="﻿" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
        xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
      <pdfaid:part>3</pdfaid:part>
      <pdfaid:conformance>B</pdfaid:conformance>
    </rdf:Description>
    <rdf:Description rdf:about=""
        xmlns:dc="http://purl.org/dc/elements/1.1/">
      <dc:title>
        <rdf:Alt>
          <rdf:li xml:lang="x-default">{title}</rdf:li>
        </rdf:Alt>
      </dc:title>
      <dc:creator>
        <rdf:Seq>
          <rdf:li>{author}</rdf:li>
        </rdf:Seq>
      </dc:creator>
      <dc:description>
        <rdf:Alt>
          <rdf:li xml:lang="x-default">{subject}</rdf:li>
        </rdf:Alt>
      </dc:description>
    </rdf:Description>
    <rdf:Description rdf:about=""
        xmlns:pdf="http://ns.adobe.com/pdf/1.3/">
      <pdf:Producer>{producer}</pdf:Producer>
    </rdf:Description>
    <rdf:Description rdf:about=""
        xmlns:xmp="http://ns.adobe.com/xap/1.0/">
      <xmp:CreatorTool>{creator}</xmp:CreatorTool>
      <xmp:CreateDate>{iso_date}</xmp:CreateDate>
      <xmp:ModifyDate>{iso_date}</xmp:ModifyDate>
    </rdf:Description>
    <rdf:Description rdf:about=""
        xmlns:pdfaExtension="http://www.aiim.org/pdfa/ns/extension/"
        xmlns:pdfaSchema="http://www.aiim.org/pdfa/ns/schema#"
        xmlns:pdfaProperty="http://www.aiim.org/pdfa/ns/property#">
      <pdfaExtension:schemas>
        <rdf:Bag>
          <rdf:li rdf:parseType="Resource">
            <pdfaSchema:schema>Factur-X PDFA Extension Schema</pdfaSchema:schema>
            <pdfaSchema:namespaceURI>urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#</pdfaSchema:namespaceURI>
            <pdfaSchema:prefix>fx</pdfaSchema:prefix>
            <pdfaSchema:property>
              <rdf:Seq>
                <rdf:li rdf:parseType="Resource">
                  <pdfaProperty:name>DocumentFileName</pdfaProperty:name>
                  <pdfaProperty:valueType>Text</pdfaProperty:valueType>
                  <pdfaProperty:category>external</pdfaProperty:category>
                  <pdfaProperty:description>The name of the embedded XML document</pdfaProperty:description>
                </rdf:li>
                <rdf:li rdf:parseType="Resource">
                  <pdfaProperty:name>DocumentType</pdfaProperty:name>
                  <pdfaProperty:valueType>Text</pdfaProperty:valueType>
                  <pdfaProperty:category>external</pdfaProperty:category>
                  <pdfaProperty:description>The type of the hybrid document (INVOICE)</pdfaProperty:description>
                </rdf:li>
                <rdf:li rdf:parseType="Resource">
                  <pdfaProperty:name>Version</pdfaProperty:name>
                  <pdfaProperty:valueType>Text</pdfaProperty:valueType>
                  <pdfaProperty:category>external</pdfaProperty:category>
                  <pdfaProperty:description>The Factur-X specification version</pdfaProperty:description>
                </rdf:li>
                <rdf:li rdf:parseType="Resource">
                  <pdfaProperty:name>ConformanceLevel</pdfaProperty:name>
                  <pdfaProperty:valueType>Text</pdfaProperty:valueType>
                  <pdfaProperty:category>external</pdfaProperty:category>
                  <pdfaProperty:description>The conformance level of the embedded XML document</pdfaProperty:description>
                </rdf:li>
              </rdf:Seq>
            </pdfaSchema:property>
          </rdf:li>
        </rdf:Bag>
      </pdfaExtension:schemas>
    </rdf:Description>
    <rdf:Description rdf:about=""
        xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#">
      <fx:DocumentType>{doc_type}</fx:DocumentType>
      <fx:DocumentFileName>{filename}</fx:DocumentFileName>
      <fx:Version>{version}</fx:Version>
      <fx:ConformanceLevel>{conformance}</fx:ConformanceLevel>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#
    );
    xmp.into_bytes()
}

/// Constructs a compact, spec-valid ICC v2.1.0 Display sRGB profile (`IEC 61966-2.1`)
/// with D50-adapted sRGB primaries and gamma 2.2 TRC for PDF/A-3b `/OutputIntents`.
fn build_minimal_srgb_icc_profile() -> Vec<u8> {
    let mut desc_tag = Vec::new();
    let desc_ascii = b"sRGB IEC61966-2.1\0";
    desc_tag.extend_from_slice(b"desc");
    desc_tag.extend_from_slice(&0u32.to_be_bytes());
    desc_tag.extend_from_slice(&(desc_ascii.len() as u32).to_be_bytes());
    desc_tag.extend_from_slice(desc_ascii);
    // Unicode language code (4), unicode count (4), ScriptCode code (2), mac count (1), mac string (67) = 78 bytes
    desc_tag.extend_from_slice(&[0u8; 78]);

    let mut cprt_tag = Vec::new();
    cprt_tag.extend_from_slice(b"text");
    cprt_tag.extend_from_slice(&0u32.to_be_bytes());
    cprt_tag.extend_from_slice(b"BOMCAD Public Domain sRGB\0");

    let xyz_tag = |x: i32, y: i32, z: i32| -> Vec<u8> {
        let mut b = Vec::with_capacity(20);
        b.extend_from_slice(b"XYZ ");
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(&x.to_be_bytes());
        b.extend_from_slice(&y.to_be_bytes());
        b.extend_from_slice(&z.to_be_bytes());
        b
    };

    // Standard ICC v2 sRGB D65 media white point & D50-adapted primaries (s15Fixed16Number).
    let wtpt_tag = xyz_tag(0x0000_F351, 0x0001_0000, 0x0001_16CC);
    let rxyz_tag = xyz_tag(0x0000_6FA2, 0x0000_38F5, 0x0000_0390);
    let gxyz_tag = xyz_tag(0x0000_6299, 0x0000_B785, 0x0000_18DA);
    let bxyz_tag = xyz_tag(0x0000_24A0, 0x0000_0F84, 0x0000_B6CF);

    // 1-entry gamma 2.2 curve (`u8Fixed8Number` 0x0233 = 2.1992).
    let mut curv_tag = Vec::with_capacity(14);
    curv_tag.extend_from_slice(b"curv");
    curv_tag.extend_from_slice(&0u32.to_be_bytes());
    curv_tag.extend_from_slice(&1u32.to_be_bytes());
    curv_tag.extend_from_slice(&0x0233u16.to_be_bytes());

    let unique_tags: &[(&[u8; 4], &[u8])] = &[
        (b"desc", &desc_tag),
        (b"cprt", &cprt_tag),
        (b"wtpt", &wtpt_tag),
        (b"rXYZ", &rxyz_tag),
        (b"gXYZ", &gxyz_tag),
        (b"bXYZ", &bxyz_tag),
        (b"rTRC", &curv_tag),
    ];

    // 9 tag table entries (gTRC and bTRC alias rTRC's offset & size).
    let tag_count: u32 = 9;
    let table_start = 128usize;
    let data_start = table_start + 4 + (tag_count as usize) * 12;

    let mut data_buf = Vec::new();
    let mut tag_entries: Vec<([u8; 4], u32, u32)> = Vec::with_capacity(9);
    let mut trc_loc = (0u32, 0u32);

    for &(sig, bytes) in unique_tags {
        while !(data_start + data_buf.len()).is_multiple_of(4) {
            data_buf.push(0);
        }
        let off = (data_start + data_buf.len()) as u32;
        let len = bytes.len() as u32;
        data_buf.extend_from_slice(bytes);
        tag_entries.push((*sig, off, len));
        if sig == b"rTRC" {
            trc_loc = (off, len);
        }
    }
    tag_entries.push((*b"gTRC", trc_loc.0, trc_loc.1));
    tag_entries.push((*b"bTRC", trc_loc.0, trc_loc.1));
    while !(data_start + data_buf.len()).is_multiple_of(4) {
        data_buf.push(0);
    }

    let total_size = (data_start + data_buf.len()) as u32;
    let mut icc = vec![0u8; 128];
    icc[0..4].copy_from_slice(&total_size.to_be_bytes());
    icc[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes()); // v2.1.0
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"RGB ");
    icc[20..24].copy_from_slice(b"XYZ ");
    // Creation date: 2026-01-01 00:00:00
    icc[24..26].copy_from_slice(&2026u16.to_be_bytes());
    icc[26..28].copy_from_slice(&1u16.to_be_bytes());
    icc[28..30].copy_from_slice(&1u16.to_be_bytes());
    icc[36..40].copy_from_slice(b"acsp");
    icc[48..52].copy_from_slice(b"none");
    // PCS illuminant D50: X=0.9642, Y=1.0, Z=0.8249
    icc[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
    icc[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    icc[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());
    icc[80..84].copy_from_slice(b"BCAD");

    icc.extend_from_slice(&tag_count.to_be_bytes());
    for (sig, off, len) in tag_entries {
        icc.extend_from_slice(&sig);
        icc.extend_from_slice(&off.to_be_bytes());
        icc.extend_from_slice(&len.to_be_bytes());
    }
    icc.extend_from_slice(&data_buf);
    icc
}

// ============================================================================
// Strict PDF/A-3b + Factur-X Container Verifier & Embedded XML Extractor
// ============================================================================

/// Maximum permitted embedded XML attachment size (16 MiB) when extracting from PDF streams,
/// defending against FlateDecode decompression bombs (CWE-409).
pub const MAX_EMBEDDED_XML_BYTES: usize = 16 * 1024 * 1024;

/// Maximum `/Prev` incremental xref chain depth allowed during parsing.
const MAX_XREF_PREV_DEPTH: usize = 1024;

/// Strictly verifies an ISO 19005-3 PDF/A-3b + Factur-X / ZUGFeRD hybrid container and returns
/// `(filename, exact_xml_bytes)`.
///
/// Enforces:
/// - Full `xref` + trailer `/Prev` chain resolution (with cycle detection; newer revisions override older).
/// - Strict stream `/Filter` decoding (single name or filter array; explicit error on unsupported filters).
/// - Catalog `/AF` AND `/Names -> /EmbeddedFiles` linkage (NO orphan-object fallback).
/// - Valid `/Filespec` `/AFRelationship`, canonical `.xml` filename matching XMP `fx:DocumentFileName`,
///   and XML MIME `/Subtype` (`/text#2Fxml` or `/application#2Fxml`).
/// - Uncompressed `/Metadata` XMP stream containing `pdfaid:part` = `3` and `pdfaid:conformance` = `B`.
/// - `/OutputIntents` containing `/GTS_PDFA1` with a valid ICC `/DestOutputProfile` stream (`acsp`).
/// - Embedded font programs (`/FontFile`, `/FontFile2`, or `/FontFile3`, or `/CharProcs` for Type3)
///   on every font referenced by every page.
pub fn verify_pdfa3_facturx_container(pdf_bytes: &[u8]) -> Result<(String, Vec<u8>), String> {
    verify_pdfa3_facturx_container_inner(pdf_bytes).map_err(|e| e.to_string())
}

/// Real PDF object parser and strict PDF/A-3b container verifier that extracts the linked Factur-X
/// / ZUGFeRD XML attachment (`/Type /Filespec` -> `/EF` -> `/Type /EmbeddedFile` stream) and
/// returns `(filename, exact_xml_bytes)`.
pub fn extract_embedded_xml(pdf_bytes: &[u8]) -> PdfResult<(String, Vec<u8>)> {
    verify_pdfa3_facturx_container_inner(pdf_bytes)
}

/// Maximum indirect reference chain length chased during strict object resolution.
const MAX_INDIRECT_REF_CHAIN: usize = 16;

/// Role tag for visited-object cycle prevention during recursive PDF verification so visiting
/// an object in one role never skips verifying the same object when referenced in another role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PdfObjRole {
    Resources,
    FontMap,
    XObjectMap,
    XObject,
    PatternMap,
    Pattern,
    AnnotsArray,
    Annot,
    AppearanceDict,
    AppearanceEntry,
    ExtGStateMap,
    ExtGState,
    SoftMask,
    AcroForm,
}

fn verify_pdfa3_facturx_container_inner(pdf_bytes: &[u8]) -> PdfResult<(String, Vec<u8>)> {
    if !pdf_bytes.starts_with(b"%PDF-") {
        return Err(PdfError::Parse("input does not start with %PDF- header".into()));
    }

    // 1. Parse `startxref` -> `xref` table walking full trailer `/Prev` chain.
    let (xref_offsets, trailer_dict, all_trailers) = parse_xref_and_trailer(pdf_bytes)?;

    // Reject encrypted PDFs (ISO 19005-3 §6.1.4 forbids any non-null `/Encrypt` trailer entry).
    for tr in &all_trailers {
        if let Some(enc_val) = find_dict_entry_unique(tr, b"/Encrypt", "PDF trailer")?
            && !resolves_to_pdf_null(&enc_val, &xref_offsets, pdf_bytes)?
        {
            return Err(PdfError::Parse(
                "PDF/A-3b forbids encrypted PDFs (non-null trailer /Encrypt entry; ISO 19005-3 §6.1.4)"
                    .into(),
            ));
        }
    }

    // 2. Resolve Catalog via trailer `/Root`.
    let root_obj_num = parse_indirect_ref_after_key_unique(&trailer_dict, b"/Root", "PDF trailer")?
        .ok_or_else(|| PdfError::Parse("PDF trailer missing /Root Catalog reference".into()))?;
    let catalog_body = slice_indirect_object(pdf_bytes, &xref_offsets, root_obj_num)?;
    let _ = parse_dict_entries_unique(&catalog_body, "PDF Catalog")?;
    if let Some(cat_type) = parse_name_after_key_unique(&catalog_body, b"/Type", "PDF Catalog")?
        && cat_type != "Catalog"
    {
        return Err(PdfError::Parse(format!(
            "/Root object {root_obj_num} has /Type /{cat_type}, expected /Catalog"
        )));
    }

    // 3. Collect Catalog `/AF` and `/Names -> /EmbeddedFiles` references (NO orphan fallback!).
    let af_refs = resolve_array_refs_after_key_unique(
        &catalog_body,
        b"/AF",
        &xref_offsets,
        pdf_bytes,
        "Catalog /AF",
    )?;

    let mut ef_visited = BTreeSet::from([root_obj_num]);
    let ef_entries = collect_embedded_files_with_names_from_catalog(
        &catalog_body,
        &xref_offsets,
        pdf_bytes,
        &mut ef_visited,
    )?;

    if af_refs.is_empty() && ef_entries.is_empty() {
        return Err(PdfError::EmbeddedXmlNotFound(
            "PDF Catalog has neither /AF nor /Names /EmbeddedFiles; no hybrid XML attachments"
                .into(),
        ));
    }
    if af_refs.is_empty() {
        return Err(PdfError::Parse(
            "PDF/A-3b container missing Catalog /AF associated files array".into(),
        ));
    }
    if ef_entries.is_empty() {
        return Err(PdfError::Parse(
            "PDF/A-3b container missing Catalog /Names -> /EmbeddedFiles name tree".into(),
        ));
    }

    // 4. Verify uncompressed `/Metadata` XMP stream with `pdfaid:part = 3`,
    //    `pdfaid:conformance = B`, and `fx:DocumentFileName` ending with `.xml`.
    let xmp_doc_filename = verify_pdfa3_xmp_metadata(&catalog_body, &xref_offsets, pdf_bytes)?;

    // 5. Verify `/OutputIntents` contains `/GTS_PDFA1` with a valid ICC `/DestOutputProfile`.
    verify_pdfa3_output_intents(&catalog_body, &xref_offsets, pdf_bytes)?;

    // 6. Verify every page font (plus XObject, Pattern, Type3, Annot /AP, ExtGState /SMask /G,
    //    and Catalog /AcroForm /DR) embeds its font program (`/FontFile`, `/FontFile2`, `/FontFile3`).
    verify_pdfa3_page_fonts(&catalog_body, &xref_offsets, pdf_bytes, root_obj_num)?;

    // 7. Audit ALL Catalog `/AF` and `/Names -> /EmbeddedFiles` entries without early return so
    //    duplicate matching XMLs, invalid `/AFRelationship` or MIME `/Subtype`, and unlinked XMLs
    //    are always caught.
    let af_set: BTreeSet<usize> = af_refs.iter().copied().collect();
    let ef_obj_set: BTreeSet<usize> = ef_entries.iter().map(|(_, obj)| *obj).collect();
    let mut first_err: Option<PdfError> = None;
    let mut matched_xml: Option<(String, Vec<u8>)> = None;

    for (tree_name, fs_obj_num) in &ef_entries {
        if !af_set.contains(fs_obj_num) {
            let fs_body = slice_indirect_object(pdf_bytes, &xref_offsets, *fs_obj_num)?;
            let _ = parse_dict_entries_unique(
                &fs_body,
                &format!("/Filespec object {fs_obj_num}"),
            )?;
            let (uf_name, f_name) =
                extract_filespec_filenames(&fs_body, *fs_obj_num, &xref_offsets, pdf_bytes)?;
            let fname = uf_name.or(f_name).unwrap_or_default();
            if fname.to_ascii_lowercase().ends_with(".xml")
                || fname == xmp_doc_filename
                || tree_name.to_ascii_lowercase().ends_with(".xml")
                || tree_name == &xmp_doc_filename
            {
                if first_err.is_none() {
                    first_err = Some(PdfError::Parse(format!(
                        "XML /Filespec object {fs_obj_num} ('{fname}') is listed in /Names /EmbeddedFiles but not linked in Catalog /AF"
                    )));
                }
            } else {
                // Still validate companion PDF/A-3b Filespec requirements (/AFRelationship & MIME /Subtype).
                if let Err(e) = try_extract_verified_xml_filespec(
                    *fs_obj_num,
                    Some(tree_name.as_str()),
                    &xmp_doc_filename,
                    pdf_bytes,
                    &xref_offsets,
                ) && first_err.is_none()
                {
                    first_err = Some(e);
                }
            }
            continue;
        }
        match try_extract_verified_xml_filespec(
            *fs_obj_num,
            Some(tree_name.as_str()),
            &xmp_doc_filename,
            pdf_bytes,
            &xref_offsets,
        ) {
            Ok(Some(found)) => {
                if matched_xml.is_some() {
                    return Err(PdfError::Parse(format!(
                        "PDF/A-3b container has multiple XML /Filespec attachments matching '{xmp_doc_filename}'"
                    )));
                }
                matched_xml = Some(found);
            }
            Ok(None) => {}
            Err(e @ PdfError::Compression(_)) => return Err(e),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    // Check every Catalog `/AF` entry not listed in `/Names -> /EmbeddedFiles`.
    for fs_obj_num in &af_refs {
        if ef_obj_set.contains(fs_obj_num) {
            continue;
        }
        let fs_body = slice_indirect_object(pdf_bytes, &xref_offsets, *fs_obj_num)?;
        let _ = parse_dict_entries_unique(&fs_body, &format!("/Filespec object {fs_obj_num}"))?;
        let (uf_name, f_name) =
            extract_filespec_filenames(&fs_body, *fs_obj_num, &xref_offsets, pdf_bytes)?;
        let fname = uf_name.or(f_name).unwrap_or_default();
        if fname.to_ascii_lowercase().ends_with(".xml") || fname == xmp_doc_filename {
            return Err(PdfError::Parse(format!(
                "XML /Filespec object {fs_obj_num} ('{fname}') is listed in Catalog /AF but not linked in Catalog /Names -> /EmbeddedFiles"
            )));
        }
        // Validate non-XML companion `/AF` entry still complies with PDF/A-3b `/AFRelationship` & MIME `/Subtype`.
        verify_non_xml_companion_filespec(&fs_body, *fs_obj_num, &xref_offsets, pdf_bytes)?;
    }

    if let Some(err) = first_err {
        return Err(err);
    }

    if let Some(found) = matched_xml {
        return Ok(found);
    }

    Err(PdfError::Parse(format!(
        "no linked /AF + /Names /EmbeddedFiles XML attachment matching XMP fx:DocumentFileName '{xmp_doc_filename}'"
    )))
}

fn verify_pdfa3_xmp_metadata(
    catalog_body: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<String> {
    let meta_obj_num =
        parse_indirect_ref_after_key_unique(catalog_body, b"/Metadata", "PDF Catalog")?
            .ok_or_else(|| {
                PdfError::Parse("PDF/A-3b container missing Catalog /Metadata XMP stream".into())
            })?;
    let meta_body = slice_indirect_object(pdf_bytes, xref_offsets, meta_obj_num)?;
    let meta_dict = extract_stream_dict_slice(&meta_body)?;
    let _ = parse_dict_entries_unique(meta_dict, &format!("/Metadata object {meta_obj_num}"))?;

    match parse_name_after_key_unique(meta_dict, b"/Type", "/Metadata")?.as_deref() {
        Some("Metadata") => {}
        other => {
            return Err(PdfError::Parse(format!(
                "Catalog /Metadata object {meta_obj_num} must have /Type /Metadata (got {other:?})"
            )));
        }
    }
    match parse_name_after_key_unique(meta_dict, b"/Subtype", "/Metadata")?.as_deref() {
        Some("XML") => {}
        other => {
            return Err(PdfError::Parse(format!(
                "Catalog /Metadata object {meta_obj_num} must have /Subtype /XML (got {other:?})"
            )));
        }
    }
    if !find_dict_entries_unique(meta_dict, b"/Filter", "/Metadata")?.is_empty() {
        return Err(PdfError::Parse(
            "PDF/A-3b forbids compressed /Metadata XMP stream (ISO 19005-3 §6.6.2.1)".into(),
        ));
    }

    let xmp_bytes = extract_stream_bytes(&meta_body, meta_obj_num, xref_offsets, pdf_bytes)?;
    let xmp_str = std::str::from_utf8(&xmp_bytes)
        .map_err(|_| PdfError::Parse("Catalog /Metadata XMP stream is not valid UTF-8".into()))?;
    parse_and_verify_pdfa3_xmp(xmp_str)
}

fn verify_pdfa3_output_intents(
    catalog_body: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<()> {
    let arr_bytes = resolve_array_bytes_after_key_unique(
        catalog_body,
        b"/OutputIntents",
        xref_offsets,
        pdf_bytes,
        "Catalog /OutputIntents",
    )?
    .ok_or_else(|| {
        PdfError::Parse(
            "PDF/A-3b container missing Catalog /OutputIntents array (ISO 19005-3 §6.2.4)".into(),
        )
    })?;

    let intents = extract_dicts_or_refs_from_bracket_array(&arr_bytes, xref_offsets, pdf_bytes)?;
    let mut found_valid_pdfa_intent = false;
    for intent_dict in intents {
        let _ = parse_dict_entries_unique(&intent_dict, "Catalog /OutputIntent")?;
        if let Some(ty) = parse_name_after_key_unique(&intent_dict, b"/Type", "/OutputIntent")?
            && ty != "OutputIntent"
        {
            continue;
        }
        if parse_name_after_key_unique(&intent_dict, b"/S", "/OutputIntent")?.as_deref()
            != Some("GTS_PDFA1")
        {
            continue;
        }
        let Some(icc_obj_num) = parse_indirect_ref_after_key_unique(
            &intent_dict,
            b"/DestOutputProfile",
            "/OutputIntent",
        )?
        else {
            return Err(PdfError::Parse(
                "PDF/A-3b /OutputIntent /GTS_PDFA1 missing /DestOutputProfile ICC profile stream"
                    .into(),
            ));
        };
        let icc_body = slice_indirect_object(pdf_bytes, xref_offsets, icc_obj_num)?;
        let icc_bytes = extract_stream_bytes(&icc_body, icc_obj_num, xref_offsets, pdf_bytes)?;
        if icc_bytes.len() < 128 || &icc_bytes[36..40] != b"acsp" {
            return Err(PdfError::Parse(format!(
                "PDF/A-3b /DestOutputProfile object {icc_obj_num} is not a valid ICC profile (missing 'acsp' header)"
            )));
        }
        found_valid_pdfa_intent = true;
    }

    if found_valid_pdfa_intent {
        Ok(())
    } else {
        Err(PdfError::Parse(
            "PDF/A-3b container missing /OutputIntents entry with /S /GTS_PDFA1 and valid ICC profile"
                .into(),
        ))
    }
}

const MAX_PDF_RESOURCE_DEPTH: usize = 64;

fn verify_pdfa3_page_fonts(
    catalog_body: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    root_obj_num: usize,
) -> PdfResult<()> {
    let pages_obj_num =
        parse_indirect_ref_after_key_unique(catalog_body, b"/Pages", "PDF Catalog")?
            .ok_or_else(|| {
                PdfError::Parse("PDF/A-3b Catalog missing /Pages page tree reference".into())
            })?;
    let mut visited_nodes = BTreeSet::from([root_obj_num]);
    let mut visited_objs: BTreeSet<(PdfObjRole, usize)> = BTreeSet::new();
    let mut verified_fonts = BTreeSet::new();
    let mut page_count = 0usize;
    verify_page_tree_node(
        pages_obj_num,
        &[],
        xref_offsets,
        pdf_bytes,
        &mut visited_nodes,
        &mut visited_objs,
        &mut verified_fonts,
        &mut page_count,
    )?;
    if page_count == 0 {
        return Err(PdfError::Parse(
            "PDF/A-3b container has zero /Page objects".into(),
        ));
    }

    // Also audit Catalog `/AcroForm -> /DR` default resources (ISO 32000-1 §12.7.2).
    for acro_val in find_dict_entries_unique(catalog_body, b"/AcroForm", "PDF Catalog")? {
        if let Some((acro_dict, _)) = resolve_dict_value_strict(
            &acro_val,
            xref_offsets,
            pdf_bytes,
            &mut visited_objs,
            PdfObjRole::AcroForm,
            "Catalog /AcroForm",
        )? {
            for dr_val in find_dict_entries_unique(&acro_dict, b"/DR", "Catalog /AcroForm")? {
                if let Some((dr_dict, _)) = resolve_dict_value_strict(
                    &dr_val,
                    xref_offsets,
                    pdf_bytes,
                    &mut visited_objs,
                    PdfObjRole::Resources,
                    "Catalog /AcroForm /DR",
                )? {
                    verify_resources_dict(
                        &dr_dict,
                        xref_offsets,
                        pdf_bytes,
                        &mut visited_objs,
                        &mut verified_fonts,
                        0,
                    )?;
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn verify_page_tree_node(
    node_obj_num: usize,
    inherited_resources: &[(Vec<u8>, Option<usize>)],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_nodes: &mut BTreeSet<usize>,
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    verified_fonts: &mut BTreeSet<usize>,
    page_count: &mut usize,
) -> PdfResult<()> {
    if !visited_nodes.insert(node_obj_num) {
        return Err(PdfError::Parse(format!(
            "cyclic /Pages tree reference involving object {node_obj_num}"
        )));
    }
    let node_body = slice_indirect_object(pdf_bytes, xref_offsets, node_obj_num)?;
    let _ = parse_dict_entries_unique(&node_body, &format!("page tree node {node_obj_num}"))?;

    // Resolve each own `/Resources` entry (chasing indirect refs) BEFORE deciding whether it
    // overrides `inherited_resources`; if all own entries resolve to `null`, inherit per ISO 32000-1 §7.3.9.
    let mut own_resolved_res: Vec<(Vec<u8>, Option<usize>)> = Vec::new();
    for raw_res in find_dict_entries_unique(
        &node_body,
        b"/Resources",
        &format!("page tree node {node_obj_num}"),
    )? {
        if let Some(resolved) = resolve_dict_chain_unmarked(
            &raw_res,
            xref_offsets,
            pdf_bytes,
            "page tree /Resources",
        )? {
            own_resolved_res.push(resolved);
        }
    }
    let effective_res: &[(Vec<u8>, Option<usize>)] = if own_resolved_res.is_empty() {
        inherited_resources
    } else {
        &own_resolved_res
    };

    match parse_name_after_key_unique(
        &node_body,
        b"/Type",
        &format!("page tree node {node_obj_num}"),
    )?
    .as_deref()
    {
        Some("Pages") => {
            let kids = resolve_array_refs_after_key_unique(
                &node_body,
                b"/Kids",
                xref_offsets,
                pdf_bytes,
                &format!("/Pages object {node_obj_num} /Kids"),
            )?;
            for kid_obj in kids {
                verify_page_tree_node(
                    kid_obj,
                    effective_res,
                    xref_offsets,
                    pdf_bytes,
                    visited_nodes,
                    visited_objs,
                    verified_fonts,
                    page_count,
                )?;
            }
        }
        Some("Page") => {
            *page_count += 1;
            for (res_dict, res_obj_opt) in effective_res {
                if let Some(obj_id) = res_obj_opt
                    && !visited_objs.insert((PdfObjRole::Resources, *obj_id))
                {
                    continue;
                }
                verify_resources_dict(
                    res_dict,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    verified_fonts,
                    0,
                )?;
            }
            verify_page_annotations(
                &node_body,
                xref_offsets,
                pdf_bytes,
                visited_objs,
                verified_fonts,
            )?;
        }
        other => {
            return Err(PdfError::Parse(format!(
                "unexpected /Type {other:?} in page tree object {node_obj_num}"
            )));
        }
    }
    visited_nodes.remove(&node_obj_num);
    Ok(())
}

fn is_stream_body(body: &[u8]) -> bool {
    let first = skip_pdf_ws_and_comments(body, 0);
    if !body[first..].starts_with(b"<<") {
        return false;
    }
    if let Some(dict_end) = find_dict_end(body, first) {
        let after = skip_pdf_ws_and_comments(body, dict_end);
        body[after..].starts_with(b"stream")
            && matches!(body.get(after + 6), Some(b'\n' | b'\r'))
    } else {
        false
    }
}

/// Chases an optional chain of indirect references (up to [`MAX_INDIRECT_REF_CHAIN`] hops, with
/// per-call cycle detection) without mutating a global visited set, validating that any non-null
/// resolved target is a well-formed PDF dictionary with unique keys.
fn resolve_dict_chain_unmarked(
    val: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    context: &str,
) -> PdfResult<Option<(Vec<u8>, Option<usize>)>> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    let mut resolved_obj: Option<usize> = None;

    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect reference chain involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            current = slice_indirect_object(pdf_bytes, xref_offsets, obj_num)?;
            resolved_obj = Some(obj_num);
            continue;
        }
        if trimmed.starts_with(b"<<") {
            let end = find_dict_end(trimmed, 0)
                .ok_or_else(|| PdfError::Parse(format!("unclosed dictionary in {context}")))?;
            if resolved_obj.is_none()
                && skip_pdf_ws_and_comments(trimmed, end) != trimmed.len()
            {
                return Err(PdfError::Parse(format!(
                    "trailing tokens after inline dictionary in {context}"
                )));
            }
            let _ = parse_dict_entries_unique(&trimmed[..end], context)?;
            let out = if resolved_obj.is_some() {
                current
            } else {
                trimmed[..end].to_vec()
            };
            return Ok(Some((out, resolved_obj)));
        }
        return Err(PdfError::Parse(format!(
            "expected dictionary or indirect reference in {context}"
        )));
    }

    Err(PdfError::Parse(format!(
        "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn resolve_dict_value_strict(
    val: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    role: PdfObjRole,
    context: &str,
) -> PdfResult<Option<(Vec<u8>, Option<usize>)>> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    let mut resolved_obj: Option<usize> = None;

    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect reference chain involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            if visited_objs.contains(&(role, obj_num)) {
                return Ok(None);
            }
            current = slice_indirect_object(pdf_bytes, xref_offsets, obj_num)?;
            resolved_obj = Some(obj_num);
            continue;
        }
        if trimmed.starts_with(b"<<") {
            let end = find_dict_end(trimmed, 0)
                .ok_or_else(|| PdfError::Parse(format!("unclosed dictionary in {context}")))?;
            if resolved_obj.is_none()
                && skip_pdf_ws_and_comments(trimmed, end) != trimmed.len()
            {
                return Err(PdfError::Parse(format!(
                    "trailing tokens after inline dictionary in {context}"
                )));
            }
            let _ = parse_dict_entries_unique(&trimmed[..end], context)?;
            for id in chain_visited {
                visited_objs.insert((role, id));
            }
            let out = if resolved_obj.is_some() {
                current
            } else {
                trimmed[..end].to_vec()
            };
            return Ok(Some((out, resolved_obj)));
        }
        return Err(PdfError::Parse(format!(
            "expected dictionary or indirect reference in {context}"
        )));
    }

    Err(PdfError::Parse(format!(
        "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn verify_resources_dict(
    res_dict: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    verified_fonts: &mut BTreeSet<usize>,
    depth: usize,
) -> PdfResult<()> {
    if depth > MAX_PDF_RESOURCE_DEPTH {
        return Err(PdfError::Parse(format!(
            "PDF /Resources nesting exceeds maximum depth ({MAX_PDF_RESOURCE_DEPTH})"
        )));
    }
    let _ = parse_dict_entries_unique(res_dict, "/Resources")?;

    // 1. Verify every font in `/Resources /Font`.
    for font_res_val in find_dict_entries_unique(res_dict, b"/Font", "/Resources")? {
        if let Some((font_res_dict, _)) = resolve_dict_value_strict(
            &font_res_val,
            xref_offsets,
            pdf_bytes,
            visited_objs,
            PdfObjRole::FontMap,
            "/Resources /Font",
        )? {
            for (font_alias, font_val) in
                parse_dict_entries_unique(&font_res_dict, "/Resources /Font")?
            {
                verify_single_page_font(
                    &font_alias,
                    &font_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    verified_fonts,
                    depth + 1,
                )?;
            }
        }
    }

    // 2. Recurse into Form XObjects (`/Resources /XObject` where `/Subtype /Form`) -> `/Resources`.
    for xobj_res_val in find_dict_entries_unique(res_dict, b"/XObject", "/Resources")? {
        if let Some((xobj_res_dict, _)) = resolve_dict_value_strict(
            &xobj_res_val,
            xref_offsets,
            pdf_bytes,
            visited_objs,
            PdfObjRole::XObjectMap,
            "/Resources /XObject",
        )? {
            for (_xobj_alias, xobj_val) in
                parse_dict_entries_unique(&xobj_res_dict, "/Resources /XObject")?
            {
                let Some((xobj_body, _)) = resolve_dict_value_strict(
                    &xobj_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::XObject,
                    "/Resources /XObject entry",
                )?
                else {
                    continue;
                };
                if parse_name_after_key_unique(&xobj_body, b"/Subtype", "/XObject")?.as_deref()
                    == Some("Form")
                {
                    for child_res_val in
                        find_dict_entries_unique(&xobj_body, b"/Resources", "Form XObject")?
                    {
                        if let Some((child_res_dict, _)) = resolve_dict_value_strict(
                            &child_res_val,
                            xref_offsets,
                            pdf_bytes,
                            visited_objs,
                            PdfObjRole::Resources,
                            "Form XObject /Resources",
                        )? {
                            verify_resources_dict(
                                &child_res_dict,
                                xref_offsets,
                                pdf_bytes,
                                visited_objs,
                                verified_fonts,
                                depth + 1,
                            )?;
                        }
                    }
                }
            }
        }
    }

    // 3. Recurse into Tiling Patterns (`/Resources /Pattern` with `/PatternType 1`) -> `/Resources`.
    for pat_res_val in find_dict_entries_unique(res_dict, b"/Pattern", "/Resources")? {
        if let Some((pat_res_dict, _)) = resolve_dict_value_strict(
            &pat_res_val,
            xref_offsets,
            pdf_bytes,
            visited_objs,
            PdfObjRole::PatternMap,
            "/Resources /Pattern",
        )? {
            for (_pat_alias, pat_val) in
                parse_dict_entries_unique(&pat_res_dict, "/Resources /Pattern")?
            {
                let Some((pat_body, _)) = resolve_dict_value_strict(
                    &pat_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::Pattern,
                    "/Resources /Pattern entry",
                )?
                else {
                    continue;
                };
                if parse_usize_after_key_unique(&pat_body, b"/PatternType", "/Pattern")? == Some(1)
                    || find_dict_entry_unique(&pat_body, b"/Resources", "/Pattern")?.is_some()
                {
                    for child_res_val in
                        find_dict_entries_unique(&pat_body, b"/Resources", "Tiling Pattern")?
                    {
                        if let Some((child_res_dict, _)) = resolve_dict_value_strict(
                            &child_res_val,
                            xref_offsets,
                            pdf_bytes,
                            visited_objs,
                            PdfObjRole::Resources,
                            "Tiling Pattern /Resources",
                        )? {
                            verify_resources_dict(
                                &child_res_dict,
                                xref_offsets,
                                pdf_bytes,
                                visited_objs,
                                verified_fonts,
                                depth + 1,
                            )?;
                        }
                    }
                }
            }
        }
    }

    // 4. Recurse into ExtGState soft masks (`/Resources /ExtGState` -> `/SMask` -> `/G` Form XObject -> `/Resources`).
    for gs_res_val in find_dict_entries_unique(res_dict, b"/ExtGState", "/Resources")? {
        if let Some((gs_res_dict, _)) = resolve_dict_value_strict(
            &gs_res_val,
            xref_offsets,
            pdf_bytes,
            visited_objs,
            PdfObjRole::ExtGStateMap,
            "/Resources /ExtGState",
        )? {
            for (_gs_alias, gs_val) in
                parse_dict_entries_unique(&gs_res_dict, "/Resources /ExtGState")?
            {
                let Some((gs_body, _)) = resolve_dict_value_strict(
                    &gs_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::ExtGState,
                    "/Resources /ExtGState entry",
                )?
                else {
                    continue;
                };
                for smask_val in find_dict_entries_unique(&gs_body, b"/SMask", "/ExtGState")? {
                    if resolves_to_null_or_name(&smask_val, "None", xref_offsets, pdf_bytes)? {
                        continue;
                    }
                    if let Some((smask_dict, _)) = resolve_dict_value_strict(
                        &smask_val,
                        xref_offsets,
                        pdf_bytes,
                        visited_objs,
                        PdfObjRole::SoftMask,
                        "/ExtGState /SMask",
                    )? {
                        for g_val in
                            find_dict_entries_unique(&smask_dict, b"/G", "/ExtGState /SMask")?
                        {
                            if let Some((g_body, _)) = resolve_dict_value_strict(
                                &g_val,
                                xref_offsets,
                                pdf_bytes,
                                visited_objs,
                                PdfObjRole::XObject,
                                "/ExtGState /SMask /G",
                            )? {
                                for child_res_val in find_dict_entries_unique(
                                    &g_body,
                                    b"/Resources",
                                    "/ExtGState /SMask /G",
                                )? {
                                    if let Some((child_res_dict, _)) = resolve_dict_value_strict(
                                        &child_res_val,
                                        xref_offsets,
                                        pdf_bytes,
                                        visited_objs,
                                        PdfObjRole::Resources,
                                        "/ExtGState /SMask /G /Resources",
                                    )? {
                                        verify_resources_dict(
                                            &child_res_dict,
                                            xref_offsets,
                                            pdf_bytes,
                                            visited_objs,
                                            verified_fonts,
                                            depth + 1,
                                        )?;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

fn verify_page_annotations(
    page_dict: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    verified_fonts: &mut BTreeSet<usize>,
) -> PdfResult<()> {
    for annots_val in find_dict_entries_unique(page_dict, b"/Annots", "Page")? {
        let Some(arr_bytes) = resolve_array_value_strict(
            &annots_val,
            xref_offsets,
            pdf_bytes,
            visited_objs,
            PdfObjRole::AnnotsArray,
            "Page /Annots",
        )?
        else {
            continue;
        };

        let Some(arr_start) = find_byte_outside_strings(&arr_bytes, b'[') else {
            return Err(PdfError::Parse(
                "invalid Page /Annots entry (expected array)".into(),
            ));
        };
        let Some(arr_end) = find_bracket_array_end(&arr_bytes, arr_start) else {
            return Err(PdfError::Parse("unclosed Page /Annots array".into()));
        };
        let inner = &arr_bytes[arr_start + 1..arr_end - 1];
        let mut i = 0;
        while i < inner.len() {
            i = skip_pdf_ws_and_comments(inner, i);
            if i >= inner.len() {
                break;
            }
            let annot_body = if inner[i..].starts_with(b"<<") {
                let d_end = find_dict_end(inner, i).ok_or_else(|| {
                    PdfError::Parse("unclosed inline annotation dict in /Annots".into())
                })?;
                let body = inner[i..d_end].to_vec();
                let _ = parse_dict_entries_unique(&body, "Page /Annots inline annotation")?;
                i = d_end;
                Some(body)
            } else if let Some((_, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
                let ref_slice = &inner[i..i + consumed];
                i += consumed;
                resolve_dict_value_strict(
                    ref_slice,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::Annot,
                    "Page /Annots entry",
                )?
                .map(|(body, _)| body)
            } else if inner[i] == b'(' {
                i = skip_pdf_literal_string(inner, i);
                None
            } else if inner[i] == b'<' {
                i = skip_pdf_hex_string(inner, i);
                None
            } else if inner[i] == b'/' {
                i = skip_pdf_name_token(inner, i);
                None
            } else if inner[i] == b'[' {
                i = find_bracket_array_end(inner, i).unwrap_or(inner.len());
                None
            } else {
                i = skip_pdf_regular_or_single(inner, i);
                None
            };

            let Some(annot_dict) = annot_body else {
                continue;
            };
            for ap_val in find_dict_entries_unique(&annot_dict, b"/AP", "Annotation")? {
                let Some((ap_dict, _)) = resolve_dict_value_strict(
                    &ap_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::AppearanceDict,
                    "Annotation /AP",
                )?
                else {
                    continue;
                };
                for ap_key in [b"/N".as_slice(), b"/R".as_slice(), b"/D".as_slice()] {
                    for entry_val in
                        find_dict_entries_unique(&ap_dict, ap_key, "Annotation /AP")?
                    {
                        verify_appearance_entry(
                            &entry_val,
                            xref_offsets,
                            pdf_bytes,
                            visited_objs,
                            verified_fonts,
                            0,
                            true,
                        )?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn verify_appearance_entry(
    val: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    verified_fonts: &mut BTreeSet<usize>,
    depth: usize,
    allow_subdict: bool,
) -> PdfResult<()> {
    if depth > MAX_PDF_RESOURCE_DEPTH {
        return Err(PdfError::Parse(format!(
            "Annotation /AP nesting exceeds maximum depth ({MAX_PDF_RESOURCE_DEPTH})"
        )));
    }
    let Some((body, _)) = resolve_dict_value_strict(
        val,
        xref_offsets,
        pdf_bytes,
        visited_objs,
        PdfObjRole::AppearanceEntry,
        "Annotation /AP appearance",
    )?
    else {
        return Ok(());
    };

    let is_stream = is_stream_body(&body);
    let is_form = parse_name_after_key_unique(&body, b"/Subtype", "Annotation /AP")?.as_deref()
        == Some("Form");
    if is_stream || is_form {
        for child_res_val in
            find_dict_entries_unique(&body, b"/Resources", "Annotation /AP stream")?
        {
            if let Some((child_res_dict, _)) = resolve_dict_value_strict(
                &child_res_val,
                xref_offsets,
                pdf_bytes,
                visited_objs,
                PdfObjRole::Resources,
                "Annotation /AP stream /Resources",
            )? {
                verify_resources_dict(
                    &child_res_dict,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    verified_fonts,
                    depth + 1,
                )?;
            }
        }
    } else if allow_subdict {
        for (_state, state_val) in parse_dict_entries_unique(&body, "Annotation /AP subdict")? {
            verify_appearance_entry(
                &state_val,
                xref_offsets,
                pdf_bytes,
                visited_objs,
                verified_fonts,
                depth + 1,
                false,
            )?;
        }
    }
    Ok(())
}

fn verify_single_page_font(
    font_alias: &str,
    font_val: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    verified_fonts: &mut BTreeSet<usize>,
    depth: usize,
) -> PdfResult<()> {
    let Some((font_dict, font_obj_id)) = resolve_dict_chain_unmarked(
        font_val,
        xref_offsets,
        pdf_bytes,
        &format!("page font /{font_alias}"),
    )?
    else {
        return Err(PdfError::Parse(format!(
            "page font /{font_alias} has null or invalid font dictionary entry"
        )));
    };
    if let Some(obj_num) = font_obj_id
        && !verified_fonts.insert(obj_num)
    {
        return Ok(());
    }

    let subtype = parse_name_after_key_unique(
        &font_dict,
        b"/Subtype",
        &format!("page font /{font_alias}"),
    )?
    .ok_or_else(|| PdfError::Parse(format!("page font /{font_alias} missing /Subtype")))?;

    match subtype.as_str() {
        "Type3" => {
            if find_dict_entry_unique(
                &font_dict,
                b"/CharProcs",
                &format!("Type3 font /{font_alias}"),
            )?
            .is_none()
            {
                return Err(PdfError::Parse(format!(
                    "page Type3 font /{font_alias} missing /CharProcs glyph definitions"
                )));
            }
            for t3_res_val in find_dict_entries_unique(
                &font_dict,
                b"/Resources",
                &format!("Type3 font /{font_alias}"),
            )? {
                if let Some((t3_res_dict, _)) = resolve_dict_value_strict(
                    &t3_res_val,
                    xref_offsets,
                    pdf_bytes,
                    visited_objs,
                    PdfObjRole::Resources,
                    "Type3 font /Resources",
                )? {
                    verify_resources_dict(
                        &t3_res_dict,
                        xref_offsets,
                        pdf_bytes,
                        visited_objs,
                        verified_fonts,
                        depth + 1,
                    )?;
                }
            }
        }
        "Type0" => {
            let arr_bytes = resolve_array_bytes_after_key_unique(
                &font_dict,
                b"/DescendantFonts",
                xref_offsets,
                pdf_bytes,
                &format!("Type0 font /{font_alias} /DescendantFonts"),
            )?
            .ok_or_else(|| {
                PdfError::Parse(format!(
                    "page Type0 font /{font_alias} missing /DescendantFonts"
                ))
            })?;
            let descendants =
                extract_dicts_or_refs_from_bracket_array(&arr_bytes, xref_offsets, pdf_bytes)?;
            if descendants.is_empty() {
                return Err(PdfError::Parse(format!(
                    "page Type0 font /{font_alias} has empty /DescendantFonts"
                )));
            }
            for cid_font in descendants {
                let _ = parse_dict_entries_unique(
                    &cid_font,
                    &format!("Type0 font /{font_alias} CIDFont"),
                )?;
                verify_font_descriptor_program(font_alias, &cid_font, xref_offsets, pdf_bytes)?;
            }
        }
        _ => {
            verify_font_descriptor_program(font_alias, &font_dict, xref_offsets, pdf_bytes)?;
        }
    }

    Ok(())
}

fn verify_font_descriptor_program(
    font_alias: &str,
    font_dict: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<()> {
    let fd_dict = resolve_dict_after_key_unique(
        font_dict,
        b"/FontDescriptor",
        xref_offsets,
        pdf_bytes,
        &format!("font /{font_alias} /FontDescriptor"),
    )?
    .ok_or_else(|| {
        PdfError::Parse(format!(
            "PDF/A-3b violation: page font /{font_alias} is not embedded (missing /FontDescriptor; ISO 19005-3 §6.2.11.4.1)"
        ))
    })?;

    let (program_key, stream_obj_num) = if let Some(id) = parse_indirect_ref_after_key_unique(
        &fd_dict,
        b"/FontFile2",
        &format!("font /{font_alias} /FontDescriptor"),
    )? {
        ("/FontFile2", id)
    } else if let Some(id) = parse_indirect_ref_after_key_unique(
        &fd_dict,
        b"/FontFile",
        &format!("font /{font_alias} /FontDescriptor"),
    )? {
        ("/FontFile", id)
    } else if let Some(id) = parse_indirect_ref_after_key_unique(
        &fd_dict,
        b"/FontFile3",
        &format!("font /{font_alias} /FontDescriptor"),
    )? {
        ("/FontFile3", id)
    } else {
        return Err(PdfError::Parse(format!(
            "PDF/A-3b violation: page font /{font_alias} /FontDescriptor missing embedded /FontFile, /FontFile2, or /FontFile3 stream (ISO 19005-3 §6.2.11.4.1)"
        )));
    };

    let stream_body = slice_indirect_object(pdf_bytes, xref_offsets, stream_obj_num)?;
    let font_bytes = extract_stream_bytes(&stream_body, stream_obj_num, xref_offsets, pdf_bytes)?;
    if font_bytes.is_empty() {
        return Err(PdfError::Parse(format!(
            "page font /{font_alias} embedded {program_key} stream (obj {stream_obj_num}) is empty"
        )));
    }
    if program_key == "/FontFile2" {
        let valid_sfnt = font_bytes.len() >= 12
            && (font_bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
                || font_bytes.starts_with(b"true")
                || font_bytes.starts_with(b"OTTO")
                || font_bytes.starts_with(b"ttcf"));
        if !valid_sfnt {
            return Err(PdfError::Parse(format!(
                "page font /{font_alias} /FontFile2 stream (obj {stream_obj_num}) is not a valid TrueType/OpenType font program"
            )));
        }
    }
    Ok(())
}

fn extract_filespec_filenames(
    fs_body: &[u8],
    fs_obj_num: usize,
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<(Option<String>, Option<String>)> {
    let uf_name = extract_pdf_string_value_strict(
        fs_body,
        b"/UF",
        xref_offsets,
        pdf_bytes,
        &format!("/Filespec object {fs_obj_num} /UF"),
    )?;
    let f_name = extract_pdf_string_value_strict(
        fs_body,
        b"/F",
        xref_offsets,
        pdf_bytes,
        &format!("/Filespec object {fs_obj_num} /F"),
    )?;
    if let (Some(uf), Some(f)) = (uf_name.as_deref(), f_name.as_deref())
        && uf.is_ascii()
        && f != uf
    {
        return Err(PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} has mismatched ASCII /UF ('{uf}') and /F ('{f}') filenames"
        )));
    }
    Ok((uf_name, f_name))
}

fn verify_filespec_common(
    fs_body: &[u8],
    fs_obj_num: usize,
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<(String, usize, String, Vec<u8>)> {
    let ctx = format!("/Filespec object {fs_obj_num}");
    let _ = parse_dict_entries_unique(fs_body, &ctx)?;
    match parse_name_after_key_unique(fs_body, b"/Type", &ctx)?.as_deref() {
        Some("Filespec") => {}
        other => {
            return Err(PdfError::Parse(format!(
                "attachment object {fs_obj_num} must have /Type /Filespec (got {other:?})"
            )));
        }
    }

    let (uf_name, f_name) = extract_filespec_filenames(fs_body, fs_obj_num, xref_offsets, pdf_bytes)?;
    let filename = uf_name.or(f_name).ok_or_else(|| {
        PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} missing /UF and /F filename"
        ))
    })?;

    let af_rel = parse_name_after_key_unique(fs_body, b"/AFRelationship", &ctx)?.ok_or_else(
        || {
            PdfError::Parse(format!(
                "PDF/A-3b /Filespec object {fs_obj_num} ('{filename}') missing mandatory /AFRelationship (ISO 19005-3 §6.8)"
            ))
        },
    )?;
    if !matches!(
        af_rel.as_str(),
        "Alternative" | "Data" | "Source" | "Supplement" | "Unspecified"
    ) {
        return Err(PdfError::Parse(format!(
            "PDF/A-3b /Filespec object {fs_obj_num} has invalid /AFRelationship '/{af_rel}'"
        )));
    }

    let ef_dict = resolve_dict_after_key_unique(
        fs_body,
        b"/EF",
        xref_offsets,
        pdf_bytes,
        &format!("/Filespec object {fs_obj_num} /EF"),
    )?
    .ok_or_else(|| PdfError::Parse(format!("/Filespec object {fs_obj_num} missing /EF entry")))?;

    let uf_stream_id = parse_indirect_ref_after_key_strict(
        &ef_dict,
        b"/UF",
        &format!("/Filespec object {fs_obj_num} /EF /UF"),
    )?;
    let f_stream_id = parse_indirect_ref_after_key_strict(
        &ef_dict,
        b"/F",
        &format!("/Filespec object {fs_obj_num} /EF /F"),
    )?;
    if let (Some(uf_id), Some(f_id)) = (uf_stream_id, f_stream_id)
        && uf_id != f_id
    {
        return Err(PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} /EF has mismatched /UF ({uf_id} 0 R) and /F ({f_id} 0 R) stream references"
        )));
    }
    let stream_obj_num = uf_stream_id.or(f_stream_id).ok_or_else(|| {
        PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} /EF missing stream reference"
        ))
    })?;

    let ef_body = slice_indirect_object(pdf_bytes, xref_offsets, stream_obj_num)?;
    let ef_dict_slice = extract_stream_dict_slice(&ef_body)?;
    let ef_ctx = format!("/EmbeddedFile object {stream_obj_num}");
    let _ = parse_dict_entries_unique(ef_dict_slice, &ef_ctx)?;
    if let Some(ty) = parse_name_after_key_unique(ef_dict_slice, b"/Type", &ef_ctx)?
        && ty != "EmbeddedFile"
    {
        return Err(PdfError::Parse(format!(
            "embedded file stream object {stream_obj_num} has /Type /{ty}, expected /EmbeddedFile"
        )));
    }
    let subtype = parse_name_after_key_unique(ef_dict_slice, b"/Subtype", &ef_ctx)?
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| {
            PdfError::Parse(format!(
                "PDF/A-3b /EmbeddedFile object {stream_obj_num} missing MIME /Subtype (ISO 19005-3 §6.8)"
            ))
        })?;
    let valid_mime = subtype
        .split_once('/')
        .is_some_and(|(major, minor)| !major.is_empty() && !minor.is_empty() && !minor.contains('/'));
    if !valid_mime {
        return Err(PdfError::Parse(format!(
            "PDF/A-3b /EmbeddedFile object {stream_obj_num} has invalid MIME /Subtype '{subtype}'"
        )));
    }

    Ok((filename, stream_obj_num, subtype, ef_body))
}

fn verify_non_xml_companion_filespec(
    fs_body: &[u8],
    fs_obj_num: usize,
    xref_offsets: &BTreeMap<usize, usize>,
    pdf_bytes: &[u8],
) -> PdfResult<()> {
    let (_filename, _stream_obj_num, _subtype, _ef_body) =
        verify_filespec_common(fs_body, fs_obj_num, xref_offsets, pdf_bytes)?;
    Ok(())
}

fn try_extract_verified_xml_filespec(
    fs_obj_num: usize,
    tree_name_opt: Option<&str>,
    xmp_doc_filename: &str,
    pdf_bytes: &[u8],
    xref_offsets: &BTreeMap<usize, usize>,
) -> PdfResult<Option<(String, Vec<u8>)>> {
    let fs_body = slice_indirect_object(pdf_bytes, xref_offsets, fs_obj_num)?;
    let (filename, stream_obj_num, subtype, ef_body) =
        verify_filespec_common(&fs_body, fs_obj_num, xref_offsets, pdf_bytes)?;

    if tree_name_opt != Some(filename.as_str()) {
        return Err(PdfError::Parse(format!(
            "/Names /EmbeddedFiles key {tree_name_opt:?} does not match /Filespec filename '{filename}'"
        )));
    }

    // Non-XML companion attachments (e.g. readme.txt) have already been verified for /Type,
    // /AFRelationship, /EF consistency, and MIME /Subtype; skip extracting them unless they claim
    // to be the Factur-X target.
    let lower = filename.to_ascii_lowercase();
    if !lower.ends_with(".xml") && filename != xmp_doc_filename {
        return Ok(None);
    }

    if !lower.ends_with(".xml") {
        return Err(PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} filename '{filename}' must end with .xml"
        )));
    }
    if filename != xmp_doc_filename {
        return Err(PdfError::Parse(format!(
            "/Filespec object {fs_obj_num} filename '{filename}' does not match XMP fx:DocumentFileName '{xmp_doc_filename}'"
        )));
    }
    if subtype != "text/xml" && subtype != "application/xml" {
        return Err(PdfError::Parse(format!(
            "PDF/A-3b /EmbeddedFile object {stream_obj_num} has non-XML /Subtype '{subtype}'"
        )));
    }

    let raw_stream = extract_stream_bytes(&ef_body, stream_obj_num, xref_offsets, pdf_bytes)?;
    if raw_stream.is_empty() {
        return Err(PdfError::Parse(format!(
            "embedded XML stream object {stream_obj_num} is empty"
        )));
    }
    Ok(Some((filename, raw_stream)))
}

fn parse_xref_and_trailer(
    pdf: &[u8],
) -> PdfResult<(BTreeMap<usize, usize>, Vec<u8>, Vec<Vec<u8>>)> {
    let startxref_pos = rfind_subslice(pdf, b"startxref")
        .ok_or_else(|| PdfError::Parse("missing startxref keyword".into()))?;
    let after = &pdf[startxref_pos + b"startxref".len()..];
    let latest_xref_offset = parse_first_usize(after)
        .ok_or_else(|| PdfError::Parse("invalid startxref byte offset".into()))?;

    let mut offsets: BTreeMap<usize, usize> = BTreeMap::new();
    let mut seen_objs: BTreeSet<usize> = BTreeSet::new();
    let mut visited_xrefs: BTreeSet<usize> = BTreeSet::new();
    let mut latest_trailer_dict: Option<Vec<u8>> = None;
    let mut all_trailers: Vec<Vec<u8>> = Vec::new();

    let mut current_offset = latest_xref_offset;
    let mut is_latest = true;

    loop {
        if !visited_xrefs.insert(current_offset) {
            return Err(PdfError::Parse(format!(
                "cyclic trailer /Prev xref chain detected at byte offset {current_offset}"
            )));
        }
        if visited_xrefs.len() > MAX_XREF_PREV_DEPTH {
            return Err(PdfError::Parse(format!(
                "trailer /Prev xref chain exceeds maximum depth ({MAX_XREF_PREV_DEPTH})"
            )));
        }
        if current_offset >= pdf.len() || !pdf[current_offset..].starts_with(b"xref") {
            return Err(PdfError::Parse(format!(
                "xref table not found at offset {current_offset}"
            )));
        }

        let trailer_rel = find_keyword_outside_strings(&pdf[current_offset..], b"trailer")
            .ok_or_else(|| PdfError::Parse("missing trailer dictionary after xref".into()))?;
        let trailer_start = current_offset
            .checked_add(trailer_rel)
            .ok_or_else(|| PdfError::Parse("xref trailer offset overflow".into()))?;
        if is_latest && trailer_start > startxref_pos {
            return Err(PdfError::Parse(format!(
                "malformed PDF: trailer at byte {trailer_start} appears after startxref at byte {startxref_pos}"
            )));
        }

        let xref_section = std::str::from_utf8(&pdf[current_offset..trailer_start])
            .map_err(|_| PdfError::Parse("non-ASCII bytes in xref table".into()))?;

        let mut lines = xref_section.lines();
        let _ = lines.next(); // "xref"
        while let Some(header) = lines.next() {
            let header = header.trim();
            if header.is_empty() {
                continue;
            }
            let mut parts = header.split_whitespace();
            let start_obj: usize = parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| PdfError::Parse(format!("bad xref subsection header '{header}'")))?;
            let count: usize = parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| PdfError::Parse(format!("bad xref subsection count '{header}'")))?;
            for i in 0..count {
                let entry = lines
                    .next()
                    .ok_or_else(|| PdfError::Parse("truncated xref subsection".into()))?;
                let mut ep = entry.split_whitespace();
                let off_str = ep.next().unwrap_or("");
                let _gen_str = ep.next().unwrap_or("");
                let kind = ep.next().unwrap_or("");
                let obj_num = start_obj
                    .checked_add(i)
                    .ok_or_else(|| PdfError::Parse("xref object number overflow".into()))?;
                // Walk newest -> oldest: only accept an entry if no newer revision already
                // defined (n) or freed (f) this object number.
                if seen_objs.insert(obj_num) && kind == "n" {
                    let off: usize = off_str.parse().map_err(|_| {
                        PdfError::Parse(format!("invalid xref offset '{off_str}'"))
                    })?;
                    offsets.insert(obj_num, off);
                }
            }
        }

        let after_trailer = skip_pdf_ws_and_comments(pdf, trailer_start + b"trailer".len());
        if !pdf[after_trailer..].starts_with(b"<<") {
            return Err(PdfError::Parse(
                "trailer keyword not followed by dictionary << ... >>".into(),
            ));
        }
        let dict_end = find_dict_end(pdf, after_trailer)
            .ok_or_else(|| PdfError::Parse("unclosed trailer dictionary".into()))?;
        let trailer_dict = &pdf[after_trailer..dict_end];
        let _ = parse_dict_entries_unique(trailer_dict, "PDF trailer")?;
        all_trailers.push(trailer_dict.to_vec());

        if is_latest {
            latest_trailer_dict = Some(trailer_dict.to_vec());
            is_latest = false;
        }

        if let Some(prev_off) = resolve_optional_usize_after_key(
            trailer_dict,
            b"/Prev",
            &offsets,
            pdf,
            "trailer /Prev",
        )? {
            current_offset = prev_off;
        } else {
            break;
        }
    }

    Ok((
        offsets,
        latest_trailer_dict.ok_or_else(|| PdfError::Parse("missing trailer dictionary".into()))?,
        all_trailers,
    ))
}

fn slice_indirect_object(
    pdf: &[u8],
    xref: &BTreeMap<usize, usize>,
    obj_num: usize,
) -> PdfResult<Vec<u8>> {
    let mut visited = BTreeSet::new();
    slice_indirect_object_inner(pdf, xref, obj_num, &mut visited, true)
}

fn slice_indirect_object_inner(
    pdf: &[u8],
    xref: &BTreeMap<usize, usize>,
    obj_num: usize,
    visited: &mut BTreeSet<usize>,
    allow_stream: bool,
) -> PdfResult<Vec<u8>> {
    if !visited.insert(obj_num) {
        return Err(PdfError::Parse(format!(
            "cyclic indirect object reference involving object {obj_num}"
        )));
    }
    let result = (|| {
        let &off = xref
            .get(&obj_num)
            .ok_or_else(|| PdfError::Parse(format!("object {obj_num} not found in xref table")))?;
        if off >= pdf.len() {
            return Err(PdfError::Parse(format!(
                "xref offset {off} out of range for object {obj_num}"
            )));
        }
        let slice = &pdf[off..];
        let obj_kw = find_keyword_outside_strings(slice, b"obj")
            .ok_or_else(|| PdfError::Parse(format!("missing 'obj' header for object {obj_num}")))?;
        let body_start = off + obj_kw + 3;
        let body_slice = &pdf[body_start..];
        let first_tok = skip_pdf_ws_and_comments(body_slice, 0);

        // A PDF stream object consists of a dictionary `<< ... >>` immediately followed by
        // `stream\r\n` or `stream\n` (before `endobj`). Parsing the balanced dictionary boundary
        // prevents bleeding past `endobj` into adjacent objects and supports arbitrarily large
        // stream dictionaries.
        let stream_header = if body_slice[first_tok..].starts_with(b"<<") {
            if let Some(dict_end) = find_dict_end(body_slice, first_tok) {
                let after_dict = skip_pdf_ws_and_comments(body_slice, dict_end);
                if body_slice[after_dict..].starts_with(b"stream")
                    && matches!(body_slice.get(after_dict + 6), Some(b'\n' | b'\r'))
                {
                    Some((dict_end, after_dict))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let body_end = if let Some((dict_end, stream_rel)) = stream_header {
            if !allow_stream {
                return Err(PdfError::Parse(format!(
                    "indirect object {obj_num} cannot be a stream"
                )));
            }
            let dict_part = &body_slice[..dict_end];
            let _ = parse_dict_entries_unique(dict_part, &format!("stream object {obj_num}"))?;
            let mut after_stream = body_start + stream_rel + b"stream".len();
            if pdf.get(after_stream) == Some(&b'\r') && pdf.get(after_stream + 1) == Some(&b'\n') {
                after_stream += 2;
            } else if pdf.get(after_stream) == Some(&b'\n') {
                after_stream += 1;
            }
            let declared_len = resolve_stream_length(dict_part, xref, pdf, visited)?;
            let after_payload = after_stream
                .checked_add(declared_len)
                .filter(|&p| p <= pdf.len())
                .ok_or_else(|| {
                    PdfError::Parse(format!("stream /Length out of bounds in obj {obj_num}"))
                })?;
            let endobj_rel = find_keyword_outside_strings(&pdf[after_payload..], b"endobj")
                .ok_or_else(|| {
                    PdfError::Parse(format!("missing endobj after stream in obj {obj_num}"))
                })?;
            after_payload + endobj_rel
        } else {
            let endobj_rel = find_keyword_outside_strings(body_slice, b"endobj")
                .ok_or_else(|| PdfError::Parse(format!("missing endobj for object {obj_num}")))?;
            body_start + endobj_rel
        };

        Ok(pdf[body_start..body_end].to_vec())
    })();
    visited.remove(&obj_num);
    result
}

fn extract_stream_dict_slice(obj_body: &[u8]) -> PdfResult<&[u8]> {
    let first_tok = skip_pdf_ws_and_comments(obj_body, 0);
    if !obj_body[first_tok..].starts_with(b"<<") {
        return Err(PdfError::Parse(
            "stream object missing leading dictionary << ... >>".into(),
        ));
    }
    let dict_end = find_dict_end(obj_body, first_tok)
        .ok_or_else(|| PdfError::Parse("stream dictionary is unclosed".into()))?;
    Ok(&obj_body[first_tok..dict_end])
}

fn extract_stream_bytes(
    obj_body: &[u8],
    obj_num: usize,
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<Vec<u8>> {
    let first_tok = skip_pdf_ws_and_comments(obj_body, 0);
    let (dict, stream_rel) = if obj_body[first_tok..].starts_with(b"<<") {
        let dict_end = find_dict_end(obj_body, first_tok)
            .ok_or_else(|| PdfError::Parse("embedded file stream dictionary is unclosed".into()))?;
        let after_dict = skip_pdf_ws_and_comments(obj_body, dict_end);
        if obj_body[after_dict..].starts_with(b"stream")
            && matches!(obj_body.get(after_dict + 6), Some(b'\n' | b'\r'))
        {
            (&obj_body[first_tok..dict_end], after_dict)
        } else {
            return Err(PdfError::Parse(
                "stream object has no stream keyword".into(),
            ));
        }
    } else {
        let stream_rel = find_stream_keyword(obj_body)
            .ok_or_else(|| PdfError::Parse("stream object has no stream keyword".into()))?;
        (&obj_body[..stream_rel], stream_rel)
    };

    let stream_ctx = format!("stream object {obj_num}");
    let _ = parse_dict_entries_unique(dict, &stream_ctx)?;

    // ISO 19005-3 §6.1.7.1 forbids external streams (`/F`, `/FFilter`, `/FDecodeParms`).
    for ext_key in [b"/F".as_slice(), b"/FFilter".as_slice(), b"/FDecodeParms".as_slice()] {
        if let Some(val) = find_dict_entry_unique(dict, ext_key, &stream_ctx)?
            && !resolves_to_pdf_null(&val, xref, pdf)?
        {
            let key_str = std::str::from_utf8(ext_key).unwrap_or("/F");
            return Err(PdfError::Parse(format!(
                "PDF/A-3b forbids external stream key {key_str} in stream object {obj_num} (ISO 19005-3 §6.1.7.1)"
            )));
        }
    }

    let mut visited = BTreeSet::from([obj_num]);
    let declared_len = resolve_stream_length(dict, xref, pdf, &mut visited)?;

    let mut data_start = stream_rel + b"stream".len();
    if obj_body.get(data_start) == Some(&b'\r') && obj_body.get(data_start + 1) == Some(&b'\n') {
        data_start += 2;
    } else if obj_body.get(data_start) == Some(&b'\n') {
        data_start += 1;
    }
    let data_end = data_start
        .checked_add(declared_len)
        .filter(|&e| e <= obj_body.len())
        .ok_or_else(|| PdfError::Parse("stream truncated relative to /Length".into()))?;
    let raw = &obj_body[data_start..data_end];

    // Pre-check declared `/Params /Size` (including signed `+N` and indirect integer refs;
    // fail closed if present and non-null yet malformed) before allocating or decompressing.
    let params_dict = resolve_dict_after_key_unique(
        dict,
        b"/Params",
        xref,
        pdf,
        &format!("stream object {obj_num} /Params"),
    )?;
    let expected_size = if let Some(ref pdict) = params_dict {
        let size_opt = resolve_optional_usize_after_key(
            pdict,
            b"/Size",
            xref,
            pdf,
            &format!("stream object {obj_num} /Params /Size"),
        )?;
        if let Some(sz) = size_opt
            && sz > MAX_EMBEDDED_XML_BYTES
        {
            return Err(PdfError::Compression(format!(
                "embedded stream declared /Params /Size ({sz}) exceeds maximum allowed size ({MAX_EMBEDDED_XML_BYTES} bytes)"
            )));
        }
        size_opt
    } else {
        None
    };

    // Parse the actual `/Filter` entry (single name, array of names, or indirect reference)
    // and apply each supported filter in order, returning an explicit error on unsupported filters.
    let mut filter_visited = BTreeSet::from([obj_num]);
    let filters = parse_stream_filters(dict, xref, pdf, &mut filter_visited)?;

    // Reject unsupported FlateDecode /DecodeParms /Predictor (both dict and array forms).
    verify_flate_decode_parms(dict, obj_num, &filters, xref, pdf)?;

    let mut data = if raw.len() > MAX_EMBEDDED_XML_BYTES && filters.is_empty() {
        return Err(PdfError::Compression(format!(
            "uncompressed stream length ({}) exceeds maximum allowed size ({MAX_EMBEDDED_XML_BYTES} bytes)",
            raw.len()
        )));
    } else {
        raw.to_vec()
    };

    for filter in filters {
        match filter.as_str() {
            "FlateDecode" | "Fl" => {
                // Bound FlateDecode expansion (CWE-409) before allocating unbounded RAM.
                let limit = (MAX_EMBEDDED_XML_BYTES as u64) + 1;
                let mut decoder = ZlibDecoder::new(data.as_slice()).take(limit);
                let mut out = Vec::new();
                decoder.read_to_end(&mut out).map_err(|e| {
                    PdfError::Compression(format!("failed to Flate-decompress stream: {e}"))
                })?;
                if out.len() > MAX_EMBEDDED_XML_BYTES {
                    return Err(PdfError::Compression(format!(
                        "FlateDecode stream exceeds maximum allowed size ({MAX_EMBEDDED_XML_BYTES} bytes)"
                    )));
                }
                data = out;
            }
            "ASCIIHexDecode" | "AHx" => {
                data = decode_ascii_hex_stream(&data)?;
            }
            other => {
                return Err(PdfError::Parse(format!(
                    "unsupported PDF stream /Filter '/{other}' in object {obj_num}"
                )));
            }
        }
    }

    // Cross-check `/Params << ... /Size N ... >>` if declared.
    if let Some(expected_size) = expected_size
        && data.len() != expected_size
    {
        return Err(PdfError::Parse(format!(
            "stream decompressed size {} does not match /Params /Size {}",
            data.len(),
            expected_size
        )));
    }

    Ok(data)
}

fn verify_flate_decode_parms(
    dict: &[u8],
    obj_num: usize,
    filters: &[String],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<()> {
    if !filters.iter().any(|f| f == "FlateDecode" || f == "Fl") {
        return Ok(());
    }
    let stream_ctx = format!("stream object {obj_num}");
    for dp_val in find_dict_entries_unique(dict, b"/DecodeParms", &stream_ctx)? {
        let mut dp_visited = BTreeSet::from([obj_num]);
        let dp_dicts = collect_decode_parms_dicts(&dp_val, xref, pdf, &mut dp_visited)?;
        for dp_dict in dp_dicts {
            let dp_ctx = format!("stream object {obj_num} /DecodeParms");
            let _ = parse_dict_entries_unique(&dp_dict, &dp_ctx)?;
            if let Some(pred) = resolve_optional_usize_after_key(
                &dp_dict,
                b"/Predictor",
                xref,
                pdf,
                &format!("{dp_ctx} /Predictor"),
            )? && pred != 1
            {
                return Err(PdfError::Parse(format!(
                    "unsupported /FlateDecode /DecodeParms /Predictor {pred} in stream object {obj_num}"
                )));
            }
        }
    }
    Ok(())
}

fn collect_decode_parms_dicts(
    buf: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
) -> PdfResult<Vec<Vec<u8>>> {
    let start = skip_pdf_ws_and_comments(buf, 0);
    let trimmed = &buf[start..];
    if trimmed.is_empty() || is_pdf_null(trimmed) {
        return Ok(Vec::new());
    }
    if let Some((ref_obj, consumed)) = parse_leading_indirect_ref(trimmed)
        && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
    {
        if !visited.insert(ref_obj) {
            return Err(PdfError::Parse(format!(
                "cyclic indirect /DecodeParms reference involving object {ref_obj}"
            )));
        }
        let mut slice_visited = visited.clone();
        slice_visited.remove(&ref_obj);
        let body = slice_indirect_object_inner(pdf, xref, ref_obj, &mut slice_visited, false)?;
        return collect_decode_parms_dicts(&body, xref, pdf, visited);
    }
    if trimmed.starts_with(b"<<") {
        let end = find_dict_end(trimmed, 0)
            .ok_or_else(|| PdfError::Parse("unclosed /DecodeParms dictionary".into()))?;
        let _ = parse_dict_entries_unique(&trimmed[..end], "/DecodeParms")?;
        return Ok(vec![trimmed[..end].to_vec()]);
    }
    if trimmed.starts_with(b"[") {
        let end = find_bracket_array_end(trimmed, 0)
            .ok_or_else(|| PdfError::Parse("unclosed /DecodeParms array".into()))?;
        let inner = &trimmed[1..end - 1];
        let mut out = Vec::new();
        let mut i = 0;
        while i < inner.len() {
            i = skip_pdf_ws_and_comments(inner, i);
            if i >= inner.len() {
                break;
            }
            if inner[i..].starts_with(b"null")
                && !inner.get(i + 4).copied().is_some_and(is_pdf_name_char)
            {
                i += 4;
            } else if inner[i..].starts_with(b"<<") {
                let d_end = find_dict_end(inner, i).ok_or_else(|| {
                    PdfError::Parse("unclosed dictionary inside /DecodeParms array".into())
                })?;
                let _ = parse_dict_entries_unique(&inner[i..d_end], "/DecodeParms array entry")?;
                out.push(inner[i..d_end].to_vec());
                i = d_end;
            } else if let Some((_, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
                let ref_slice = &inner[i..i + consumed];
                if let Some((dict_bytes, _)) = resolve_dict_chain_unmarked(
                    ref_slice,
                    xref,
                    pdf,
                    "/DecodeParms array entry",
                )? {
                    out.push(dict_bytes);
                }
                i += consumed;
            } else {
                return Err(PdfError::Parse(
                    "malformed entry inside stream /DecodeParms array".into(),
                ));
            }
        }
        return Ok(out);
    }
    Err(PdfError::Parse(
        "malformed /DecodeParms value in stream dictionary".into(),
    ))
}

fn parse_stream_filters(
    dict: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
) -> PdfResult<Vec<String>> {
    let entries: Vec<Vec<u8>> = find_dict_entries_unique(dict, b"/Filter", "stream dictionary")?
        .into_iter()
        .filter(|v| !is_pdf_null(v))
        .collect();
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    parse_filter_value(&entries[0], xref, pdf, visited)
}

fn parse_filter_value(
    buf: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
) -> PdfResult<Vec<String>> {
    let trimmed = &buf[skip_pdf_ws_and_comments(buf, 0)..];
    if is_pdf_null(trimmed) {
        return Ok(Vec::new());
    }
    if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
        && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
    {
        if !visited.insert(obj_num) {
            return Err(PdfError::Parse(format!(
                "cyclic indirect /Filter reference involving object {obj_num}"
            )));
        }
        let mut slice_visited = visited.clone();
        slice_visited.remove(&obj_num);
        let body = slice_indirect_object_inner(pdf, xref, obj_num, &mut slice_visited, false)?;
        return parse_filter_value(&body, xref, pdf, visited);
    }
    if trimmed.starts_with(b"/") {
        let (name, _) = parse_leading_pdf_name(trimmed).ok_or_else(|| {
            PdfError::Parse("malformed PDF Name token in stream /Filter".into())
        })?;
        return Ok(vec![name]);
    }
    if trimmed.starts_with(b"[") {
        let end = find_bracket_array_end(trimmed, 0)
            .ok_or_else(|| PdfError::Parse("unclosed array in stream /Filter".into()))?;
        let inner = &trimmed[1..end - 1];
        let mut filters = Vec::new();
        let mut i = 0;
        while i < inner.len() {
            i = skip_pdf_ws_and_comments(inner, i);
            if i >= inner.len() {
                break;
            }
            if inner[i] == b'/' {
                let (name, consumed) = parse_leading_pdf_name(&inner[i..]).ok_or_else(|| {
                    PdfError::Parse("malformed PDF Name token inside /Filter array".into())
                })?;
                filters.push(name);
                i += consumed;
            } else if let Some((ref_obj, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
                if !visited.insert(ref_obj) {
                    return Err(PdfError::Parse(format!(
                        "cyclic indirect /Filter entry involving object {ref_obj}"
                    )));
                }
                let mut slice_visited = visited.clone();
                slice_visited.remove(&ref_obj);
                let body =
                    slice_indirect_object_inner(pdf, xref, ref_obj, &mut slice_visited, false)?;
                let (name, _) = parse_leading_pdf_name(&body).ok_or_else(|| {
                    PdfError::Parse("non-Name indirect entry inside stream /Filter array".into())
                })?;
                filters.push(name);
                i += consumed;
            } else {
                return Err(PdfError::Parse(
                    "non-Name entry inside stream /Filter array".into(),
                ));
            }
        }
        return Ok(filters);
    }
    Err(PdfError::Parse(
        "malformed /Filter value in stream dictionary (expected PDF Name or Array of Names)".into(),
    ))
}

fn decode_ascii_hex_stream(raw: &[u8]) -> PdfResult<Vec<u8>> {
    let mut out = Vec::with_capacity(raw.len() / 2);
    let mut hi: Option<u8> = None;
    for &b in raw {
        if b == b'>' {
            break;
        }
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0C' | 0) {
            continue;
        }
        let nibble = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => {
                return Err(PdfError::Parse(format!(
                    "invalid ASCIIHexDecode byte 0x{b:02X}"
                )));
            }
        };
        if let Some(h) = hi.take() {
            out.push((h << 4) | nibble);
            if out.len() > MAX_EMBEDDED_XML_BYTES {
                return Err(PdfError::Compression(format!(
                    "ASCIIHexDecode stream exceeds maximum allowed size ({MAX_EMBEDDED_XML_BYTES} bytes)"
                )));
            }
        } else {
            hi = Some(nibble);
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    Ok(out)
}

fn resolve_stream_length(
    dict: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
) -> PdfResult<usize> {
    // Handle direct `/Length 1234` (including `+1234`) and indirect `/Length 9 0 R` chains
    // (must resolve to a non-stream integer object; disallow cycles and indirect stream targets).
    let val = find_dict_entry_unique(dict, b"/Length", "stream dictionary")?
        .ok_or_else(|| PdfError::Parse("stream dictionary missing /Length".into()))?;
    let mut current = val;
    let mut hops = 0usize;
    loop {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if let Some((indirect_obj, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            hops += 1;
            if hops > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect /Length reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN})"
                )));
            }
            current = slice_indirect_object_inner(pdf, xref, indirect_obj, visited, false)?;
            continue;
        }
        return parse_exact_usize(trimmed)
            .ok_or_else(|| PdfError::Parse("invalid stream /Length integer".into()));
    }
}

fn is_pdf_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_pdf_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_pdf_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0C' | 0)
}

fn is_pdf_name_char(b: u8) -> bool {
    !is_pdf_whitespace(b) && !is_pdf_delimiter(b)
}

fn skip_pdf_ws_and_comments(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() {
        match buf[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b'\x0C' | 0 => i += 1,
            b'%' => {
                while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    i
}

fn skip_pdf_literal_string(buf: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < buf.len() {
        let b = buf[i];
        if b == b'\\' {
            i = (i + 2).min(buf.len());
            continue;
        }
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    buf.len()
}

fn skip_pdf_hex_string(buf: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < buf.len() {
        if buf[i] == b'>' {
            return i + 1;
        }
        i += 1;
    }
    buf.len()
}

fn find_dict_end(buf: &[u8], start: usize) -> Option<usize> {
    if !buf[start..].starts_with(b"<<") {
        return None;
    }
    let mut i = start;
    let mut depth = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'(' => i = skip_pdf_literal_string(buf, i),
            b'%' => {
                while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
                    i += 1;
                }
            }
            b'<' if buf.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'<' => i = skip_pdf_hex_string(buf, i),
            b'>' if buf.get(i + 1) == Some(&b'>') => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn find_bracket_array_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start;
    let mut depth = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'(' => i = skip_pdf_literal_string(buf, i),
            b'%' => {
                while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
                    i += 1;
                }
            }
            b'<' if buf.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => i = skip_pdf_hex_string(buf, i),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn find_keyword_outside_strings(buf: &[u8], kw: &[u8]) -> Option<usize> {
    if kw.is_empty() || kw.len() > buf.len() {
        return None;
    }
    let mut i = 0;
    while i < buf.len() {
        match buf[i] {
            b'(' => i = skip_pdf_literal_string(buf, i),
            b'<' if buf.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => i = skip_pdf_hex_string(buf, i),
            b'%' => {
                while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
                    i += 1;
                }
            }
            _ => {
                if buf[i..].starts_with(kw) {
                    let prev_ok = i == 0 || !is_pdf_word_byte(buf[i - 1]);
                    let next_ok =
                        i + kw.len() == buf.len() || !is_pdf_word_byte(buf[i + kw.len()]);
                    if prev_ok && next_ok {
                        return Some(i);
                    }
                }
                i += 1;
            }
        }
    }
    None
}

fn find_byte_outside_strings(buf: &[u8], target: u8) -> Option<usize> {
    let mut i = 0;
    while i < buf.len() {
        match buf[i] {
            b'(' => i = skip_pdf_literal_string(buf, i),
            b'<' if buf.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => i = skip_pdf_hex_string(buf, i),
            b'%' => {
                while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
                    i += 1;
                }
            }
            b if b == target => return Some(i),
            _ => i += 1,
        }
    }
    None
}

fn find_stream_keyword(buf: &[u8]) -> Option<usize> {
    let needle = b"stream";
    let mut pos = 0;
    while let Some(rel) = find_subslice(&buf[pos..], needle) {
        let idx = pos + rel;
        let prev_ok = idx == 0 || !buf[idx - 1].is_ascii_alphanumeric();
        let next = buf.get(idx + needle.len()).copied();
        let next_ok = matches!(next, Some(b'\n' | b'\r'));
        if prev_ok && next_ok {
            return Some(idx);
        }
        pos = idx + needle.len();
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn parse_first_usize(buf: &[u8]) -> Option<usize> {
    let mut start = skip_pdf_ws_and_comments(buf, 0);
    if buf.get(start) == Some(&b'+') {
        start += 1;
    }
    let mut end = start;
    while end < buf.len() && buf[end].is_ascii_digit() {
        end += 1;
    }
    if end == start || buf.get(end).copied().is_some_and(is_pdf_name_char) {
        return None;
    }
    std::str::from_utf8(&buf[start..end]).ok()?.parse().ok()
}

fn parse_exact_usize(buf: &[u8]) -> Option<usize> {
    let mut start = skip_pdf_ws_and_comments(buf, 0);
    if buf.get(start) == Some(&b'+') {
        start += 1;
    }
    let mut end = start;
    while end < buf.len() && buf[end].is_ascii_digit() {
        end += 1;
    }
    if end == start || skip_pdf_ws_and_comments(buf, end) != buf.len() {
        return None;
    }
    std::str::from_utf8(&buf[start..end]).ok()?.parse().ok()
}

fn is_pdf_null(buf: &[u8]) -> bool {
    let start = skip_pdf_ws_and_comments(buf, 0);
    buf[start..].starts_with(b"null")
        && !buf.get(start + 4).copied().is_some_and(is_pdf_name_char)
        && skip_pdf_ws_and_comments(buf, start + 4) == buf.len()
}

fn skip_pdf_name_token(buf: &[u8], start: usize) -> usize {
    if buf.get(start) != Some(&b'/') {
        return start;
    }
    let mut end = start + 1;
    while end < buf.len() && is_pdf_name_char(buf[end]) {
        end += 1;
    }
    end
}

fn skip_pdf_regular_or_single(buf: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < buf.len() && is_pdf_name_char(buf[end]) {
        end += 1;
    }
    if end == start {
        (start + 1).min(buf.len())
    } else {
        end
    }
}

fn decode_pdf_name_bytes(bytes: &[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            if i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit()
                && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
                && val != 0
            {
                out.push(val);
                i += 3;
                continue;
            }
            return None;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Parses a leading PDF Name token (`/...`), skipping whitespace and `%...` comments, and
/// strictly decoding ISO 32000-1 §7.3.5 `#XX` hex escapes (rejecting non-hex escapes like `#+5`).
fn parse_leading_pdf_name(buf: &[u8]) -> Option<(String, usize)> {
    let start = skip_pdf_ws_and_comments(buf, 0);
    if buf.get(start) != Some(&b'/') {
        return None;
    }
    let mut end = start + 1;
    while end < buf.len() && is_pdf_name_char(buf[end]) {
        end += 1;
    }
    let name = decode_pdf_name_bytes(&buf[start + 1..end])?;
    Some((name, end))
}

fn normalize_dict_key(key: &[u8]) -> Option<&str> {
    std::str::from_utf8(key.strip_prefix(b"/").unwrap_or(key)).ok()
}

/// Walks top-level `(decoded_key_name, value_bytes)` pairs inside a PDF dictionary `<< ... >>`,
/// skipping PDF whitespace and `%...` comments between every token, decoding ISO 32000-1 §7.3.5
/// `#XX` Name hex escapes on keys, and enforcing ISO 32000-1 §7.3.7 unique-key rejection.
fn parse_dict_entries_unique(dict: &[u8], context: &str) -> PdfResult<Vec<(String, Vec<u8>)>> {
    let mut entries = Vec::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    let start = skip_pdf_ws_and_comments(dict, 0);
    if !dict[start..].starts_with(b"<<") {
        return Err(PdfError::Parse(format!(
            "expected PDF dictionary << ... >> in {context}"
        )));
    }
    let dict_end = find_dict_end(dict, start)
        .ok_or_else(|| PdfError::Parse(format!("unclosed PDF dictionary in {context}")))?;
    let inner = &dict[start + 2..dict_end - 2];
    let mut i = 0;
    while i < inner.len() {
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            break;
        }
        let (key, key_consumed) = parse_leading_pdf_name(&inner[i..]).ok_or_else(|| {
            PdfError::Parse(format!("invalid PDF Name key in dictionary ({context})"))
        })?;
        if !seen_keys.insert(key.clone()) {
            return Err(PdfError::Parse(format!(
                "duplicate PDF dictionary key '/{key}' in {context} (ISO 32000-1 §7.3.7)"
            )));
        }
        i += key_consumed;
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            return Err(PdfError::Parse(format!(
                "dictionary key '/{key}' missing value in {context}"
            )));
        }
        let val_start = i;
        let val_end = if inner[i..].starts_with(b"<<") {
            find_dict_end(inner, i).ok_or_else(|| {
                PdfError::Parse(format!("unclosed nested dictionary under '/{key}' in {context}"))
            })?
        } else if inner[i] == b'[' {
            find_bracket_array_end(inner, i).ok_or_else(|| {
                PdfError::Parse(format!("unclosed array under '/{key}' in {context}"))
            })?
        } else if inner[i] == b'(' {
            skip_pdf_literal_string(inner, i)
        } else if inner[i] == b'<' {
            skip_pdf_hex_string(inner, i)
        } else if inner[i] == b'/' {
            let (_, c) = parse_leading_pdf_name(&inner[i..]).ok_or_else(|| {
                PdfError::Parse(format!("invalid PDF Name value under '/{key}' in {context}"))
            })?;
            i + c
        } else if let Some((_, c)) = parse_leading_indirect_ref(&inner[i..]) {
            i + c
        } else {
            let mut end = i;
            while end < inner.len()
                && !is_pdf_whitespace(inner[end])
                && !is_pdf_delimiter(inner[end])
            {
                end += 1;
            }
            if end == i {
                end + 1
            } else {
                end
            }
        };
        entries.push((key, inner[val_start..val_end].to_vec()));
        i = val_end;
    }
    Ok(entries)
}

fn find_dict_entries_unique(dict: &[u8], key: &[u8], context: &str) -> PdfResult<Vec<Vec<u8>>> {
    let Some(target) = normalize_dict_key(key) else {
        return Ok(Vec::new());
    };
    Ok(parse_dict_entries_unique(dict, context)?
        .into_iter()
        .filter_map(|(k, v)| (k == target).then_some(v))
        .collect())
}

fn find_dict_entry_unique(dict: &[u8], key: &[u8], context: &str) -> PdfResult<Option<Vec<u8>>> {
    let Some(target) = normalize_dict_key(key) else {
        return Ok(None);
    };
    Ok(parse_dict_entries_unique(dict, context)?
        .into_iter()
        .find(|(k, v)| k == target && !is_pdf_null(v))
        .map(|(_, v)| v))
}

fn parse_name_after_key_unique(dict: &[u8], key: &[u8], context: &str) -> PdfResult<Option<String>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    let Some((name, consumed)) = parse_leading_pdf_name(&val) else {
        return Ok(None);
    };
    if skip_pdf_ws_and_comments(&val, consumed) == val.len() {
        Ok(Some(name))
    } else {
        Ok(None)
    }
}

fn parse_usize_after_key_unique(
    dict: &[u8],
    key: &[u8],
    context: &str,
) -> PdfResult<Option<usize>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    Ok(parse_exact_usize(&val))
}

fn parse_indirect_ref_after_key_unique(
    dict: &[u8],
    key: &[u8],
    context: &str,
) -> PdfResult<Option<usize>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    let Some((obj, consumed)) = parse_leading_indirect_ref(&val) else {
        return Ok(None);
    };
    if skip_pdf_ws_and_comments(&val, consumed) == val.len() {
        Ok(Some(obj))
    } else {
        Ok(None)
    }
}

fn parse_indirect_ref_after_key_strict(
    dict: &[u8],
    key: &[u8],
    context: &str,
) -> PdfResult<Option<usize>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    let Some((obj, consumed)) = parse_leading_indirect_ref(&val) else {
        return Err(PdfError::Parse(format!(
            "expected indirect reference in {context}"
        )));
    };
    if skip_pdf_ws_and_comments(&val, consumed) == val.len() {
        Ok(Some(obj))
    } else {
        Err(PdfError::Parse(format!(
            "trailing tokens after indirect reference in {context}"
        )))
    }
}

/// Checks whether a PDF value is `null` or an indirect reference chain resolving to `null`.
fn resolves_to_pdf_null(
    val: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<bool> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(true);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect reference involving object {obj_num}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN})"
                )));
            }
            current = slice_indirect_object(pdf, xref, obj_num)?;
            continue;
        }
        return Ok(false);
    }
    Err(PdfError::Parse(format!(
        "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN})"
    )))
}

/// Checks whether a PDF value resolves (possibly through indirect refs) to `null` or the exact PDF Name `/expected_name`.
fn resolves_to_null_or_name(
    val: &[u8],
    expected_name: &str,
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<bool> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(true);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect reference involving object {obj_num}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN})"
                )));
            }
            current = slice_indirect_object(pdf, xref, obj_num)?;
            continue;
        }
        if let Some((name, consumed)) = parse_leading_pdf_name(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
            && name == expected_name
        {
            return Ok(true);
        }
        return Ok(false);
    }
    Err(PdfError::Parse(format!(
        "indirect reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN})"
    )))
}

/// Resolves an optional non-negative integer dictionary entry (supporting signed `+N` and
/// indirect reference chains). Returns `Ok(None)` if absent or resolving to `null`, and fails
/// closed with `Err(PdfError::Parse(...))` if present and non-null yet fails integer parsing.
fn resolve_optional_usize_after_key(
    dict: &[u8],
    key: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Option<usize>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    let mut current = val;
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect integer reference involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect integer reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            let mut slice_visited = BTreeSet::new();
            current = slice_indirect_object_inner(pdf, xref, obj_num, &mut slice_visited, false)?;
            continue;
        }
        let n = parse_exact_usize(trimmed).ok_or_else(|| {
            PdfError::Parse(format!("malformed integer value for {context}"))
        })?;
        return Ok(Some(n));
    }
    Err(PdfError::Parse(format!(
        "indirect integer reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn parse_leading_indirect_ref(buf: &[u8]) -> Option<(usize, usize)> {
    let i0 = skip_pdf_ws_and_comments(buf, 0);
    let mut i = i0;
    while i < buf.len() && buf[i].is_ascii_digit() {
        i += 1;
    }
    if i == i0 {
        return None;
    }
    let obj_num: usize = std::str::from_utf8(&buf[i0..i]).ok()?.parse().ok()?;
    let i1 = skip_pdf_ws_and_comments(buf, i);
    if i1 == i {
        return None;
    }
    let mut j = i1;
    while j < buf.len() && buf[j].is_ascii_digit() {
        j += 1;
    }
    if j == i1 {
        return None;
    }
    let i2 = skip_pdf_ws_and_comments(buf, j);
    if i2 == j {
        return None;
    }
    if buf.get(i2) == Some(&b'R')
        && !buf.get(i2 + 1).copied().is_some_and(is_pdf_name_char)
    {
        Some((obj_num, i2 + 1))
    } else {
        None
    }
}

fn extract_refs_from_bracket_array(buf: &[u8]) -> Vec<usize> {
    let Some(arr_start) = find_byte_outside_strings(buf, b'[') else {
        return Vec::new();
    };
    let Some(arr_end) = find_bracket_array_end(buf, arr_start) else {
        return Vec::new();
    };
    let inner = &buf[arr_start + 1..arr_end - 1];
    let mut refs = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            break;
        }
        if inner[i] == b'(' {
            i = skip_pdf_literal_string(inner, i);
        } else if inner[i] == b'<' && inner.get(i + 1) == Some(&b'<') {
            i = find_dict_end(inner, i).unwrap_or(inner.len());
        } else if inner[i] == b'<' {
            i = skip_pdf_hex_string(inner, i);
        } else if inner[i] == b'/' {
            i = skip_pdf_name_token(inner, i);
        } else if inner[i] == b'[' {
            i = find_bracket_array_end(inner, i).unwrap_or(inner.len());
        } else if let Some((obj, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
            refs.push(obj);
            i += consumed;
        } else {
            i = skip_pdf_regular_or_single(inner, i);
        }
    }
    refs
}

fn extract_dicts_or_refs_from_bracket_array(
    buf: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<Vec<Vec<u8>>> {
    let Some(arr_start) = find_byte_outside_strings(buf, b'[') else {
        return Ok(Vec::new());
    };
    let Some(arr_end) = find_bracket_array_end(buf, arr_start) else {
        return Err(PdfError::Parse("unclosed PDF array".into()));
    };
    let inner = &buf[arr_start + 1..arr_end - 1];
    let mut out = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            break;
        }
        if inner[i..].starts_with(b"<<") {
            let end = find_dict_end(inner, i)
                .ok_or_else(|| PdfError::Parse("unclosed inline dict inside PDF array".into()))?;
            let _ = parse_dict_entries_unique(&inner[i..end], "inline dict inside PDF array")?;
            out.push(inner[i..end].to_vec());
            i = end;
        } else if let Some((_, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
            let ref_slice = &inner[i..i + consumed];
            if let Some((dict_bytes, _)) =
                resolve_dict_chain_unmarked(ref_slice, xref, pdf, "indirect entry in PDF array")?
            {
                out.push(dict_bytes);
            }
            i += consumed;
        } else if inner[i] == b'(' {
            i = skip_pdf_literal_string(inner, i);
        } else if inner[i] == b'<' {
            i = skip_pdf_hex_string(inner, i);
        } else if inner[i] == b'/' {
            i = skip_pdf_name_token(inner, i);
        } else if inner[i] == b'[' {
            i = find_bracket_array_end(inner, i).unwrap_or(inner.len());
        } else {
            i = skip_pdf_regular_or_single(inner, i);
        }
    }
    Ok(out)
}

fn resolve_dict_after_key_unique(
    parent_dict: &[u8],
    key: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Option<Vec<u8>>> {
    let Some(val) = find_dict_entry_unique(parent_dict, key, context)? else {
        return Ok(None);
    };
    Ok(resolve_dict_chain_unmarked(&val, xref, pdf, context)?.map(|(bytes, _)| bytes))
}

fn resolve_array_value_strict(
    val: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited_objs: &mut BTreeSet<(PdfObjRole, usize)>,
    role: PdfObjRole,
    context: &str,
) -> PdfResult<Option<Vec<u8>>> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    let mut resolved_obj: Option<usize> = None;

    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect array reference involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect array reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            if visited_objs.contains(&(role, obj_num)) {
                return Ok(None);
            }
            let mut slice_visited = BTreeSet::new();
            current = slice_indirect_object_inner(pdf, xref, obj_num, &mut slice_visited, false)?;
            resolved_obj = Some(obj_num);
            continue;
        }
        if trimmed.starts_with(b"[") {
            let end = find_bracket_array_end(trimmed, 0)
                .ok_or_else(|| PdfError::Parse(format!("unclosed PDF array in {context}")))?;
            if resolved_obj.is_none()
                && skip_pdf_ws_and_comments(trimmed, end) != trimmed.len()
            {
                return Err(PdfError::Parse(format!(
                    "trailing tokens after inline array in {context}"
                )));
            }
            for id in chain_visited {
                visited_objs.insert((role, id));
            }
            return Ok(Some(trimmed[..end].to_vec()));
        }
        return Err(PdfError::Parse(format!(
            "expected PDF array or indirect reference in {context}"
        )));
    }
    Err(PdfError::Parse(format!(
        "indirect array reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn resolve_array_bytes_after_key_unique(
    parent_dict: &[u8],
    key: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Option<Vec<u8>>> {
    let Some(val) = find_dict_entry_unique(parent_dict, key, context)? else {
        return Ok(None);
    };
    let mut current = val;
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect array reference involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect array reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            let mut slice_visited = BTreeSet::new();
            current = slice_indirect_object_inner(pdf, xref, obj_num, &mut slice_visited, false)?;
            continue;
        }
        if trimmed.starts_with(b"[") {
            let end = find_bracket_array_end(trimmed, 0)
                .ok_or_else(|| PdfError::Parse(format!("unclosed PDF array in {context}")))?;
            if skip_pdf_ws_and_comments(trimmed, end) != trimmed.len() {
                return Err(PdfError::Parse(format!(
                    "trailing tokens after array in {context}"
                )));
            }
            return Ok(Some(trimmed[..end].to_vec()));
        }
        return Err(PdfError::Parse(format!(
            "expected PDF array or indirect reference in {context}"
        )));
    }
    Err(PdfError::Parse(format!(
        "indirect array reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn resolve_array_refs_after_key_unique(
    parent_dict: &[u8],
    key: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Vec<usize>> {
    let Some(arr) = resolve_array_bytes_after_key_unique(parent_dict, key, xref, pdf, context)?
    else {
        return Ok(Vec::new());
    };
    Ok(extract_refs_from_bracket_array(&arr))
}

fn resolve_pdf_string_value_strict(
    val: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Option<String>> {
    let mut current = val.to_vec();
    let mut chain_visited: BTreeSet<usize> = BTreeSet::new();
    for _ in 0..=MAX_INDIRECT_REF_CHAIN {
        let start = skip_pdf_ws_and_comments(&current, 0);
        let trimmed = &current[start..];
        if trimmed.is_empty() || is_pdf_null(trimmed) {
            return Ok(None);
        }
        if let Some((obj_num, consumed)) = parse_leading_indirect_ref(trimmed)
            && skip_pdf_ws_and_comments(trimmed, consumed) == trimmed.len()
        {
            if !chain_visited.insert(obj_num) {
                return Err(PdfError::Parse(format!(
                    "cyclic indirect string reference involving object {obj_num} in {context}"
                )));
            }
            if chain_visited.len() > MAX_INDIRECT_REF_CHAIN {
                return Err(PdfError::Parse(format!(
                    "indirect string reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
                )));
            }
            let mut slice_visited = BTreeSet::new();
            current = slice_indirect_object_inner(pdf, xref, obj_num, &mut slice_visited, false)?;
            continue;
        }
        let Some((s, consumed)) = parse_leading_pdf_string(trimmed) else {
            return Err(PdfError::Parse(format!(
                "expected PDF string in {context}"
            )));
        };
        if skip_pdf_ws_and_comments(trimmed, consumed) != trimmed.len() {
            return Err(PdfError::Parse(format!(
                "trailing tokens after PDF string in {context}"
            )));
        }
        return Ok(Some(s));
    }
    Err(PdfError::Parse(format!(
        "indirect string reference chain exceeds maximum depth ({MAX_INDIRECT_REF_CHAIN}) in {context}"
    )))
}

fn extract_pdf_string_value_strict(
    dict: &[u8],
    key: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    context: &str,
) -> PdfResult<Option<String>> {
    let Some(val) = find_dict_entry_unique(dict, key, context)? else {
        return Ok(None);
    };
    resolve_pdf_string_value_strict(&val, xref, pdf, context)
}

/// Strictly parses a `/Names` name-tree leaf array as alternating `(PDFString, IndirectRef)`
/// pairs (resolving indirect string keys if referenced), failing closed on PDF Names, non-string
/// keys, missing values (odd element count), or non-reference values.
fn extract_name_tree_pairs_from_bracket_array(
    buf: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
) -> PdfResult<Vec<(String, usize)>> {
    let arr_start = skip_pdf_ws_and_comments(buf, 0);
    if buf.get(arr_start) != Some(&b'[') {
        return Err(PdfError::Parse(
            "expected bracket array in /Names /EmbeddedFiles leaf".into(),
        ));
    }
    let arr_end = find_bracket_array_end(buf, arr_start)
        .ok_or_else(|| PdfError::Parse("unclosed /Names /EmbeddedFiles leaf array".into()))?;
    let inner = &buf[arr_start + 1..arr_end - 1];
    let mut pairs = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            break;
        }
        // 1. Key element MUST be a PDF string (literal or hex) or an indirect ref resolving to a PDF string.
        let key_str = if inner[i] == b'(' || (inner[i] == b'<' && inner.get(i + 1) != Some(&b'<')) {
            let (decoded, consumed) = parse_leading_pdf_string(&inner[i..]).ok_or_else(|| {
                PdfError::Parse("malformed PDF string key in /Names /EmbeddedFiles array".into())
            })?;
            i += consumed;
            decoded
        } else if let Some((_, consumed)) = parse_leading_indirect_ref(&inner[i..]) {
            let ref_slice = &inner[i..i + consumed];
            i += consumed;
            resolve_pdf_string_value_strict(
                ref_slice,
                xref,
                pdf,
                "/Names /EmbeddedFiles indirect key",
            )?
            .ok_or_else(|| {
                PdfError::Parse(
                    "null or missing string key in /Names /EmbeddedFiles leaf array".into(),
                )
            })?
        } else if inner[i] == b'/' {
            let _ = parse_leading_pdf_name(&inner[i..]);
            return Err(PdfError::Parse(
                "non-string PDF Name key in /Names /EmbeddedFiles leaf array".into(),
            ));
        } else {
            return Err(PdfError::Parse(
                "missing or non-string key in /Names /EmbeddedFiles leaf array".into(),
            ));
        };

        // 2. Value element MUST be present (even element count) and MUST be an indirect reference.
        i = skip_pdf_ws_and_comments(inner, i);
        if i >= inner.len() {
            return Err(PdfError::Parse(format!(
                "odd element count in /Names /EmbeddedFiles leaf array (missing value for key '{key_str}')"
            )));
        }
        if inner[i] == b'/' {
            let _ = parse_leading_pdf_name(&inner[i..]);
            return Err(PdfError::Parse(format!(
                "non-reference PDF Name value for key '{key_str}' in /Names /EmbeddedFiles leaf array"
            )));
        }
        let Some((val_obj, consumed)) = parse_leading_indirect_ref(&inner[i..]) else {
            return Err(PdfError::Parse(format!(
                "expected indirect reference value for key '{key_str}' in /Names /EmbeddedFiles leaf array"
            )));
        };
        pairs.push((key_str, val_obj));
        i += consumed;
    }
    Ok(pairs)
}

fn collect_name_tree_entries(
    node_dict: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
    seen_tree_keys: &mut BTreeSet<String>,
    out: &mut Vec<(String, usize)>,
) -> PdfResult<()> {
    let _ = parse_dict_entries_unique(node_dict, "/Names /EmbeddedFiles tree node")?;
    if let Some(names_arr) = resolve_array_bytes_after_key_unique(
        node_dict,
        b"/Names",
        xref,
        pdf,
        "/Names /EmbeddedFiles /Names",
    )? {
        for (name_key, obj_ref) in
            extract_name_tree_pairs_from_bracket_array(&names_arr, xref, pdf)?
        {
            if !seen_tree_keys.insert(name_key.clone()) {
                return Err(PdfError::Parse(format!(
                    "duplicate key '{name_key}' in /Names /EmbeddedFiles name tree"
                )));
            }
            out.push((name_key, obj_ref));
        }
    }
    for kid in resolve_array_refs_after_key_unique(
        node_dict,
        b"/Kids",
        xref,
        pdf,
        "/Names /EmbeddedFiles /Kids",
    )? {
        if !visited.insert(kid) {
            return Err(PdfError::Parse(format!(
                "cyclic /Names /EmbeddedFiles /Kids reference involving object {kid}"
            )));
        }
        let kid_body = slice_indirect_object(pdf, xref, kid)?;
        collect_name_tree_entries(&kid_body, xref, pdf, visited, seen_tree_keys, out)?;
    }
    Ok(())
}

fn collect_embedded_files_with_names_from_catalog(
    catalog: &[u8],
    xref: &BTreeMap<usize, usize>,
    pdf: &[u8],
    visited: &mut BTreeSet<usize>,
) -> PdfResult<Vec<(String, usize)>> {
    let mut entries = Vec::new();
    let mut seen_tree_keys = BTreeSet::new();
    if let Some(names_dict) =
        resolve_dict_after_key_unique(catalog, b"/Names", xref, pdf, "Catalog /Names")?
        && let Some(ef_dict) = resolve_dict_after_key_unique(
            &names_dict,
            b"/EmbeddedFiles",
            xref,
            pdf,
            "Catalog /Names /EmbeddedFiles",
        )?
    {
        collect_name_tree_entries(
            &ef_dict,
            xref,
            pdf,
            visited,
            &mut seen_tree_keys,
            &mut entries,
        )?;
    }
    Ok(entries)
}

const XMP_NS_META: &str = "adobe:ns:meta/";
const XMP_NS_RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XMP_NS_PDFAID: &str = "http://www.aiim.org/pdfa/ns/id/";
const XMP_NS_FACTURX: &str = "urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#";

struct XmpElemFrame {
    raw_qname: String,
    ns_uri: Option<String>,
    local_name: String,
    ns_bindings: BTreeMap<String, String>,
    text: String,
    has_child_elements: bool,
    is_doc_description: bool,
}

fn is_xml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn skip_xml_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_xml_ws(bytes[i]) {
        i += 1;
    }
    i
}

fn is_xml_name_start_char(ch: char) -> bool {
    ch == ':'
        || ch == '_'
        || ch.is_ascii_alphabetic()
        || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
}

fn is_xml_name_char(ch: char) -> bool {
    is_xml_name_start_char(ch)
        || ch == '-'
        || ch == '.'
        || ch.is_ascii_digit()
        || ch == '\u{00B7}'
}

fn read_xml_name(s: &str, start: usize) -> PdfResult<(&str, usize)> {
    let mut iter = s[start..].char_indices();
    let Some((_, first)) = iter.next() else {
        return Err(PdfError::Parse("unexpected EOF reading XML name in XMP".into()));
    };
    if !is_xml_name_start_char(first) {
        return Err(PdfError::Parse(format!(
            "invalid XML name start character '{first}' in XMP"
        )));
    }
    let mut end = start + first.len_utf8();
    for (rel, ch) in iter {
        if is_xml_name_char(ch) {
            end = start + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    Ok((&s[start..end], end))
}

fn split_xml_qname(qname: &str) -> PdfResult<(Option<&str>, &str)> {
    if let Some((prefix, local)) = qname.split_once(':') {
        if prefix.is_empty() || local.is_empty() || local.contains(':') {
            return Err(PdfError::Parse(format!("invalid XML QName '{qname}' in XMP")));
        }
        Ok((Some(prefix), local))
    } else {
        Ok((None, qname))
    }
}

fn resolve_xml_qname(
    qname: &str,
    ns_bindings: &BTreeMap<String, String>,
    is_attribute: bool,
) -> PdfResult<(Option<String>, String)> {
    let (prefix, local) = split_xml_qname(qname)?;
    match prefix {
        Some("xml") => Ok((
            Some("http://www.w3.org/XML/1998/namespace".to_string()),
            local.to_string(),
        )),
        Some(p) => {
            let uri = ns_bindings.get(p).ok_or_else(|| {
                PdfError::Parse(format!(
                    "unbound XML namespace prefix '{p}' on '{qname}' in XMP"
                ))
            })?;
            Ok((Some(uri.clone()), local.to_string()))
        }
        None if is_attribute => Ok((None, local.to_string())),
        None => Ok((
            ns_bindings.get("").filter(|u| !u.is_empty()).cloned(),
            local.to_string(),
        )),
    }
}

fn record_xmp_prop(slot: &mut Option<String>, label: &str, value: &str) -> PdfResult<()> {
    let trimmed = value.trim();
    if let Some(existing) = slot.as_deref()
        && existing != trimmed
    {
        return Err(PdfError::Parse(format!(
            "conflicting XMP {label} declarations ('{existing}' vs '{trimmed}')"
        )));
    }
    *slot = Some(trimmed.to_string());
    Ok(())
}

/// Strict RFC/W3C XML 1.0 + Namespaces + XMP/RDF parser that skips `<!--...-->` comments,
/// `<?...?>` processing instructions, and never parses markup inside text or `<![CDATA[...]]>`.
/// Verifies `pdfaid:part == "3"`, `pdfaid:conformance == "B"`, and Factur-X `DocumentFileName`
/// bound to their exact namespace URIs on real `<rdf:Description>` elements/attributes.
fn parse_and_verify_pdfa3_xmp(raw_xmp: &str) -> PdfResult<String> {
    let s = raw_xmp.strip_prefix('\u{FEFF}').unwrap_or(raw_xmp);
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<XmpElemFrame> = Vec::new();
    let mut seen_root = false;
    let mut seen_xmpmeta = false;
    let mut seen_rdf = false;
    let mut pdfaid_part: Option<String> = None;
    let mut pdfaid_conformance: Option<String> = None;
    let mut fx_doc_filename: Option<String> = None;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if bytes[i..].starts_with(b"<!--") {
                let search = &s[i + 4..];
                let Some(rel_end) = search.find("-->") else {
                    return Err(PdfError::Parse("unclosed XML comment in XMP".into()));
                };
                i = i + 4 + rel_end + 3;
            } else if bytes[i..].starts_with(b"<![CDATA[") {
                let Some(top) = stack.last_mut() else {
                    return Err(PdfError::Parse(
                        "unexpected CDATA section outside root XML element in XMP".into(),
                    ));
                };
                let search = &s[i + 9..];
                let Some(rel_end) = search.find("]]>") else {
                    return Err(PdfError::Parse("unclosed CDATA section in XMP".into()));
                };
                // CDATA is strictly character data: append verbatim, NEVER parse as markup.
                top.text.push_str(&search[..rel_end]);
                i = i + 9 + rel_end + 3;
            } else if bytes[i..].starts_with(b"<?") {
                let search = &s[i + 2..];
                let Some(rel_end) = search.find("?>") else {
                    return Err(PdfError::Parse(
                        "unclosed XML processing instruction in XMP".into(),
                    ));
                };
                i = i + 2 + rel_end + 2;
            } else if bytes[i..].starts_with(b"<!") {
                return Err(PdfError::Parse(
                    "forbidden XML DOCTYPE/ENTITY declaration in XMP".into(),
                ));
            } else if bytes[i..].starts_with(b"</") {
                let (close_qname, after_name) = read_xml_name(s, i + 2)?;
                let j = skip_xml_ws(bytes, after_name);
                if bytes.get(j) != Some(&b'>') {
                    return Err(PdfError::Parse(format!(
                        "malformed XML closing tag '</{close_qname}' in XMP"
                    )));
                }
                i = j + 1;

                let frame = stack.pop().ok_or_else(|| {
                    PdfError::Parse(format!(
                        "unexpected XML closing tag '</{close_qname}>' in XMP"
                    ))
                })?;
                if frame.raw_qname != close_qname {
                    return Err(PdfError::Parse(format!(
                        "mismatched XML closing tag '</{close_qname}>' for '<{}>' in XMP",
                        frame.raw_qname
                    )));
                }

                // Direct child property element of a document-level `<rdf:Description>`.
                if stack.len() == 3
                    && stack[2].is_doc_description
                    && !frame.has_child_elements
                {
                    match (frame.ns_uri.as_deref(), frame.local_name.as_str()) {
                        (Some(XMP_NS_PDFAID), "part") => {
                            record_xmp_prop(&mut pdfaid_part, "pdfaid:part", &frame.text)?;
                        }
                        (Some(XMP_NS_PDFAID), "conformance") => {
                            record_xmp_prop(
                                &mut pdfaid_conformance,
                                "pdfaid:conformance",
                                &frame.text,
                            )?;
                        }
                        (Some(XMP_NS_FACTURX), "DocumentFileName") => {
                            record_xmp_prop(
                                &mut fx_doc_filename,
                                "fx:DocumentFileName",
                                &frame.text,
                            )?;
                        }
                        _ => {}
                    }
                }
            } else {
                // Opening or self-closing tag `<qname ...>` / `<qname .../>`.
                let (tag_qname, mut j) = read_xml_name(s, i + 1)?;
                let mut attrs: Vec<(&str, String)> = Vec::new();
                let mut seen_attrs: BTreeSet<&str> = BTreeSet::new();
                let mut is_empty = false;

                loop {
                    let ws_start = j;
                    j = skip_xml_ws(bytes, j);
                    if j >= bytes.len() {
                        return Err(PdfError::Parse("unclosed XML start tag in XMP".into()));
                    }
                    if bytes[j] == b'>' {
                        j += 1;
                        break;
                    }
                    if bytes[j] == b'/' && bytes.get(j + 1) == Some(&b'>') {
                        is_empty = true;
                        j += 2;
                        break;
                    }
                    if j == ws_start {
                        return Err(PdfError::Parse(
                            "missing whitespace before XML attribute in XMP".into(),
                        ));
                    }
                    let (attr_name, next_j) = read_xml_name(s, j)?;
                    j = skip_xml_ws(bytes, next_j);
                    if bytes.get(j) != Some(&b'=') {
                        return Err(PdfError::Parse(format!(
                            "expected '=' after XML attribute '{attr_name}' in XMP"
                        )));
                    }
                    j = skip_xml_ws(bytes, j + 1);
                    let Some(&quote) = bytes.get(j) else {
                        return Err(PdfError::Parse(
                            "unexpected EOF in XML attribute value in XMP".into(),
                        ));
                    };
                    if quote != b'"' && quote != b'\'' {
                        return Err(PdfError::Parse(format!(
                            "unquoted XML attribute '{attr_name}' in XMP"
                        )));
                    }
                    j += 1;
                    let val_start = j;
                    while j < bytes.len() && bytes[j] != quote {
                        if bytes[j] == b'<' {
                            return Err(PdfError::Parse(
                                "illegal '<' inside XML attribute value in XMP".into(),
                            ));
                        }
                        j += 1;
                    }
                    if j >= bytes.len() {
                        return Err(PdfError::Parse(
                            "unclosed XML attribute quote in XMP".into(),
                        ));
                    }
                    let raw_val = &s[val_start..j];
                    j += 1;
                    if !seen_attrs.insert(attr_name) {
                        return Err(PdfError::Parse(format!(
                            "duplicate XML attribute '{attr_name}' in XMP"
                        )));
                    }
                    attrs.push((attr_name, xml_unescape(raw_val)?));
                }
                i = j;

                if stack.is_empty() {
                    if seen_root {
                        return Err(PdfError::Parse(
                            "multiple root XML elements in XMP metadata".into(),
                        ));
                    }
                    seen_root = true;
                } else {
                    if stack.len() >= 128 {
                        return Err(PdfError::Parse("XMP XML nesting exceeds depth limit".into()));
                    }
                    stack.last_mut().unwrap().has_child_elements = true;
                }

                let mut ns_bindings = stack
                    .last()
                    .map(|f| f.ns_bindings.clone())
                    .unwrap_or_default();
                for (aname, aval) in &attrs {
                    if *aname == "xmlns" {
                        if aval.is_empty() {
                            ns_bindings.remove("");
                        } else {
                            ns_bindings.insert(String::new(), aval.clone());
                        }
                    } else if let Some(prefix) = aname.strip_prefix("xmlns:") {
                        if prefix.is_empty() || prefix.contains(':') {
                            return Err(PdfError::Parse(format!(
                                "invalid xmlns attribute '{aname}' in XMP"
                            )));
                        }
                        if aval.is_empty() {
                            ns_bindings.remove(prefix);
                        } else {
                            ns_bindings.insert(prefix.to_string(), aval.clone());
                        }
                    }
                }

                let (elem_ns, elem_local) = resolve_xml_qname(tag_qname, &ns_bindings, false)?;

                let mut resolved_attrs: Vec<(Option<String>, String, String)> =
                    Vec::with_capacity(attrs.len());
                let mut seen_expanded_attrs: BTreeSet<(Option<String>, String)> = BTreeSet::new();
                for (aname, aval) in attrs {
                    if aname == "xmlns" || aname.starts_with("xmlns:") {
                        continue;
                    }
                    let (ans, alocal) = resolve_xml_qname(aname, &ns_bindings, true)?;
                    if !seen_expanded_attrs.insert((ans.clone(), alocal.clone())) {
                        return Err(PdfError::Parse(format!(
                            "duplicate expanded XML attribute '{{{}}}{alocal}' in XMP (XML Namespaces 1.0 §6.3)",
                            ans.as_deref().unwrap_or("")
                        )));
                    }
                    resolved_attrs.push((ans, alocal, aval));
                }

                if stack.is_empty()
                    && elem_ns.as_deref() == Some(XMP_NS_META)
                    && elem_local == "xmpmeta"
                {
                    seen_xmpmeta = true;
                } else if stack.len() == 1
                    && stack[0].ns_uri.as_deref() == Some(XMP_NS_META)
                    && stack[0].local_name == "xmpmeta"
                    && elem_ns.as_deref() == Some(XMP_NS_RDF)
                    && elem_local == "RDF"
                {
                    seen_rdf = true;
                }

                let is_top_description = stack.len() == 2
                    && stack[0].ns_uri.as_deref() == Some(XMP_NS_META)
                    && stack[0].local_name == "xmpmeta"
                    && stack[1].ns_uri.as_deref() == Some(XMP_NS_RDF)
                    && stack[1].local_name == "RDF"
                    && elem_ns.as_deref() == Some(XMP_NS_RDF)
                    && elem_local == "Description";

                let has_empty_rdf_about = resolved_attrs.iter().any(|(ans, alocal, aval)| {
                    ans.as_deref() == Some(XMP_NS_RDF) && alocal == "about" && aval.is_empty()
                });
                let has_rdf_id_or_node_id = resolved_attrs.iter().any(|(ans, alocal, _)| {
                    ans.as_deref() == Some(XMP_NS_RDF)
                        && (alocal == "ID" || alocal == "nodeID")
                });
                if is_top_description && has_rdf_id_or_node_id {
                    return Err(PdfError::Parse(
                        "XMP document-level <rdf:Description> forbids rdf:ID and rdf:nodeID attributes"
                            .into(),
                    ));
                }
                let is_doc_description = is_top_description && has_empty_rdf_about;

                // Attribute shorthand properties on a document-level `<rdf:Description>`.
                if is_doc_description {
                    for (ans, alocal, aval) in &resolved_attrs {
                        match (ans.as_deref(), alocal.as_str()) {
                            (Some(XMP_NS_PDFAID), "part") => {
                                record_xmp_prop(&mut pdfaid_part, "pdfaid:part", aval)?;
                            }
                            (Some(XMP_NS_PDFAID), "conformance") => {
                                record_xmp_prop(
                                    &mut pdfaid_conformance,
                                    "pdfaid:conformance",
                                    aval,
                                )?;
                            }
                            (Some(XMP_NS_FACTURX), "DocumentFileName") => {
                                record_xmp_prop(
                                    &mut fx_doc_filename,
                                    "fx:DocumentFileName",
                                    aval,
                                )?;
                            }
                            _ => {}
                        }
                    }
                }

                if !is_empty {
                    stack.push(XmpElemFrame {
                        raw_qname: tag_qname.to_string(),
                        ns_uri: elem_ns,
                        local_name: elem_local,
                        ns_bindings,
                        text: String::new(),
                        has_child_elements: false,
                        is_doc_description,
                    });
                }
            }
        } else {
            let text_start = i;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            let chunk = &s[text_start..i];
            if chunk.contains("]]>") {
                return Err(PdfError::Parse("illegal ']]>' in XML text in XMP".into()));
            }
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&xml_unescape(chunk)?);
            } else if !chunk.bytes().all(is_xml_ws) {
                return Err(PdfError::Parse(
                    "unexpected character data outside root XML element in XMP".into(),
                ));
            }
        }
    }

    if !stack.is_empty() {
        return Err(PdfError::Parse(format!(
            "unclosed XML element '<{}>' in XMP",
            stack.last().unwrap().raw_qname
        )));
    }
    if !seen_xmpmeta || !seen_rdf {
        return Err(PdfError::Parse(
            "Catalog /Metadata XMP stream missing <x:xmpmeta>/<rdf:RDF> structure".into(),
        ));
    }

    let part = pdfaid_part.ok_or_else(|| {
        PdfError::Parse("XMP metadata missing pdfaid:part declaration (expected 3)".into())
    })?;
    if part != "3" {
        return Err(PdfError::Parse(format!(
            "XMP metadata pdfaid:part is '{part}', expected '3' for PDF/A-3b"
        )));
    }
    let conf = pdfaid_conformance.ok_or_else(|| {
        PdfError::Parse("XMP metadata missing pdfaid:conformance declaration (expected B)".into())
    })?;
    if conf != "B" {
        return Err(PdfError::Parse(format!(
            "XMP metadata pdfaid:conformance is '{conf}', expected 'B' for PDF/A-3b"
        )));
    }
    let doc_filename = fx_doc_filename.ok_or_else(|| {
        PdfError::Parse("XMP metadata missing Factur-X fx:DocumentFileName declaration".into())
    })?;
    if doc_filename.is_empty() || !doc_filename.to_ascii_lowercase().ends_with(".xml") {
        return Err(PdfError::Parse(format!(
            "XMP fx:DocumentFileName '{doc_filename}' must be a non-empty .xml filename"
        )));
    }
    Ok(doc_filename)
}

fn validate_xml10_char_ref(cp: u32, entity: &str) -> PdfResult<char> {
    if matches!(
        cp,
        0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0xD800..=0xDFFF | 0xFFFE | 0xFFFF
    ) {
        return Err(PdfError::Parse(format!(
            "illegal XML 1.0 character reference '&{entity};' (U+{cp:04X}) in XMP"
        )));
    }
    char::from_u32(cp).ok_or_else(|| {
        PdfError::Parse(format!(
            "invalid Unicode codepoint in XML character reference '&{entity};' in XMP"
        ))
    })
}

fn xml_unescape(s: &str) -> PdfResult<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp + 1..];
        let Some(semi) = tail.find(';') else {
            return Err(PdfError::Parse("unescaped bare '&' in XMP XML".into()));
        };
        let entity = &tail[..semi];
        if entity.contains('&') {
            return Err(PdfError::Parse("unescaped bare '&' in XMP XML".into()));
        }
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            num if num.starts_with("#x") => {
                let digits = &num[2..];
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(PdfError::Parse(format!(
                        "invalid hex XML character reference '&{entity};' in XMP"
                    )));
                }
                let cp = u32::from_str_radix(digits, 16).map_err(|_| {
                    PdfError::Parse(format!(
                        "out-of-range hex XML character reference '&{entity};' in XMP"
                    ))
                })?;
                out.push(validate_xml10_char_ref(cp, entity)?);
            }
            num if num.starts_with("#X") => {
                return Err(PdfError::Parse(format!(
                    "illegal uppercase '#X' XML character reference '&{entity};' in XMP (XML 1.0 §4.1)"
                )));
            }
            num if num.starts_with('#') => {
                let digits = &num[1..];
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(PdfError::Parse(format!(
                        "invalid decimal XML character reference '&{entity};' in XMP"
                    )));
                }
                let cp = digits.parse::<u32>().map_err(|_| {
                    PdfError::Parse(format!(
                        "out-of-range decimal XML character reference '&{entity};' in XMP"
                    ))
                })?;
                out.push(validate_xml10_char_ref(cp, entity)?);
            }
            _ => {
                return Err(PdfError::Parse(format!(
                    "unknown XML entity reference '&{entity};' in XMP"
                )));
            }
        }
        rest = &tail[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

pub(crate) fn decode_winansi_byte(b: u8) -> char {
    match b {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        _ => char::from(b),
    }
}

fn decode_pdf_text_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    bytes.iter().map(|&b| decode_winansi_byte(b)).collect()
}

fn parse_leading_pdf_string(buf: &[u8]) -> Option<(String, usize)> {
    let start = skip_pdf_ws_and_comments(buf, 0);
    let after = &buf[start..];
    if after.first() == Some(&b'(') {
        let mut out = Vec::new();
        let mut i = 1;
        let mut depth = 1usize;
        while i < after.len() {
            let b = after[i];
            if b == b'\\' && i + 1 < after.len() {
                i += 1;
                match after[i] {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0C),
                    b'(' => out.push(b'('),
                    b')' => out.push(b')'),
                    b'\\' => out.push(b'\\'),
                    c if (b'0'..=b'7').contains(&c) => {
                        let mut val = c - b'0';
                        for _ in 0..2 {
                            if i + 1 < after.len()
                                && (b'0'..=b'7').contains(&after[i + 1])
                            {
                                i += 1;
                                val = val.wrapping_mul(8).wrapping_add(after[i] - b'0');
                            }
                        }
                        out.push(val);
                    }
                    other => out.push(other),
                }
                i += 1;
                continue;
            }
            if b == b'(' {
                depth += 1;
                out.push(b);
            } else if b == b')' {
                depth -= 1;
                if depth == 0 {
                    return Some((decode_pdf_text_bytes(&out), start + i + 1));
                }
                out.push(b);
            } else {
                out.push(b);
            }
            i += 1;
        }
        None
    } else if after.first() == Some(&b'<') && after.get(1) != Some(&b'<') {
        let close = after.iter().position(|&b| b == b'>')?;
        let hex_str = std::str::from_utf8(&after[1..close]).ok()?;
        let hex_clean: String = hex_str.chars().filter(|c| !c.is_whitespace()).collect();
        let chars: Vec<u8> = hex_clean.bytes().collect();
        if !chars.iter().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut bytes = Vec::with_capacity(chars.len().div_ceil(2));
        let mut i = 0;
        while i + 1 < chars.len() {
            let pair = std::str::from_utf8(&chars[i..i + 2]).ok()?;
            bytes.push(u8::from_str_radix(pair, 16).ok()?);
            i += 2;
        }
        if i < chars.len() {
            let nibble = (chars[i] as char).to_digit(16)? as u8;
            bytes.push(nibble << 4);
        }
        Some((decode_pdf_text_bytes(&bytes), start + close + 1))
    } else {
        None
    }
}

// ============================================================================
// ISO/IEC 15417 Code 128B Vector Encoder
// ============================================================================

/// Complete ISO/IEC 15417 Code 128 symbol table (values 0..=105).
/// Each entry has 6 alternating `[bar, space, bar, space, bar, space]` module widths summing to 11.
const CODE128_PATTERNS: [[u8; 6]; 106] = [
    [2, 1, 2, 2, 2, 2], [2, 2, 2, 1, 2, 2], [2, 2, 2, 2, 2, 1], [1, 2, 1, 2, 2, 3],
    [1, 2, 1, 3, 2, 2], [1, 3, 1, 2, 2, 2], [1, 2, 2, 2, 1, 3], [1, 2, 2, 3, 1, 2],
    [1, 3, 2, 2, 1, 2], [2, 2, 1, 2, 1, 3], [2, 2, 1, 3, 1, 2], [2, 3, 1, 2, 1, 2],
    [1, 1, 2, 2, 3, 2], [1, 2, 2, 1, 3, 2], [1, 2, 2, 2, 3, 1], [1, 1, 3, 2, 2, 2],
    [1, 2, 3, 1, 2, 2], [1, 2, 3, 2, 2, 1], [2, 2, 3, 2, 1, 1], [2, 2, 1, 1, 3, 2],
    [2, 2, 1, 2, 3, 1], [2, 1, 3, 2, 1, 2], [2, 2, 3, 1, 1, 2], [3, 1, 2, 1, 3, 1],
    [3, 1, 1, 2, 2, 2], [3, 2, 1, 1, 2, 2], [3, 2, 1, 2, 2, 1], [3, 1, 2, 2, 1, 2],
    [3, 2, 2, 1, 1, 2], [3, 2, 2, 2, 1, 1], [2, 1, 2, 1, 2, 3], [2, 1, 2, 3, 2, 1],
    [2, 3, 2, 1, 2, 1], [1, 1, 1, 3, 2, 3], [1, 3, 1, 1, 2, 3], [1, 3, 1, 3, 2, 1],
    [1, 1, 2, 3, 1, 3], [1, 3, 2, 1, 1, 3], [1, 3, 2, 3, 1, 1], [2, 1, 1, 3, 1, 3],
    [2, 3, 1, 1, 1, 3], [2, 3, 1, 3, 1, 1], [1, 1, 2, 1, 3, 3], [1, 1, 2, 3, 3, 1],
    [1, 3, 2, 1, 3, 1], [1, 1, 3, 1, 2, 3], [1, 1, 3, 3, 2, 1], [1, 3, 3, 1, 2, 1],
    [3, 1, 3, 1, 2, 1], [2, 1, 1, 3, 3, 1], [2, 3, 1, 1, 3, 1], [2, 1, 3, 1, 1, 3],
    [2, 1, 3, 3, 1, 1], [2, 1, 3, 1, 3, 1], [3, 1, 1, 1, 2, 3], [3, 1, 1, 3, 2, 1],
    [3, 3, 1, 1, 2, 1], [3, 1, 2, 1, 1, 3], [3, 1, 2, 3, 1, 1], [3, 3, 2, 1, 1, 1],
    [3, 1, 4, 1, 1, 1], [2, 2, 1, 4, 1, 1], [4, 3, 1, 1, 1, 1], [1, 1, 1, 2, 2, 4],
    [1, 1, 1, 4, 2, 2], [1, 2, 1, 1, 2, 4], [1, 2, 1, 4, 2, 1], [1, 4, 1, 1, 2, 2],
    [1, 4, 1, 2, 2, 1], [1, 1, 2, 2, 1, 4], [1, 1, 2, 4, 1, 2], [1, 2, 2, 1, 1, 4],
    [1, 2, 2, 4, 1, 1], [1, 4, 2, 1, 1, 2], [1, 4, 2, 2, 1, 1], [2, 4, 1, 2, 1, 1],
    [2, 2, 1, 1, 1, 4], [4, 1, 3, 1, 1, 1], [2, 4, 1, 1, 1, 2], [1, 3, 4, 1, 1, 1],
    [1, 1, 1, 2, 4, 2], [1, 2, 1, 1, 4, 2], [1, 2, 1, 2, 4, 1], [1, 1, 4, 2, 1, 2],
    [1, 2, 4, 1, 1, 2], [1, 2, 4, 2, 1, 1], [4, 1, 1, 2, 1, 2], [4, 2, 1, 1, 1, 2],
    [4, 2, 1, 2, 1, 1], [2, 1, 2, 1, 4, 1], [2, 1, 4, 1, 2, 1], [4, 1, 2, 1, 2, 1],
    [1, 1, 1, 1, 4, 3], [1, 1, 1, 3, 4, 1], [1, 3, 1, 1, 4, 1], [1, 1, 4, 1, 1, 3],
    [1, 1, 4, 3, 1, 1], [4, 1, 1, 1, 1, 3], [4, 1, 1, 3, 1, 1], [1, 1, 3, 1, 4, 1],
    [1, 1, 4, 1, 3, 1], [3, 1, 1, 1, 4, 1], [4, 1, 1, 1, 3, 1], [2, 1, 1, 4, 1, 2],
    [2, 1, 1, 2, 1, 4], [2, 1, 1, 2, 3, 2],
];

const CODE128_START_B: usize = 104;
const CODE128_STOP_PATTERN: [u8; 7] = [2, 3, 3, 1, 1, 1, 2];

/// Transliterates and sanitizes an arbitrary UTF-8 document identifier to printable ASCII
/// (`0x20..=0x7E`) suitable for ISO/IEC 15417 Code 128B barcodes while callers keep the full
/// original UTF-8/WinAnsi identifier in visible header text.
fn sanitize_code128b_ascii(input: &str) -> String {
    if input.trim().is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{0020}'..='\u{007E}' => out.push(ch),
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => out.push('A'),
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'Æ' => out.push_str("AE"),
            'æ' => out.push_str("ae"),
            'Ç' | 'Č' | 'Ć' => out.push('C'),
            'ç' | 'č' | 'ć' => out.push('c'),
            'È' | 'É' | 'Ê' | 'Ë' => out.push('E'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'Ì' | 'Í' | 'Î' | 'Ï' => out.push('I'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'Ñ' | 'Ń' => out.push('N'),
            'ñ' | 'ń' => out.push('n'),
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => out.push('O'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'Œ' => out.push_str("OE"),
            'œ' => out.push_str("oe"),
            'Ù' | 'Ú' | 'Û' | 'Ü' => out.push('U'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'Ý' | 'Ÿ' => out.push('Y'),
            'ý' | 'ÿ' => out.push('y'),
            'ß' => out.push_str("SS"),
            'Š' | 'Ś' => out.push('S'),
            'š' | 'ś' => out.push('s'),
            'Ž' | 'Ź' | 'Ż' => out.push('Z'),
            'ž' | 'ź' | 'ż' => out.push('z'),
            'Ł' => out.push('L'),
            'ł' => out.push('l'),
            'Đ' | 'Ð' => out.push('D'),
            'đ' | 'ð' => out.push('d'),
            'Ř' => out.push('R'),
            'ř' => out.push('r'),
            'Þ' => out.push_str("TH"),
            'þ' => out.push_str("th"),
            '–' | '—' | '‐' | '‑' => out.push('-'),
            '‘' | '’' => out.push('\''),
            '“' | '”' => out.push('"'),
            '€' => out.push_str("EUR"),
            '£' => out.push_str("GBP"),
            '¥' => out.push_str("JPY"),
            '\u{00A0}' | '\t' | '\n' | '\r' => out.push(' '),
            _ => {}
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        // Pure non-Latin identifier: emit a deterministic ASCII hash token so Code128B succeeds.
        let mut h: u32 = 0x811c_9dc5;
        for b in input.as_bytes() {
            h ^= u32::from(*b);
            h = h.wrapping_mul(0x0100_0193);
        }
        format!("DOC-{h:08X}")
    } else {
        trimmed
    }
}

/// Encodes printable ASCII (`0x20..=0x7E`) into alternating Code 128B `[bar, space, ...]` module runs,
/// including Start Code B, weighted modulo-103 checksum, and Stop pattern with termination bar.
pub fn encode_code128b(data: &str) -> PdfResult<Vec<u8>> {
    if data.is_empty() {
        return Err(PdfError::Barcode(
            "Code128B input string must not be empty".into(),
        ));
    }
    let mut values = Vec::with_capacity(data.len() + 2);
    values.push(CODE128_START_B);

    let mut checksum: usize = CODE128_START_B;
    for (idx, ch) in data.chars().enumerate() {
        let code = ch as u32;
        if !(32..=126).contains(&code) {
            return Err(PdfError::Barcode(format!(
                "Code128B supports printable ASCII 32..=126, found '{ch}' (U+{code:04X})"
            )));
        }
        let val = (code - 32) as usize;
        values.push(val);
        checksum += (idx + 1) * val;
    }
    values.push(checksum % 103);

    let mut runs = Vec::with_capacity(values.len() * 6 + 7);
    for v in values {
        runs.extend_from_slice(&CODE128_PATTERNS[v]);
    }
    runs.extend_from_slice(&CODE128_STOP_PATTERN);
    Ok(runs)
}

// ============================================================================
// Typography, WinAnsi Encoding & Word Wrapping
// ============================================================================

/// Computes the rendered width of `text` in PDF points for the given embedded TrueType font & size.
pub fn measure_text_width(text: &str, font: Font, size: f64) -> f64 {
    let bytes = to_winansi_bytes(text);
    let units: u32 = bytes
        .into_iter()
        .map(|b| u32::from(crate::ttf::winansi_char_width_1000(font, b)))
        .sum();
    (units as f64 / 1000.0) * size
}

/// Word-wraps `text` cleanly into lines fitting inside `max_width` points.
pub fn wrap_text(text: &str, font: Font, size: f64, max_width: f64) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let mut result = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            result.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            if current.is_empty() {
                if measure_text_width(word, font, size) <= max_width {
                    current.push_str(word);
                } else {
                    // Hard-break an oversized token (e.g. long SHA or part code).
                    let parts = break_long_token(word, font, size, max_width);
                    if let Some((last, head)) = parts.split_last() {
                        for h in head {
                            result.push(h.clone());
                        }
                        current = last.clone();
                    }
                }
            } else {
                let candidate = format!("{current} {word}");
                if measure_text_width(&candidate, font, size) <= max_width {
                    current = candidate;
                } else {
                    result.push(current);
                    if measure_text_width(word, font, size) <= max_width {
                        current = word.to_string();
                    } else {
                        let parts = break_long_token(word, font, size, max_width);
                        if let Some((last, head)) = parts.split_last() {
                            for h in head {
                                result.push(h.clone());
                            }
                            current = last.clone();
                        } else {
                            current = String::new();
                        }
                    }
                }
            }
        }
        if !current.is_empty() {
            result.push(current);
        }
    }
    if result.is_empty() {
        result.push(String::new());
    }
    result
}

fn break_long_token(token: &str, font: Font, size: f64, max_width: f64) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for ch in token.chars() {
        let mut test = cur.clone();
        test.push(ch);
        if !cur.is_empty() && measure_text_width(&test, font, size) > max_width {
            chunks.push(cur);
            cur = String::new();
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

pub(crate) fn truncate_to_width(text: &str, font: Font, size: f64, max_width: f64) -> String {
    if measure_text_width(text, font, size) <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut test = out.clone();
        test.push(ch);
        test.push_str("...");
        if measure_text_width(&test, font, size) > max_width {
            break;
        }
        out.push(ch);
    }
    out.push_str("...");
    out
}

/// Converts UTF-8 text to Windows-1252 (`WinAnsiEncoding`) bytes (100% symmetric with [`decode_winansi_byte`]).
fn to_winansi_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\u{0020}'..='\u{007E}' => out.push(ch as u8),
            '€' => out.push(0x80),
            '‚' => out.push(0x82),
            'ƒ' => out.push(0x83),
            '„' => out.push(0x84),
            '…' => out.push(0x85),
            '†' => out.push(0x86),
            '‡' => out.push(0x87),
            'ˆ' => out.push(0x88),
            '‰' => out.push(0x89),
            'Š' => out.push(0x8A),
            '‹' => out.push(0x8B),
            'Œ' => out.push(0x8C),
            'Ž' => out.push(0x8E),
            '‘' => out.push(0x91),
            '’' => out.push(0x92),
            '“' => out.push(0x93),
            '”' => out.push(0x94),
            '•' => out.push(0x95),
            '–' => out.push(0x96),
            '—' => out.push(0x97),
            '˜' => out.push(0x98),
            '™' => out.push(0x99),
            'š' => out.push(0x9A),
            '›' => out.push(0x9B),
            'œ' => out.push(0x9C),
            'ž' => out.push(0x9E),
            'Ÿ' => out.push(0x9F),
            '\u{00A0}'..='\u{00FF}' => out.push(ch as u8),
            '≥' => out.extend_from_slice(b">="),
            '≤' => out.extend_from_slice(b"<="),
            '→' => out.extend_from_slice(b"->"),
            '✓' | '✔' => out.push(b'+'),
            '✗' | '✘' => out.push(b'X'),
            '\t' | '\n' | '\r' => out.push(b' '),
            _ => out.push(b'?'),
        }
    }
    out
}

/// Strips XML 1.0 illegal control chars/noncharacters consistently with [`xml_escape`] so `/Info`
/// strings match XMP metadata verbatim per ISO 19005-3 §6.6.2.3.1.
fn sanitize_metadata_text(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !matches!(
                c as u32,
                0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0xFFFE | 0xFFFF
            )
        })
        .collect()
}

/// Encodes a PDF text string token (for `/Info` and `/Filespec /Desc`): uses UTF-16BE hex with
/// BOM (`<FEFF...>`) whenever non-ASCII characters appear per ISO 32000-1 §7.9.2.2 and ISO 19005-3
/// §6.6.2.3.1, and escaped ASCII literal `(...)` for pure printable ASCII.
pub(crate) fn encode_pdf_text_token(s: &str) -> String {
    let clean = sanitize_metadata_text(s);
    if clean.is_ascii() {
        format!("({})", encode_pdf_string(&clean))
    } else {
        encode_pdf_utf16be_hex(&clean)
    }
}

/// Encodes UTF-8 text as an escaped PDF literal string interior (without outer `(` and `)`).
fn encode_pdf_string(s: &str) -> String {
    let bytes = to_winansi_bytes(s);
    let mut out = String::with_capacity(bytes.len() + 8);
    for b in bytes {
        match b {
            b'(' => out.push_str("\\("),
            b')' => out.push_str("\\)"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7E => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{b:03o}");
            }
        }
    }
    out
}

/// Encodes UTF-8 text as a PDF UTF-16BE hex string with BOM (`<FEFF...>`) per PDF 1.7 §7.9.2.2.
fn encode_pdf_utf16be_hex(s: &str) -> String {
    let mut out = String::with_capacity(6 + s.len() * 4);
    out.push_str("<FEFF");
    for u in s.encode_utf16() {
        let _ = write!(out, "{u:04X}");
    }
    out.push('>');
    out
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn code128_table_satisfies_iso_15417_invariants() {
        let mut seen = BTreeSet::new();
        for (idx, pat) in CODE128_PATTERNS.iter().enumerate() {
            let sum: u8 = pat.iter().sum();
            assert_eq!(sum, 11, "pattern {idx} must sum to 11 modules");
            let bar_sum = pat[0] + pat[2] + pat[4];
            let space_sum = pat[1] + pat[3] + pat[5];
            assert_eq!(bar_sum % 2, 0, "pattern {idx} bars must have even parity");
            assert_eq!(space_sum % 2, 1, "pattern {idx} spaces must have odd parity");
            assert!(seen.insert(*pat), "duplicate Code128 pattern at index {idx}");
        }
        let stop_sum: u8 = CODE128_STOP_PATTERN.iter().sum();
        assert_eq!(stop_sum, 13);
    }

    #[test]
    fn code128b_encodes_po_id_with_exact_module_count() {
        let runs = encode_code128b("PO-2026-0001").unwrap();
        // Start B (1) + 12 chars + checksum (1) = 14 symbols * 6 runs + 7 stop runs = 91 runs
        assert_eq!(runs.len(), 14 * 6 + 7);
        let modules: u32 = runs.iter().map(|&r| u32::from(r)).sum();
        assert_eq!(modules, 14 * 11 + 13);
    }

    #[test]
    fn winansi_encode_and_decode_tables_are_100_percent_symmetric() {
        for b in 0x20u8..=0xFFu8 {
            if matches!(b, 0x7F | 0x81 | 0x8D | 0x8F | 0x90 | 0x9D) {
                continue;
            }
            let ch = decode_winansi_byte(b);
            let encoded = to_winansi_bytes(&ch.to_string());
            assert_eq!(
                encoded,
                vec![b],
                "WinAnsi round-trip mismatch for byte 0x{b:02X} ('{ch}')"
            );
        }
        // Spot-check all 18 newly mapped Windows-1252 characters (French Œ/œ/Ÿ, Š/š, Ž/ž, ™, ‰, etc.).
        let sample = "‚ƒ„†‡ˆ‰Š‹ŒŽ˜™š›œžŸ";
        let bytes = to_winansi_bytes(sample);
        assert_eq!(
            bytes,
            vec![
                0x82, 0x83, 0x84, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x98, 0x99,
                0x9A, 0x9B, 0x9C, 0x9E, 0x9F
            ]
        );
        let round_trip: String = bytes.into_iter().map(decode_winansi_byte).collect();
        assert_eq!(round_trip, sample);
    }
}
