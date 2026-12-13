//! Pure-Rust TrueType (sfnt) table parser and PDF/A-3b font embedding engine.
//!
//! Parses `head`, `hhea`, `maxp`, `hmtx`, `cmap` (Format 4 and Format 12), `OS/2`, and `post`
//! tables directly from bundled SIL OFL 1.1 Liberation TrueType fonts without external font crates,
//! producing ISO 32000-1 §9.6.3 / ISO 19005-3 §6.2.11.4.1 compliant `/Subtype /TrueType` fonts
//! with `/FontDescriptor`, Flate-compressed `/FontFile2` (`/Length1`), exact `/FirstChar 32`
//! `/LastChar 255` `/Widths`, `/Encoding /WinAnsiEncoding`, and `/ToUnicode` CMap streams.

use std::io::Write;
use std::sync::OnceLock;

use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::pdf_writer::{decode_winansi_byte, Font};
use crate::{PdfError, PdfResult};

const LIBERATION_SANS_REGULAR_TTF: &[u8] = include_bytes!("../fonts/LiberationSans-Regular.ttf");
const LIBERATION_SANS_BOLD_TTF: &[u8] = include_bytes!("../fonts/LiberationSans-Bold.ttf");
const LIBERATION_MONO_REGULAR_TTF: &[u8] = include_bytes!("../fonts/LiberationMono-Regular.ttf");

/// Parsed TrueType metrics, WinAnsi width table, and cached Flate-compressed `/FontFile2` payload.
#[derive(Debug)]
pub(crate) struct EmbeddedTrueTypeFont {
    pub base_font: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub units_per_em: u16,
    pub bbox: [i32; 4],
    pub ascent: i32,
    pub descent: i32,
    pub cap_height: i32,
    pub italic_angle: f64,
    pub stem_v: i32,
    pub flags: u32,
    /// Advance widths in 1/1000 em units for WinAnsi codes `32..=255` (`index = code - 32`).
    pub winansi_widths: [u16; 224],
    pub raw_len: usize,
    pub flate_bytes: Vec<u8>,
}

/// Returns the cached parsed and pre-compressed embedded TrueType font for [`Font`].
pub(crate) fn embedded_font(font: Font) -> &'static EmbeddedTrueTypeFont {
    match font {
        Font::Helvetica => {
            static REGULAR: OnceLock<EmbeddedTrueTypeFont> = OnceLock::new();
            REGULAR.get_or_init(|| {
                parse_truetype_font("LiberationSans-Regular", LIBERATION_SANS_REGULAR_TTF)
                    .expect("bundled LiberationSans-Regular.ttf must be valid TrueType")
            })
        }
        Font::HelveticaBold => {
            static BOLD: OnceLock<EmbeddedTrueTypeFont> = OnceLock::new();
            BOLD.get_or_init(|| {
                parse_truetype_font("LiberationSans-Bold", LIBERATION_SANS_BOLD_TTF)
                    .expect("bundled LiberationSans-Bold.ttf must be valid TrueType")
            })
        }
        Font::Courier => {
            static MONO: OnceLock<EmbeddedTrueTypeFont> = OnceLock::new();
            MONO.get_or_init(|| {
                parse_truetype_font("LiberationMono-Regular", LIBERATION_MONO_REGULAR_TTF)
                    .expect("bundled LiberationMono-Regular.ttf must be valid TrueType")
            })
        }
    }
}

/// Returns the 1/1000-em advance width for a WinAnsi byte in `font`.
pub(crate) fn winansi_char_width_1000(font: Font, byte: u8) -> u16 {
    let f = embedded_font(font);
    if byte >= 32 {
        f.winansi_widths[(byte - 32) as usize]
    } else {
        f.winansi_widths[0]
    }
}

