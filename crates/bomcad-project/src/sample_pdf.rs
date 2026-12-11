//! Minimal, zero-dependency PDF 1.4 vector generator for sample shop guides and engineering drawings.

use std::fmt::Write as _;

/// Escapes a string for a PDF literal string `(...)`.
fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        let ascii = match ch {
            '—' | '–' => '-',
            '×' => 'x',
            '°' => 'd',
            '±' => '+',
            '·' => '-',
            'Ø' | '⌀' => 'D',
            '’' | '‘' => '\'',
            '“' | '”' => '"',
            c if c.is_ascii() && (c as u32) >= 0x20 && (c as u32) <= 0x7E => c,
            _ => ' ',
        };
        match ascii {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c => out.push(c),
        }
    }
    out
}

/// Simple vector drawing canvas for a single PDF page (points, origin bottom-left).
struct PdfPage {
    width: f64,
    height: f64,
    ops: String,
}

impl PdfPage {
    fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            ops: String::with_capacity(4096),
        }
    }

    fn set_fill_rgb(&mut self, r: f64, g: f64, b: f64) {
        let _ = writeln!(self.ops, "{r:.3} {g:.3} {b:.3} rg");
    }

    fn set_stroke_rgb(&mut self, r: f64, g: f64, b: f64) {
        let _ = writeln!(self.ops, "{r:.3} {g:.3} {b:.3} RG");
    }

    fn set_line_width(&mut self, w: f64) {
        let _ = writeln!(self.ops, "{w:.2} w");
    }

    fn set_dash(&mut self, on: f64, off: f64) {
        let _ = writeln!(self.ops, "[{on:.2} {off:.2}] 0 d");
    }

    fn clear_dash(&mut self) {
        let _ = writeln!(self.ops, "[] 0 d");
    }

    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let _ = writeln!(self.ops, "{x:.2} {y:.2} {w:.2} {h:.2} re f");
    }

    fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let _ = writeln!(self.ops, "{x:.2} {y:.2} {w:.2} {h:.2} re S");
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) {
        let _ = writeln!(self.ops, "{x1:.2} {y1:.2} m {x2:.2} {y2:.2} l S");
    }

    /// Approximate circle with 4 cubic Bezier segments.
    fn circle(&mut self, cx: f64, cy: f64, r: f64, fill: bool) {
        let k = r * 0.552_284_75;
        let _ = writeln!(self.ops, "{:.2} {:.2} m", cx + r, cy);
        let _ = writeln!(
            self.ops,
            "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
            cx + r,
            cy + k,
            cx + k,
            cy + r,
            cx,
            cy + r
        );
        let _ = writeln!(
            self.ops,
            "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
            cx - k,
            cy + r,
            cx - r,
            cy + k,
            cx - r,
            cy
        );
        let _ = writeln!(
            self.ops,
            "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
            cx - r,
            cy - k,
            cx - k,
            cy - r,
            cx,
            cy - r
        );
        let _ = writeln!(
            self.ops,
            "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c",
            cx + k,
            cy - r,
            cx + r,
            cy - k,
            cx + r,
            cy
        );
        let _ = writeln!(self.ops, "{}", if fill { "f" } else { "S" });
    }

    fn text(&mut self, font: &str, size: f64, x: f64, y: f64, text: &str) {
        let escaped = pdf_escape(text);
        let _ = writeln!(
            self.ops,
            "BT /{font} {size:.1} Tf 1 0 0 1 {x:.2} {y:.2} Tm ({escaped}) Tj ET"
        );
    }

    fn header_bar(&mut self, doc_code: &str, title: &str, page_num: u32, total_pages: u32) {
        let w = self.width;
        let h = self.height;
        self.set_fill_rgb(0.11, 0.14, 0.19);
        self.fill_rect(0.0, h - 54.0, w, 54.0);
        self.set_fill_rgb(0.95, 0.45, 0.16);
        self.fill_rect(0.0, h - 57.0, w, 3.0);

        self.set_fill_rgb(1.0, 1.0, 1.0);
        self.text("F2", 14.0, 40.0, h - 26.0, title);
        self.set_fill_rgb(0.75, 0.80, 0.86);
        self.text(
            "F3",
            9.0,
            40.0,
            h - 42.0,
            &format!("{doc_code}   |   BOMCAD SAMPLE PRODUCT   |   REV A"),
        );
        self.text(
            "F3",
            9.0,
            w - 115.0,
            h - 32.0,
            &format!("PAGE {page_num} OF {total_pages}"),
        );

        // Footer rule
        self.set_stroke_rgb(0.82, 0.84, 0.88);
        self.set_line_width(0.6);
        self.line(40.0, 36.0, w - 40.0, 36.0);
        self.set_fill_rgb(0.42, 0.46, 0.52);
        self.text(
            "F1",
            8.0,
            40.0,
            22.0,
            "Bench Valve Module (BVM-0001) - Controlled Shop Document - Dimensions in mm unless noted",
        );
    }
}