/// Builds a complete ISO 32000-1 §9.10.3 `/ToUnicode` CMap stream for `WinAnsiEncoding`
/// covering every defined byte in `0x20..=0xFF` (printable ASCII, all 27 Windows-1252
/// `0x80..=0x9F` characters, and Latin-1 supplement `0xA0..=0xFF`).
pub(crate) fn build_winansi_tounicode_cmap() -> Vec<u8> {
    let mut out = String::with_capacity(1200);
    out.push_str(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <20> <FF>\n\
         endcodespacerange\n\
         2 beginbfrange\n\
         <20> <7E> <0020>\n\
         <A0> <FF> <00A0>\n\
         endbfrange\n",
    );

    // All 27 defined Windows-1252 code points in 0x80..=0x9F (skipping undefined 81, 8D, 8F, 90, 9D).
    let mut bfchars = Vec::with_capacity(27);
    for b in 0x80u8..=0x9Fu8 {
        if is_undefined_winansi(b) {
            continue;
        }
        let u = decode_winansi_byte(b) as u32;
        bfchars.push(format!("<{b:02X}> <{u:04X}>\n"));
    }
    out.push_str(&format!("{} beginbfchar\n", bfchars.len()));
    for line in bfchars {
        out.push_str(&line);
    }
    out.push_str(
        "endbfchar\n\
         endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    out.into_bytes()
}

fn is_undefined_winansi(b: u8) -> bool {
    matches!(b, 0x81 | 0x8D | 0x8F | 0x90 | 0x9D)
}

#[derive(Debug)]
enum CmapSubtable<'a> {
    Format4 {
        data: &'a [u8],
        seg_count: usize,
        end_code_off: usize,
        start_code_off: usize,
        id_delta_off: usize,
        id_range_off: usize,
    },
    Format12 {
        data: &'a [u8],
        num_groups: usize,
    },
}