/// Assembles a valid PDF 1.4 binary document from a list of vector pages.
fn build_pdf(pages: &[PdfPage]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::with_capacity(16384);
    let mut offsets: Vec<usize> = Vec::new();

    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // Object layout:
    // 1: Catalog
    // 2: Pages
    // 3: Font F1 (Helvetica)
    // 4: Font F2 (Helvetica-Bold)
    // 5: Font F3 (Courier)
    // For each page i in 0..N:
    //   6 + 2*i: Page object
    //   7 + 2*i: Content stream object
    let total_objs = 5 + pages.len() * 2;
    offsets.resize(total_objs + 1, 0);

    // 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = buf.len();
    let mut kids = String::new();
    for i in 0..pages.len() {
        let page_id = 6 + 2 * i;
        let _ = write!(kids, "{page_id} 0 R ");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {} >>\nendobj\n",
        pages.len()
    );
    buf.extend_from_slice(pages_obj.as_bytes());

    // 3..5: Standard Type1 Fonts
    offsets[3] = buf.len();
    buf.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    );
    offsets[4] = buf.len();
    buf.extend_from_slice(
        b"4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n",
    );
    offsets[5] = buf.len();
    buf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>\nendobj\n",
    );

    for (i, page) in pages.iter().enumerate() {
        let page_id = 6 + 2 * i;
        let stream_id = 7 + 2 * i;

        offsets[page_id] = buf.len();
        let page_str = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> >> /Contents {stream_id} 0 R >>\nendobj\n",
            page.width, page.height
        );
        buf.extend_from_slice(page_str.as_bytes());

        offsets[stream_id] = buf.len();
        let stream_bytes = page.ops.as_bytes();
        let header = format!(
            "{stream_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream_bytes.len()
        );
        buf.extend_from_slice(header.as_bytes());
        buf.extend_from_slice(stream_bytes);
        if !stream_bytes.ends_with(b"\n") {
            buf.push(b'\n');
        }
        buf.extend_from_slice(b"endstream\nendobj\n");
    }

    let xref_offset = buf.len();
    let xref_head = format!("xref\n0 {}\n", total_objs + 1);
    buf.extend_from_slice(xref_head.as_bytes());
    buf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        let line = format!("{offset:010} 00000 n \n");
        buf.extend_from_slice(line.as_bytes());
    }

    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        total_objs + 1
    );
    buf.extend_from_slice(trailer.as_bytes());
    buf
}