impl<'a> CmapSubtable<'a> {
    fn glyph_id(&self, codepoint: u32) -> u16 {
        match *self {
            Self::Format4 {
                data,
                seg_count,
                end_code_off,
                start_code_off,
                id_delta_off,
                id_range_off,
            } => {
                if codepoint > 0xFFFF {
                    return 0;
                }
                let cp = codepoint as u16;
                // Binary search segments sorted by endCode.
                let mut lo = 0usize;
                let mut hi = seg_count;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let end_code = read_u16(data, end_code_off + mid * 2).unwrap_or(0xFFFF);
                    if end_code < cp {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo >= seg_count {
                    return 0;
                }
                let start_code = read_u16(data, start_code_off + lo * 2).unwrap_or(0xFFFF);
                let end_code = read_u16(data, end_code_off + lo * 2).unwrap_or(0);
                if cp < start_code || cp > end_code {
                    return 0;
                }
                let id_delta = read_i16(data, id_delta_off + lo * 2).unwrap_or(0);
                let range_entry_off = id_range_off + lo * 2;
                let id_range_offset = read_u16(data, range_entry_off).unwrap_or(0);
                if id_range_offset == 0 {
                    cp.wrapping_add(id_delta as u16)
                } else {
                    let glyph_off = range_entry_off
                        .saturating_add(usize::from(id_range_offset))
                        .saturating_add(usize::from(cp - start_code) * 2);
                    let raw_gid = read_u16(data, glyph_off).unwrap_or(0);
                    if raw_gid == 0 {
                        0
                    } else {
                        raw_gid.wrapping_add(id_delta as u16)
                    }
                }
            }
            Self::Format12 { data, num_groups } => {
                let mut lo = 0usize;
                let mut hi = num_groups;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let off = 16 + mid * 12;
                    let end_cc = read_u32(data, off + 4).unwrap_or(0);
                    if end_cc < codepoint {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo >= num_groups {
                    return 0;
                }
                let off = 16 + lo * 12;
                let start_cc = read_u32(data, off).unwrap_or(u32::MAX);
                let end_cc = read_u32(data, off + 4).unwrap_or(0);
                let start_gid = read_u32(data, off + 8).unwrap_or(0);
                if codepoint < start_cc || codepoint > end_cc {
                    return 0;
                }
                let gid = start_gid.saturating_add(codepoint - start_cc);
                u16::try_from(gid).unwrap_or(0)
            }
        }
    }
}

/// Parses a TrueType (`.ttf`) font binary in pure Rust (`head`, `hhea`, `maxp`, `hmtx`, `cmap`
/// format 4 / 12, `OS/2`, `post`) and prepares its Flate-compressed `/FontFile2` stream.
pub(crate) fn parse_truetype_font(
    base_font: &'static str,
    ttf: &[u8],
) -> PdfResult<EmbeddedTrueTypeFont> {
    if ttf.len() < 12 {
        return Err(PdfError::Parse(format!(
            "TrueType font '{base_font}' truncated header"
        )));
    }
    let sfnt_version = read_u32(ttf, 0).ok_or_else(|| PdfError::Parse("missing sfnt version".into()))?;
    if sfnt_version != 0x0001_0000 && &ttf[0..4] != b"true" {
        return Err(PdfError::Parse(format!(
            "TrueType font '{base_font}' unsupported sfnt version 0x{sfnt_version:08X}"
        )));
    }
    let num_tables = usize::from(
        read_u16(ttf, 4).ok_or_else(|| PdfError::Parse("missing sfnt numTables".into()))?,
    );
    if 12 + num_tables * 16 > ttf.len() {
        return Err(PdfError::Parse(format!(
            "TrueType font '{base_font}' table directory truncated"
        )));
    }

    let find_table = |tag: &[u8; 4]| -> Option<&[u8]> {
        for i in 0..num_tables {
            let rec = 12 + i * 16;
            if &ttf[rec..rec + 4] == tag {
                let off = read_u32(ttf, rec + 8)? as usize;
                let len = read_u32(ttf, rec + 12)? as usize;
                let end = off.checked_add(len)?;
                if end <= ttf.len() {
                    return Some(&ttf[off..end]);
                }
            }
        }
        None
    };

    // 1. `head` table (unitsPerEm, FontBBox, macStyle).
    let head = find_table(b"head")
        .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' missing 'head' table")))?;
    if head.len() < 54 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' truncated 'head' table"
        )));
    }
    let units_per_em = read_u16(head, 18).unwrap_or(0);
    if units_per_em == 0 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' has zero unitsPerEm"
        )));
    }
    let x_min = read_i16(head, 36).unwrap_or(0);
    let y_min = read_i16(head, 38).unwrap_or(0);
    let x_max = read_i16(head, 40).unwrap_or(0);
    let y_max = read_i16(head, 42).unwrap_or(0);
    let mac_style = read_u16(head, 44).unwrap_or(0);

    // 2. `hhea` table (ascender, descender, numberOfHMetrics).
    let hhea = find_table(b"hhea")
        .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' missing 'hhea' table")))?;
    if hhea.len() < 36 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' truncated 'hhea' table"
        )));
    }
    let hhea_ascender = read_i16(hhea, 4).unwrap_or(0);
    let hhea_descender = read_i16(hhea, 6).unwrap_or(0);
    let num_h_metrics = usize::from(read_u16(hhea, 34).unwrap_or(0));
    if num_h_metrics == 0 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' has zero numberOfHMetrics"
        )));
    }

    // 3. `maxp` table (numGlyphs).
    let maxp = find_table(b"maxp")
        .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' missing 'maxp' table")))?;
    let num_glyphs = usize::from(
        read_u16(maxp, 4)
            .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' truncated 'maxp'")))?,
    );
    if num_glyphs == 0 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' has zero numGlyphs"
        )));
    }

    // 4. `hmtx` table (per-glyph advance widths).
    let hmtx = find_table(b"hmtx")
        .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' missing 'hmtx' table")))?;
    if hmtx.len() < num_h_metrics * 4 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' truncated 'hmtx' table"
        )));
    }
    let mut advance_widths = Vec::with_capacity(num_h_metrics);
    for i in 0..num_h_metrics {
        advance_widths.push(read_u16(hmtx, i * 4).unwrap_or(0));
    }
    let last_advance = *advance_widths.last().unwrap_or(&0);
    let glyph_advance_1000 = |gid: u16| -> u16 {
        let g = usize::from(gid);
        let raw_adv = if g < advance_widths.len() {
            advance_widths[g]
        } else if g < num_glyphs {
            last_advance
        } else {
            advance_widths[0]
        };
        scale_u16_to_1000(raw_adv, units_per_em)
    };

    // 5. `cmap` table (Unicode Format 12 or Format 4).
    let cmap = find_table(b"cmap")
        .ok_or_else(|| PdfError::Parse(format!("TTF '{base_font}' missing 'cmap' table")))?;
    let cmap_sub = parse_unicode_cmap(cmap, base_font)?;

    // 6. `OS/2` table (weightClass, sCapHeight, sTypoAscender/Descender).
    let mut weight_class = if (mac_style & 1) != 0 { 700u16 } else { 400u16 };
    let mut cap_height_raw: Option<i16> = None;
    if let Some(os2) = find_table(b"OS/2") {
        if os2.len() >= 6 {
            let w = read_u16(os2, 4).unwrap_or(weight_class);
            if w > 0 {
                weight_class = w;
            }
        }
        if os2.len() >= 90 {
            let os2_ver = read_u16(os2, 0).unwrap_or(0);
            if os2_ver >= 2 {
                let ch = read_i16(os2, 88).unwrap_or(0);
                if ch > 0 {
                    cap_height_raw = Some(ch);
                }
            }
        }
    }

    // 7. `post` table (italicAngle, isFixedPitch).
    let mut italic_angle = 0.0f64;
    let mut is_fixed_pitch = false;
    if let Some(post) = find_table(b"post")
        && post.len() >= 16
    {
        let raw_angle = read_i32(post, 4).unwrap_or(0);
        italic_angle = f64::from(raw_angle) / 65536.0;
        is_fixed_pitch = read_u32(post, 12).unwrap_or(0) != 0;
    }

    let ascent = scale_i16_to_1000(hhea_ascender, units_per_em);
    let descent = scale_i16_to_1000(hhea_descender, units_per_em);
    let cap_height = cap_height_raw
        .map(|v| scale_i16_to_1000(v, units_per_em))
        .unwrap_or_else(|| ((ascent as f64) * 0.78).round() as i32);
    let bbox = [
        scale_i16_to_1000(x_min, units_per_em),
        scale_i16_to_1000(y_min, units_per_em),
        scale_i16_to_1000(x_max, units_per_em),
        scale_i16_to_1000(y_max, units_per_em),
    ];

    // ISO 32000-1 Table 123 FontDescriptor /Flags:
    // Bit 1 (1) = FixedPitch, Bit 6 (32) = Nonsymbolic (mandatory for WinAnsi PDF/A-3b), Bit 7 (64) = Italic.
    let mut flags: u32 = 32;
    if is_fixed_pitch {
        flags |= 1;
    }
    if italic_angle.abs() > 0.01 || (mac_style & 2) != 0 {
        flags |= 64;
    }

    let stem_v = if weight_class >= 700 {
        140
    } else if is_fixed_pitch {
        76
    } else {
        80
    };

    // Build exact `/Widths` array for WinAnsi codes `32..=255`.
    let mut winansi_widths = [0u16; 224];
    for code in 32u8..=255u8 {
        let gid = if is_undefined_winansi(code) {
            0
        } else {
            let ch = decode_winansi_byte(code);
            cmap_sub.glyph_id(ch as u32)
        };
        winansi_widths[(code - 32) as usize] = glyph_advance_1000(gid);
    }

    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(ttf)
        .map_err(|e| PdfError::Compression(format!("TTF Flate write error: {e}")))?;
    let flate_bytes = enc
        .finish()
        .map_err(|e| PdfError::Compression(format!("TTF Flate finish error: {e}")))?;

    Ok(EmbeddedTrueTypeFont {
        base_font,
        units_per_em,
        bbox,
        ascent,
        descent,
        cap_height,
        italic_angle,
        stem_v,
        flags,
        winansi_widths,
        raw_len: ttf.len(),
        flate_bytes,
    })
}

fn parse_unicode_cmap<'a>(cmap: &'a [u8], base_font: &str) -> PdfResult<CmapSubtable<'a>> {
    if cmap.len() < 4 {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' truncated 'cmap' header"
        )));
    }
    let num_subtables = usize::from(read_u16(cmap, 2).unwrap_or(0));
    if 4 + num_subtables * 8 > cmap.len() {
        return Err(PdfError::Parse(format!(
            "TTF '{base_font}' truncated 'cmap' encoding records"
        )));
    }

    // Rank subtables: prefer Unicode full repertoire Format 12, then Windows/Unicode BMP Format 4.
    let mut best: Option<(u8, CmapSubtable<'a>)> = None;
    for i in 0..num_subtables {
        let rec = 4 + i * 8;
        let platform_id = read_u16(cmap, rec).unwrap_or(0);
        let encoding_id = read_u16(cmap, rec + 2).unwrap_or(0);
        let sub_off = read_u32(cmap, rec + 4).unwrap_or(0) as usize;
        if sub_off + 2 > cmap.len() {
            continue;
        }
        let sub = &cmap[sub_off..];
        let fmt = read_u16(sub, 0).unwrap_or(0);
        let priority = match (platform_id, encoding_id, fmt) {
            (3, 10, 12) => 10,
            (0, 4, 12) => 9,
            (3, 1, 4) => 8,
            (0, 3, 4) => 7,
            (0, 0, 4) => 6,
            _ => continue,
        };
        let parsed = match fmt {
            4 => parse_cmap_format4(sub),
            12 => parse_cmap_format12(sub),
            _ => None,
        };
        if let Some(table) = parsed {
            if best.as_ref().is_none_or(|(p, _)| priority > *p) {
                best = Some((priority, table));
            }
        }
    }

    best.map(|(_, t)| t).ok_or_else(|| {
        PdfError::Parse(format!(
            "TTF '{base_font}' missing supported Unicode cmap Format 4 or Format 12 subtable"
        ))
    })
}