/// Generates the 4-page *Bench Valve Module — Assembly & Bench Guide* PDF.
pub fn generate_assembly_guide_pdf() -> Vec<u8> {
    let w = 612.0; // US Letter portrait
    let h = 792.0;
    let total = 4;

    // --- Page 1: Cover, Overview & BOM Summary ---
    let mut p1 = PdfPage::new(w, h);
    p1.header_bar(
        "DOC-BVM-001",
        "Bench Valve Module - Assembly & Bench Guide",
        1,
        total,
    );

    // Title Banner Box
    p1.set_fill_rgb(0.96, 0.97, 0.98);
    p1.fill_rect(40.0, 620.0, w - 80.0, 96.0);
    p1.set_stroke_rgb(0.80, 0.84, 0.89);
    p1.set_line_width(1.0);
    p1.stroke_rect(40.0, 620.0, w - 80.0, 96.0);

    p1.set_fill_rgb(0.11, 0.14, 0.19);
    p1.text("F2", 20.0, 56.0, 686.0, "BENCH VALVE MODULE (BVM-0001)");
    p1.set_fill_rgb(0.32, 0.37, 0.44);
    p1.text(
        "F1",
        11.0,
        56.0,
        664.0,
        "2-channel pneumatic & fluid bench controller with machined 6061 manifold, PET-GF enclosure,",
    );
    p1.text(
        "F1",
        11.0,
        56.0,
        649.0,
        "24V solenoid stage, integrated pressure transducer, and STM32/ESP32 valve driver PCBA.",
    );
    p1.set_fill_rgb(0.85, 0.36, 0.10);
    p1.text(
        "F3",
        9.5,
        56.0,
        631.0,
        "TARGET BUILD TIME: 48 min   |   UNIT BOM: $184.40   |   PROOF PRESSURE: 120 PSI",
    );

    // BOM Table Header
    p1.set_fill_rgb(0.11, 0.14, 0.19);
    p1.text("F2", 12.0, 40.0, 592.0, "1. Bill of Materials & Kit Checklist");
    p1.set_fill_rgb(0.16, 0.20, 0.26);
    p1.fill_rect(40.0, 564.0, w - 80.0, 20.0);
    p1.set_fill_rgb(1.0, 1.0, 1.0);
    p1.text("F2", 8.5, 48.0, 571.0, "PART ID");
    p1.text("F2", 8.5, 118.0, 571.0, "DESCRIPTION");
    p1.text("F2", 8.5, 365.0, 571.0, "PROCESS");
    p1.text("F2", 8.5, 465.0, 571.0, "QTY");
    p1.text("F2", 8.5, 515.0, 571.0, "COST");

    let bom_rows = [
        ("BVM-0002", "Manifold Block, 6061-T6 Anodized", "CNC 3-Axis", "1", "$54.00"),
        ("BVM-0003", "Sliding Valve Spool, 316L SS", "Swiss Lathe", "1", "$24.50"),
        ("BVM-0004", "Primary FKM O-Ring Dash-012 (75A)", "Off-the-Shelf", "4", "$3.20"),
        ("BVM-0005", "Mounting Bracket, PET-GF15", "FDM Plate 1", "1", "$4.60"),
        ("BVM-0006", "4-Pole Lever Connector Block", "Off-the-Shelf", "1", "$6.80"),
        ("BVM-0007", "Valve Controller PCBA Rev B", "JLCPCB SMT", "1", "$34.50"),
        ("BVM-0008", "Sensor Cap, PET-GF15 Matte White", "FDM Printed", "1", "$3.90"),
        ("BVM-0009", "Base Vibration Gasket, TPU 90A", "FDM Plate 2", "1", "$2.40"),
        ("BVM-0010", "M4x16 Socket Head Cap Screw, 304 SS", "Off-the-Shelf", "4", "$1.60"),
        ("BVM-0011", "1/4 in Push-to-Connect Bulkhead", "Off-the-Shelf", "2", "$12.40"),
        ("BVM-0012", "Pressure Transducer 0-150 PSI", "Off-the-Shelf", "1", "$22.00"),
        ("BVM-0013", "24 V DC Power & Signal Harness", "Off-the-Shelf", "1", "$14.50"),
    ];
    let mut y = 548.0;
    for (idx, (id, desc, proc, qty, cost)) in bom_rows.iter().enumerate() {
        if idx % 2 == 1 {
            p1.set_fill_rgb(0.96, 0.97, 0.98);
            p1.fill_rect(40.0, y - 4.0, w - 80.0, 18.0);
        }
        p1.set_fill_rgb(0.14, 0.17, 0.22);
        p1.text("F3", 8.5, 48.0, y, id);
        p1.text("F1", 8.5, 118.0, y, desc);
        p1.text("F1", 8.5, 365.0, y, proc);
        p1.text("F3", 8.5, 470.0, y, qty);
        p1.text("F3", 8.5, 515.0, y, cost);
        y -= 18.0;
    }

    // Torque & Tooling Summary Box
    p1.set_stroke_rgb(0.20, 0.25, 0.32);
    p1.set_line_width(0.8);
    p1.stroke_rect(40.0, 120.0, w - 80.0, 175.0);
    p1.set_fill_rgb(0.11, 0.14, 0.19);
    p1.text("F2", 11.0, 52.0, 275.0, "2. Required Tools & Torque Schedule");
    let specs = [
        "- 3.0 mm hex driver calibrated to 2.2 N-m (M4x16 manifold clamp screws, cross pattern)",
        "- 14 mm open-end wrench for 1/8 NPT pressure transducer (2.5 wraps PTFE tape, 9.0 N-m)",
        "- Silicone O-ring grease (NSF H1 food-grade Molykote 111) for BVM-0004 FKM seals",
        "- Spool bore inspection gauge (BVM-0014 alignment jig) - verify smooth 0.22 mm clearance",
        "- Regulated 0-120 PSI shop air or N2 test rig + soapy-water leak detection solution",
        "- 24 V DC bench power supply with 1.5 A current limit and USB-C serial console",
    ];
    let mut sy = 252.0;
    p1.set_fill_rgb(0.22, 0.26, 0.32);
    for line in specs {
        p1.text("F1", 9.5, 54.0, sy, line);
        sy -= 20.0;
    }

    // --- Page 2: Mechanical Subassembly ---
    let mut p2 = PdfPage::new(w, h);
    p2.header_bar(
        "DOC-BVM-001",
        "Bench Valve Module - Assembly & Bench Guide",
        2,
        total,
    );
    p2.set_fill_rgb(0.11, 0.14, 0.19);
    p2.text(
        "F2",
        13.0,
        40.0,
        705.0,
        "3. Mechanical Assembly - Manifold, Spool & Enclosure Base",
    );

    // Schematic block diagram of manifold & spool stack
    p2.set_fill_rgb(0.97, 0.98, 0.99);
    p2.fill_rect(40.0, 495.0, w - 80.0, 195.0);
    p2.set_stroke_rgb(0.75, 0.79, 0.85);
    p2.set_line_width(1.0);
    p2.stroke_rect(40.0, 495.0, w - 80.0, 195.0);

    // Draw manifold rectangle + bore + spool
    p2.set_stroke_rgb(0.15, 0.22, 0.32);
    p2.set_line_width(1.4);
    p2.stroke_rect(120.0, 540.0, 220.0, 100.0);
    p2.set_dash(4.0, 3.0);
    p2.set_stroke_rgb(0.40, 0.48, 0.58);
    p2.line(95.0, 590.0, 380.0, 590.0);
    p2.clear_dash();
    p2.set_fill_rgb(0.85, 0.36, 0.10);
    p2.fill_rect(145.0, 578.0, 195.0, 24.0);
    p2.set_stroke_rgb(0.11, 0.14, 0.19);
    p2.stroke_rect(145.0, 578.0, 195.0, 24.0);
    // O-ring circles
    for &ox in &[168.0, 212.0, 268.0, 312.0] {
        p2.set_fill_rgb(0.15, 0.15, 0.18);
        p2.circle(ox, 578.0, 3.5, true);
        p2.circle(ox, 602.0, 3.5, true);
    }
    p2.set_fill_rgb(0.11, 0.14, 0.19);
    p2.text("F2", 9.0, 130.0, 648.0, "BVM-0002 MANIFOLD (6061-T6)");
    p2.text("F3", 8.5, 365.0, 606.0, "BVM-0003 SPOOL");
    p2.text("F3", 8.5, 365.0, 592.0, "0.22 mm RADIAL");
    p2.text("F3", 8.5, 365.0, 578.0, "SLIDING FIT");
    p2.text("F1", 8.5, 130.0, 520.0, "4x BVM-0004 FKM O-Rings lubricated with NSF H1 grease");

    let steps_p2 = [
        (
            "Step 3.1 - Inspect & Clean Manifold Bore (4 min)",
            "Flush BVM-0002 internal galleries with isopropyl alcohol and blow dry with filtered air. Verify zero burrs at cross-drilled port intersections using bore light.",
        ),
        (
            "Step 3.2 - Install O-Rings on Valve Spool (3 min)",
            "Lightly coat four BVM-0010 Dash-012 FKM O-rings with Molykote 111. Seat evenly in spool grooves without twisting; inspect for nicks under magnification.",
        ),
        (
            "Step 3.3 - Seat Spool Using Alignment Jig (4 min)",
            "Slip BVM-0014 alignment sleeve over manifold entry chamfer. Slide BVM-0003 spool home with steady thumb pressure (max 15 N). Verify smooth stroke travel.",
        ),
        (
            "Step 3.4 - Mount Manifold & Bracket to Enclosure Base (7 min)",
            "Place BVM-0008 mounting bracket into PET-GF base housing BVM-0005. Drive four M4x16 SHCS (BVM-0012) in cross pattern to 2.2 N-m. Check flush seating.",
        ),
        (
            "Step 3.5 - Install Solenoid Cartridges & Bulkheads (6 min)",
            "Thread two BVM-0004 solenoid cartridges hand-tight plus 1/4 turn. Install both BVM-0011 1/4 in push-to-connect bulkheads into rear panel bosses.",
        ),
    ];
    let mut y2 = 465.0;
    for (heading, body) in steps_p2 {
        p2.set_fill_rgb(0.11, 0.14, 0.19);
        p2.text("F2", 10.5, 40.0, y2, heading);
        p2.set_fill_rgb(0.26, 0.30, 0.36);
        // Simple 2-line wrap at ~86 chars
        let split_at = body.len().min(86);
        let cut = body[..split_at].rfind(' ').unwrap_or(split_at);
        p2.text("F1", 9.2, 52.0, y2 - 15.0, &body[..cut]);
        if cut < body.len() {
            p2.text("F1", 9.2, 52.0, y2 - 28.0, body[cut..].trim_start());
        }
        y2 -= 66.0;
    }

    // --- Page 3: Electronics & Plumbing ---
    let mut p3 = PdfPage::new(w, h);
    p3.header_bar(
        "DOC-BVM-001",
        "Bench Valve Module - Assembly & Bench Guide",
        3,
        total,
    );
    p3.set_fill_rgb(0.11, 0.14, 0.19);
    p3.text(
        "F2",
        13.0,
        40.0,
        705.0,
        "4. Controller PCBA, Sensor Wiring & Closure",
    );

    let wiring_steps = [
        (
            "Step 4.1 - Mount Controller PCBA (BVM-0007) (5 min)",
            "Seat BVM-0007 onto four brass M3 standoffs inside BVM-0005. Confirm USB-C debug receptacle aligns with side slot within +/-0.3 mm before tightening screws.",
        ),
        (
            "Step 4.2 - Terminate Solenoid & Pressure Sensor Leads (7 min)",
            "Land Solenoid A on J2 (24V+ red, PWM- black), Solenoid B on J3, and BVM-0013 0-150 PSI transducer on J4 (5V/GND/SIG). Tug-test every ferrule.",
        ),
        (
            "Step 4.3 - Seat Panel Connector Retainer (BVM-0009) (3 min)",
            "Slide BVM-0009 PET-GF retainer into BVM-0008 bracket cutout (0.18 mm static clearance). Verify connector latch clicks positive with zero cable pinch.",
        ),
        (
            "Step 4.4 - Close Top Cap (BVM-0006) (4 min)",
            "Check 3.2 mm clearance between PCBA electrolytic capacitors and BVM-0006 stiffening ribs. Secure top cap with remaining two M4x16 SHCS to 1.8 N-m.",
        ),
    ];
    let mut y3 = 665.0;
    for (heading, body) in wiring_steps {
        p3.set_fill_rgb(0.11, 0.14, 0.19);
        p3.text("F2", 10.5, 40.0, y3, heading);
        p3.set_fill_rgb(0.26, 0.30, 0.36);
        let split_at = body.len().min(86);
        let cut = body[..split_at].rfind(' ').unwrap_or(split_at);
        p3.text("F1", 9.2, 52.0, y3 - 15.0, &body[..cut]);
        if cut < body.len() {
            p3.text("F1", 9.2, 52.0, y3 - 28.0, body[cut..].trim_start());
        }
        y3 -= 72.0;
    }

    // Pinout Table
    p3.set_fill_rgb(0.11, 0.14, 0.19);
    p3.text("F2", 11.0, 40.0, 355.0, "Controller Header Pinout (BVM-0007 Rev B)");
    p3.set_fill_rgb(0.16, 0.20, 0.26);
    p3.fill_rect(40.0, 328.0, w - 80.0, 20.0);
    p3.set_fill_rgb(1.0, 1.0, 1.0);
    p3.text("F2", 8.5, 48.0, 335.0, "REF");
    p3.text("F2", 8.5, 110.0, 335.0, "FUNCTION");
    p3.text("F2", 8.5, 290.0, 335.0, "SIGNAL / RATING");
    p3.text("F2", 8.5, 450.0, 335.0, "WIRE COLOR");

    let pins = [
        ("J1", "Main DC Power Input", "24 V DC, 1.5 A max (reverse-protected)", "Red / Black 18 AWG"),
        ("J2", "Solenoid Channel A", "24 V PWM low-side + flyback", "Orange / Black 20 AWG"),
        ("J3", "Solenoid Channel B", "24 V PWM low-side + flyback", "Yellow / Black 20 AWG"),
        ("J4", "Pressure Transducer", "5 V ref, GND, 0.5-4.5 V analog out", "Red / Blk / Grn 22 AWG"),
        ("J5", "Diagnostic UART / USB", "3.3 V TTL 115200 8N1 / USB-C", "Shielded 4-core"),
    ];
    let mut py = 310.0;
    for (refd, func, sig, col) in pins {
        p3.set_fill_rgb(0.15, 0.19, 0.24);
        p3.text("F3", 8.5, 48.0, py, refd);
        p3.text("F1", 8.5, 110.0, py, func);
        p3.text("F1", 8.5, 290.0, py, sig);
        p3.text("F1", 8.5, 450.0, py, col);
        py -= 20.0;
    }

    // --- Page 4: Bench Test & Sign-off ---
    let mut p4 = PdfPage::new(w, h);
    p4.header_bar(
        "DOC-BVM-001",
        "Bench Valve Module - Assembly & Bench Guide",
        4,
        total,
    );
    p4.set_fill_rgb(0.11, 0.14, 0.19);
    p4.text(
        "F2",
        13.0,
        40.0,
        705.0,
        "5. Proof Pressure, Actuation & Acceptance Checklist",
    );

    let checks = [
        ("[ ] 1. Continuity & Insulation", "Verify >10 MOhm between J1+ and anodized manifold ground."),
        ("[ ] 2. Idle Current Draw", "Apply 24.0 V DC; confirm quiescent current 42 +/- 8 mA."),
        ("[ ] 3. Zero-Pressure Offset", "Read J4 transducer in console: 0.500 +/- 0.015 V at 0 PSI."),
        ("[ ] 4. Proof Pressure Hold", "Pressurize inlet to 120 PSI for 10 min; drop must be <= 0.5 PSI."),
        ("[ ] 5. Solenoid Actuation", "Cycle Channels A & B 20x at 2 Hz; verify crisp spool shift."),
        ("[ ] 6. Serial Label & Log", "Record serial number and test pass in BOMCAD stock ledger."),
    ];
    let mut cy = 660.0;
    for (title, desc) in checks {
        p4.set_stroke_rgb(0.82, 0.85, 0.89);
        p4.set_line_width(0.7);
        p4.stroke_rect(40.0, cy - 28.0, w - 80.0, 44.0);
        p4.set_fill_rgb(0.11, 0.14, 0.19);
        p4.text("F2", 10.0, 52.0, cy, title);
        p4.set_fill_rgb(0.28, 0.33, 0.40);
        p4.text("F1", 9.0, 64.0, cy - 16.0, desc);
        cy -= 58.0;
    }

    // Sign-off box
    p4.set_fill_rgb(0.96, 0.97, 0.98);
    p4.fill_rect(40.0, 120.0, w - 80.0, 120.0);
    p4.set_stroke_rgb(0.20, 0.25, 0.32);
    p4.set_line_width(1.0);
    p4.stroke_rect(40.0, 120.0, w - 80.0, 120.0);
    p4.set_fill_rgb(0.11, 0.14, 0.19);
    p4.text("F2", 11.0, 54.0, 218.0, "FINAL ACCEPTANCE SIGN-OFF");
    p4.text("F3", 9.5, 54.0, 188.0, "UNIT SERIAL: BVM-2026-______      DATE: ____-__-__");
    p4.text("F3", 9.5, 54.0, 162.0, "BUILDER: ___________________      LEAK DROP (PSI): ______");
    p4.text("F3", 9.5, 54.0, 136.0, "RESULT:  [ ] PASS   [ ] REWORK    NOTES: ________________");

    build_pdf(&[p1, p2, p3, p4])
}