fn parse_cmap_format4(sub: &[u8]) -> Option<CmapSubtable<'_>> {
    if sub.len() < 16 {
        return None;
    }
    let length = usize::from(read_u16(sub, 2)?);
    if length > sub.len() || length < 16 {
        return None;
    }
    let seg_count_x2 = usize::from(read_u16(sub, 6)?);
    if seg_count_x2 == 0 || seg_count_x2 % 2 != 0 {
        return None;
    }
    let seg_count = seg_count_x2 / 2;
    let end_code_off = 14usize;
    let start_code_off = end_code_off + seg_count_x2 + 2;
    let id_delta_off = start_code_off + seg_count_x2;
    let id_range_off = id_delta_off + seg_count_x2;
    if id_range_off + seg_count_x2 > length {
        return None;
    }
    Some(CmapSubtable::Format4 {
        data: &sub[..length],
        seg_count,
        end_code_off,
        start_code_off,
        id_delta_off,
        id_range_off,
    })
}

fn parse_cmap_format12(sub: &[u8]) -> Option<CmapSubtable<'_>> {
    if sub.len() < 16 {
        return None;
    }
    let length = read_u32(sub, 4)? as usize;
    if length > sub.len() || length < 16 {
        return None;
    }
    let num_groups = read_u32(sub, 12)? as usize;
    if 16usize.checked_add(num_groups.checked_mul(12)?)? > length {
        return None;
    }
    Some(CmapSubtable::Format12 {
        data: &sub[..length],
        num_groups,
    })
}

fn scale_u16_to_1000(val: u16, units_per_em: u16) -> u16 {
    let upm = u64::from(units_per_em);
    ((u64::from(val) * 1000 + upm / 2) / upm) as u16
}

fn scale_i16_to_1000(val: i16, units_per_em: u16) -> i32 {
    ((f64::from(val) * 1000.0) / f64::from(units_per_em)).round() as i32
}

fn read_u16(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_i16(buf: &[u8], off: usize) -> Option<i16> {
    let slice = buf.get(off..off + 2)?;
    Some(i16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32(buf: &[u8], off: usize) -> Option<i32> {
    let slice = buf.get(off..off + 4)?;
    Some(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_liberation_ttf_fonts_parse_all_tables_and_winansi_metrics() {
        let regular = embedded_font(Font::Helvetica);
        let bold = embedded_font(Font::HelveticaBold);
        let mono = embedded_font(Font::Courier);

        assert_eq!(regular.base_font, "LiberationSans-Regular");
        assert_eq!(bold.base_font, "LiberationSans-Bold");
        assert_eq!(mono.base_font, "LiberationMono-Regular");

        for f in [regular, bold, mono] {
            assert_eq!(f.units_per_em, 2048);
            assert!(f.ascent > 700 && f.descent < 0 && f.cap_height > 600);
            assert!(f.raw_len > 200_000 && !f.flate_bytes.is_empty());
            assert_ne!(f.flags & 32, 0, "Nonsymbolic bit must be set for PDF/A-3b");
            // Printable ASCII and French/German WinAnsi glyphs must have positive widths.
            for b in [b'A', b'0', 0x80 /* € */, 0x8C /* Œ */, 0x9C /* œ */, 0x9F /* Ÿ */, 0xE9 /* é */] {
                assert!(
                    f.winansi_widths[(b - 32) as usize] > 0,
                    "{} missing width for WinAnsi byte 0x{b:02X}",
                    f.base_font
                );
            }
        }

        // FixedPitch bit must be set on LiberationMono and clear on proportional Sans.
        assert_eq!(regular.flags & 1, 0);
        assert_eq!(bold.flags & 1, 0);
        assert_ne!(mono.flags & 1, 0);
        assert_eq!(mono.winansi_widths[(b'A' - 32) as usize], 600);
        assert_eq!(mono.winansi_widths[(b'i' - 32) as usize], 600);
        assert_eq!(mono.winansi_widths[(b'W' - 32) as usize], 600);
        // Liberation Sans is metric-compatible with Helvetica (space=278, digits=556).
        assert_eq!(regular.winansi_widths[(b' ' - 32) as usize], 278);
        assert_eq!(regular.winansi_widths[(b'0' - 32) as usize], 556);
    }

    #[test]
    fn tounicode_cmap_covers_all_27_windows_1252_upper_range_entries() {
        let cmap = String::from_utf8(build_winansi_tounicode_cmap()).unwrap();
        assert!(cmap.contains("27 beginbfchar"));
        assert!(cmap.contains("<80> <20AC>")); // €
        assert!(cmap.contains("<8C> <0152>")); // Œ
        assert!(cmap.contains("<9C> <0153>")); // œ
        assert!(cmap.contains("<9F> <0178>")); // Ÿ
        assert!(cmap.contains("<99> <2122>")); // ™
        assert!(cmap.contains("<20> <7E> <0020>"));
        assert!(cmap.contains("<A0> <FF> <00A0>"));
    }
}