/// Generates the 1-page landscape ASME-style *Manifold Block BVM-0002 — Engineering Drawing* PDF.
pub fn generate_manifold_drawing_pdf() -> Vec<u8> {
    let w = 792.0; // US Letter landscape (11 x 8.5 in)
    let h = 612.0;
    let mut p = PdfPage::new(w, h);

    // Outer drawing border + zone marks
    p.set_stroke_rgb(0.10, 0.13, 0.18);
    p.set_line_width(1.6);
    p.stroke_rect(24.0, 24.0, w - 48.0, h - 48.0);
    p.set_line_width(0.6);
    p.stroke_rect(30.0, 30.0, w - 60.0, h - 60.0);

    // Zone ticks along top/bottom
    for i in 1..4 {
        let x = 30.0 + (w - 60.0) * (i as f64 / 4.0);
        p.line(x, 24.0, x, 30.0);
        p.line(x, h - 30.0, x, h - 24.0);
    }

    // --- TOP VIEW (Upper Left) ---
    let tx = 110.0;
    let ty = 370.0;
    let mw = 240.0; // 120 mm @ 2 pt/mm
    let md = 120.0; // 60 mm @ 2 pt/mm

    p.set_fill_rgb(0.10, 0.13, 0.18);
    p.text("F2", 9.0, tx, ty + md + 22.0, "TOP VIEW (SCALE 2:1)");
    p.set_line_width(1.3);
    p.stroke_rect(tx, ty, mw, md);

    // 4x M4 mounting holes + 2x Solenoid ports
    p.set_line_width(0.9);
    for &(hx, hy) in &[
        (tx + 20.0, ty + 20.0),
        (tx + mw - 20.0, ty + 20.0),
        (tx + 20.0, ty + md - 20.0),
        (tx + mw - 20.0, ty + md - 20.0),
    ] {
        p.circle(hx, hy, 4.5, false);
        p.circle(hx, hy, 8.0, false);
    }
    // Solenoid ports (centerline)
    p.circle(tx + 80.0, ty + md / 2.0, 14.0, false);
    p.circle(tx + 160.0, ty + md / 2.0, 14.0, false);
    // Centerlines
    p.set_dash(6.0, 3.0);
    p.set_stroke_rgb(0.35, 0.45, 0.58);
    p.set_line_width(0.6);
    p.line(tx - 14.0, ty + md / 2.0, tx + mw + 14.0, ty + md / 2.0);
    p.line(tx + 80.0, ty - 10.0, tx + 80.0, ty + md + 10.0);
    p.line(tx + 160.0, ty - 10.0, tx + 160.0, ty + md + 10.0);
    p.clear_dash();

    // Dimension lines: 120.00 +/- 0.10
    p.set_stroke_rgb(0.12, 0.36, 0.62);
    p.set_line_width(0.6);
    p.line(tx, ty + md + 4.0, tx, ty + md + 16.0);
    p.line(tx + mw, ty + md + 4.0, tx + mw, ty + md + 16.0);
    p.line(tx, ty + md + 11.0, tx + mw, ty + md + 11.0);
    p.set_fill_rgb(0.12, 0.36, 0.62);
    p.text("F3", 8.5, tx + mw / 2.0 - 38.0, ty + md + 14.0, "120.00 +/-0.10");

    // Dimension: 60.00
    p.line(tx - 16.0, ty, tx - 4.0, ty);
    p.line(tx - 16.0, ty + md, tx - 4.0, ty + md);
    p.line(tx - 11.0, ty, tx - 11.0, ty + md);
    p.text("F3", 8.5, tx - 52.0, ty + md / 2.0 - 3.0, "60.00");

    // --- FRONT VIEW (Lower Left) ---
    let fx = 110.0;
    let fy = 175.0;
    let mh = 90.0; // 45 mm @ 2 pt/mm
    p.set_fill_rgb(0.10, 0.13, 0.18);
    p.text("F2", 9.0, fx, fy + mh + 22.0, "FRONT VIEW (SECTION A-A)");
    p.set_stroke_rgb(0.10, 0.13, 0.18);
    p.set_line_width(1.3);
    p.stroke_rect(fx, fy, mw, mh);

    // Hidden / sectioned spool bore through center (D18.22 H7)
    p.set_dash(4.0, 3.0);
    p.set_stroke_rgb(0.25, 0.32, 0.42);
    p.set_line_width(0.9);
    p.line(fx, fy + mh / 2.0 - 18.2, fx + mw, fy + mh / 2.0 - 18.2);
    p.line(fx, fy + mh / 2.0 + 18.2, fx + mw, fy + mh / 2.0 + 18.2);
    p.clear_dash();

    // Dimension: 45.00
    p.set_stroke_rgb(0.12, 0.36, 0.62);
    p.set_line_width(0.6);
    p.line(fx - 16.0, fy, fx - 4.0, fy);
    p.line(fx - 16.0, fy + mh, fx - 4.0, fy + mh);
    p.line(fx - 11.0, fy, fx - 11.0, fy + mh);
    p.set_fill_rgb(0.12, 0.36, 0.62);
    p.text("F3", 8.5, fx - 52.0, fy + mh / 2.0 - 3.0, "45.00");

    // --- RIGHT SIDE VIEW (Middle Right) ---
    let rx = 430.0;
    let ry = 175.0;
    p.set_fill_rgb(0.10, 0.13, 0.18);
    p.text("F2", 9.0, rx, ry + mh + 22.0, "RIGHT END VIEW");
    p.set_stroke_rgb(0.10, 0.13, 0.18);
    p.set_line_width(1.3);
    p.stroke_rect(rx, ry, md, mh);
    // Spool bore concentric circle
    p.set_line_width(1.1);
    p.circle(rx + md / 2.0, ry + mh / 2.0, 18.2, false);
    p.set_line_width(0.6);
    p.circle(rx + md / 2.0, ry + mh / 2.0, 22.0, false);
    p.set_stroke_rgb(0.12, 0.36, 0.62);
    p.line(
        rx + md / 2.0 + 14.0,
        ry + mh / 2.0 + 14.0,
        rx + md + 20.0,
        ry + mh + 6.0,
    );
    p.set_fill_rgb(0.12, 0.36, 0.62);
    p.text("F3", 8.5, rx + md + 22.0, ry + mh + 4.0, "D18.22 +0.02/-0.00");
    p.text("F3", 8.0, rx + md + 22.0, ry + mh - 8.0, "HONE Ra 0.8 um");

    // --- GENERAL NOTES (Upper Right) ---
    p.set_fill_rgb(0.10, 0.13, 0.18);
    p.text("F2", 9.5, 430.0, 520.0, "GENERAL MANUFACTURING NOTES:");
    let notes = [
        "1. MATERIAL: 6061-T651 ALUMINUM BAR, AMS 4027.",
        "2. FINISH: TYPE III HARD ANODIZE, CLEAR OR MATTE BLACK.",
        "3. BREAK ALL SHARP EDGES 0.25 mm MAX; DEBURR ALL PORTS.",
        "4. SPOOL BORE D18.22 mm MATES WITH BVM-0003 (0.22 mm CLEARANCE).",
        "5. PROOF TEST ASSEMBLED MANIFOLD TO 120 PSI (8.3 BAR) ZERO LEAK.",
        "6. INTERPRET DRAWING PER ASME Y14.5-2018. UNITS: MILLIMETERS.",
    ];
    let mut ny = 502.0;
    p.set_fill_rgb(0.22, 0.26, 0.32);
    for note in notes {
        p.text("F3", 7.8, 430.0, ny, note);
        ny -= 14.0;
    }

    // --- TITLE BLOCK (Bottom Right) ---
    let tbx = 440.0;
    let tby = 30.0;
    let tbw = w - 30.0 - tbx;
    let tbh = 108.0;
    p.set_stroke_rgb(0.10, 0.13, 0.18);
    p.set_line_width(1.2);
    p.stroke_rect(tbx, tby, tbw, tbh);
    p.set_line_width(0.7);
    p.line(tbx, tby + 74.0, tbx + tbw, tby + 74.0);
    p.line(tbx, tby + 42.0, tbx + tbw, tby + 42.0);
    p.line(tbx + 165.0, tby, tbx + 165.0, tby + 74.0);
    p.line(tbx + 255.0, tby, tbx + 255.0, tby + 42.0);

    p.set_fill_rgb(0.10, 0.13, 0.18);
    p.text("F2", 12.0, tbx + 10.0, tby + 88.0, "MANIFOLD BLOCK - BVM-0002");
    p.text("F1", 7.5, tbx + 10.0, tby + 61.0, "ASSEMBLY: BENCH VALVE MODULE (BVM-0001)");
    p.text("F3", 8.0, tbx + 10.0, tby + 49.0, "MATL: 6061-T6 AL  |  MASS: 342 g");
    p.text("F1", 7.5, tbx + 172.0, tby + 61.0, "TOLERANCES (mm):");
    p.text("F3", 7.5, tbx + 172.0, tby + 49.0, ".X +/-0.2   .XX +/-0.05");

    p.text("F1", 7.5, tbx + 10.0, tby + 28.0, "DWG NO:");
    p.text("F2", 10.0, tbx + 10.0, tby + 12.0, "DWG-BVM-0002");
    p.text("F1", 7.5, tbx + 172.0, tby + 28.0, "REV:");
    p.text("F2", 10.0, tbx + 172.0, tby + 12.0, "A");
    p.text("F1", 7.5, tbx + 262.0, tby + 28.0, "SHEET:");
    p.text("F2", 10.0, tbx + 262.0, tby + 12.0, "1 OF 1");

    build_pdf(&[p])
}
