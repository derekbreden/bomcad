//! Pure-Rust multi-PDF packet merger (`merge_pdf_bytes`).
//!
//! Combines multiple PDF documents (e.g., Packing Slip + Honest CoC + AS9102 FAI +
//! attached supplier MTR PDF + Anodize Cert PDF) into a single valid multi-page PDF 1.7
//! shipment packet with exact `xref` byte offsets, renumbered indirect object graphs,
//! preserved binary streams (fonts, images, compressed content streams), and inherited
//! `/MediaBox`, `/CropBox`, `/Resources`, and `/Rotate` attributes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write as IoWrite};

use chrono::Utc;
use flate2::read::ZlibDecoder;

use crate::pdf_writer::{encode_pdf_text_token, format_pdf_date};
use crate::{PdfError, PdfResult};

/// Merges one or more PDF byte slices in order into a single valid multi-page PDF 1.7 document.
pub fn merge_pdf_bytes(pdfs: &[&[u8]]) -> PdfResult<Vec<u8>> {
    if pdfs.is_empty() {
        return Err(PdfError::InvalidInput(
            "merge_pdf_bytes requires at least one PDF document".into(),
        ));
    }

    let mut parsed_docs = Vec::with_capacity(pdfs.len());
    for (idx, bytes) in pdfs.iter().enumerate() {
        let parsed = parse_pdf(bytes).map_err(|e| {
            PdfError::Parse(format!("input PDF #{idx} could not be parsed for merge: {e}"))
        })?;
        parsed_docs.push(parsed);
    }

    // Reserve fixed top-level object numbers:
    // 1 = Merged Catalog, 2 = Merged root /Pages, 3 = Merged /Info.
    let mut out_objects: Vec<Vec<u8>> = vec![Vec::new(), Vec::new(), Vec::new()];
    let catalog_id = 1usize;
    let pages_id = 2usize;
    let info_id = 3usize;
    let mut merged_page_ids: Vec<usize> = Vec::new();

    for (doc_idx, doc) in parsed_docs.iter().enumerate() {
        let (pages, pages_tree_nodes) = collect_leaf_pages(doc).map_err(|e| {
            PdfError::Parse(format!("input PDF #{doc_idx} page tree error: {e}"))
        })?;
        if pages.is_empty() {
            return Err(PdfError::Parse(format!(
                "input PDF #{doc_idx} contains zero pages"
            )));
        }

        // Prepare normalized leaf-page bodies (with /Parent stripped and inherited attrs merged).
        let mut normalized_pages: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        for p in &pages {
            let norm = normalize_page_dict(&doc.objects[&p.obj_id], &p.inherited)?;
            normalized_pages.insert(p.obj_id, norm);
        }

        // BFS all objects reachable from this document's leaf pages, excluding old Catalog & /Pages nodes.
        let mut excluded: BTreeSet<usize> = pages_tree_nodes;
        excluded.insert(doc.root_id);

        let mut reachable: Vec<usize> = Vec::new();
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut queue: VecDeque<usize> = VecDeque::new();

        for p in &pages {
            if seen.insert(p.obj_id) {
                queue.push_back(p.obj_id);
            }
        }

        while let Some(oid) = queue.pop_front() {
            reachable.push(oid);
            let body = normalized_pages
                .get(&oid)
                .map(Vec::as_slice)
                .or_else(|| doc.objects.get(&oid).map(Vec::as_slice));
            let Some(body) = body else {
                continue;
            };
            let header_part = non_stream_prefix(body);
            for (ref_num, _gen) in collect_indirect_refs(header_part) {
                if !excluded.contains(&ref_num)
                    && doc.objects.contains_key(&ref_num)
                    && seen.insert(ref_num)
                {
                    queue.push_back(ref_num);
                }
            }
        }

        // Assign fresh sequential object IDs for every reachable object in this input PDF.
        let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
        for &old_id in &reachable {
            out_objects.push(Vec::new());
            let new_id = out_objects.len();
            remap.insert(old_id, new_id);
        }

        let leaf_page_set: BTreeSet<usize> = pages.iter().map(|p| p.obj_id).collect();
        for &old_id in &reachable {
            let new_id = remap[&old_id];
            let raw_body = normalized_pages
                .get(&old_id)
                .map(Vec::as_slice)
                .or_else(|| doc.objects.get(&old_id).map(Vec::as_slice))
                .unwrap_or(b"null");

            let mut rewritten = rewrite_object_body(raw_body, &remap);
            if leaf_page_set.contains(&old_id) {
                rewritten = inject_parent_ref(&rewritten, pages_id)?;
            }
            out_objects[new_id - 1] = rewritten;
        }

        for p in &pages {
            merged_page_ids.push(remap[&p.obj_id]);
        }
    }

    let total_pages = merged_page_ids.len();
    let kids_str = merged_page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");

    out_objects[catalog_id - 1] =
        format!("<< /Type /Catalog /Version /1.7 /Pages {pages_id} 0 R >>").into_bytes();
    out_objects[pages_id - 1] =
        format!("<< /Type /Pages /Kids [ {kids_str} ] /Count {total_pages} >>").into_bytes();

    let pdf_date = format_pdf_date(Utc::now());
    out_objects[info_id - 1] = format!(
        "<< /Title {} /Producer {} /CreationDate ({}) /ModDate ({}) >>",
        encode_pdf_text_token(&format!("Merged Packet ({total_pages} pages)")),
        encode_pdf_text_token("Pure-Rust PDF 1.7 Packet Merger"),
        pdf_date,
        pdf_date,
    )
    .into_bytes();

    // Serialize PDF 1.7 bytes with exact xref table.
    let mut out = Vec::with_capacity(pdfs.iter().map(|p| p.len()).sum::<usize>() + 2048);
    out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::with_capacity(out_objects.len());
    for (idx, body) in out_objects.iter().enumerate() {
        let obj_num = idx + 1;
        offsets.push(out.len());
        let _ = writeln!(out, "{obj_num} 0 obj");
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = out.len();
    let total_objs = out_objects.len() + 1;
    let _ = writeln!(out, "xref");
    let _ = writeln!(out, "0 {total_objs}");
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        let _ = writeln!(out, "{off:010} 00000 n ");
    }

    let file_id = compute_merge_id(total_pages, total_objs, xref_offset);
    let _ = write!(
        out,
        "trailer\n<< /Size {total_objs} /Root {catalog_id} 0 R /Info {info_id} 0 R /ID [<{file_id}> <{file_id}>] >>\nstartxref\n{xref_offset}\n%%EOF\n"
    );

    Ok(out)
}

// =============================================================================
// PDF Parser & Page Tree Extractor
// =============================================================================

struct ParsedPdf {
    root_id: usize,
    objects: BTreeMap<usize, Vec<u8>>,
}

#[derive(Clone, Default)]
struct InheritedPageAttrs {
    media_box: Option<Vec<u8>>,
    crop_box: Option<Vec<u8>>,
    resources: Option<Vec<u8>>,
    rotate: Option<Vec<u8>>,
}

struct LeafPage {
    obj_id: usize,
    inherited: InheritedPageAttrs,
}

#[derive(Clone, Copy)]
enum XrefEntry {
    Offset(usize),
    Compressed { obj_stm: usize, index: usize },
}

fn parse_pdf(bytes: &[u8]) -> PdfResult<ParsedPdf> {
    let header_window = &bytes[..bytes.len().min(1024)];
    if find_subslice(header_window, b"%PDF-").is_none() {
        return Err(PdfError::Parse("missing %PDF- header".into()));
    }

    let mut xref_entries: BTreeMap<usize, XrefEntry> = BTreeMap::new();
    let mut root_id: Option<usize> = None;

    if let Some(startxref_off) = find_startxref_offset(bytes) {
        let _ = parse_xref_chain(bytes, startxref_off, &mut xref_entries, &mut root_id);
    }

    let mut objects: BTreeMap<usize, Vec<u8>> = BTreeMap::new();

    // First extract all uncompressed objects referenced in xref.
    let mut compressed_entries: Vec<(usize, usize, usize)> = Vec::new();
    for (&obj_num, &entry) in &xref_entries {
        match entry {
            XrefEntry::Offset(off) => {
                if let Ok(body) = extract_indirect_obj_at(bytes, off, obj_num) {
                    objects.insert(obj_num, body);
                }
            }
            XrefEntry::Compressed { obj_stm, index } => {
                compressed_entries.push((obj_num, obj_stm, index));
            }
        }
    }

    // Extract any compressed objects from /ObjStm streams (PDF 1.5+).
    if !compressed_entries.is_empty() {
        let mut stm_cache: BTreeMap<usize, BTreeMap<usize, Vec<u8>>> = BTreeMap::new();
        for (obj_num, stm_id, _index) in compressed_entries {
            if !stm_cache.contains_key(&stm_id) {
                if let Some(stm_body) = objects.get(&stm_id)
                    && let Ok(unpacked) = unpack_obj_stm(stm_body)
                {
                    stm_cache.insert(stm_id, unpacked);
                } else {
                    stm_cache.insert(stm_id, BTreeMap::new());
                }
            }
            if let Some(body) = stm_cache.get(&stm_id).and_then(|m| m.get(&obj_num)) {
                objects.insert(obj_num, body.clone());
            }
        }
    }

    // Fallback linear scan if xref was missing, damaged, or incomplete.
    if objects.is_empty() || root_id.is_none() {
        let scanned = linear_scan_objects(bytes);
        for (k, v) in scanned {
            objects.entry(k).or_insert(v);
        }
        if root_id.is_none() {
            // Find /Type /Catalog object.
            for (&oid, body) in &objects {
                if let Some(dict) = extract_leading_dict(body)
                    && dict_has_name(dict, b"/Type", b"Catalog")
                {
                    root_id = Some(oid);
                    break;
                }
            }
        }
    }

    let root_id = root_id.ok_or_else(|| {
        PdfError::Parse("could not locate /Root catalog object in PDF".into())
    })?;
    if !objects.contains_key(&root_id) {
        return Err(PdfError::Parse(format!(
            "catalog object {root_id} not found in PDF"
        )));
    }

    Ok(ParsedPdf { root_id, objects })
}

fn find_startxref_offset(bytes: &[u8]) -> Option<usize> {
    let pos = rfind_subslice(bytes, b"startxref")?;
    let after = &bytes[pos + b"startxref".len()..];
    let i = skip_ws_and_comments(after, 0);
    let (val, _) = parse_usize_at(after, i)?;
    Some(val)
}

fn parse_xref_chain(
    bytes: &[u8],
    start_offset: usize,
    entries: &mut BTreeMap<usize, XrefEntry>,
    root_id: &mut Option<usize>,
) -> PdfResult<()> {
    let mut visited = BTreeSet::new();
    let mut cur = Some(start_offset);

    while let Some(off) = cur {
        if off >= bytes.len() || !visited.insert(off) {
            break;
        }
        let i = skip_ws_and_comments(bytes, off);
        if i + 4 <= bytes.len() && &bytes[i..i + 4] == b"xref" {
            let prev = parse_classic_xref_section(bytes, i + 4, entries, root_id)?;
            cur = prev;
        } else {
            // PDF 1.5+ Cross-Reference Stream object (`<num> <gen> obj << /Type /XRef ... >> stream ...`).
            let prev = parse_xref_stream_section(bytes, i, entries, root_id)?;
            cur = prev;
        }
    }
    Ok(())
}

fn parse_classic_xref_section(
    bytes: &[u8],
    mut pos: usize,
    entries: &mut BTreeMap<usize, XrefEntry>,
    root_id: &mut Option<usize>,
) -> PdfResult<Option<usize>> {
    loop {
        pos = skip_ws_and_comments(bytes, pos);
        if pos >= bytes.len() {
            return Err(PdfError::Parse("unexpected EOF while reading xref table".into()));
        }
        if bytes[pos..].starts_with(b"trailer") {
            pos += b"trailer".len();
            break;
        }
        let Some((first_num, next1)) = parse_usize_at(bytes, pos) else {
            break;
        };
        let pos2 = skip_ws_and_comments(bytes, next1);
        let Some((count, mut next2)) = parse_usize_at(bytes, pos2) else {
            break;
        };
        for idx in 0..count {
            next2 = skip_ws_and_comments(bytes, next2);
            let Some((off_val, n_after_off)) = parse_usize_at(bytes, next2) else {
                break;
            };
            let p_gen = skip_ws_and_comments(bytes, n_after_off);
            let Some((_gen_val, n_after_gen)) = parse_usize_at(bytes, p_gen) else {
                break;
            };
            let p_flag = skip_ws_and_comments(bytes, n_after_gen);
            if p_flag >= bytes.len() {
                break;
            }
            let flag = bytes[p_flag];
            next2 = p_flag + 1;
            let obj_num = first_num + idx;
            if flag == b'n' && obj_num > 0 {
                entries.entry(obj_num).or_insert(XrefEntry::Offset(off_val));
            }
        }
        pos = next2;
    }

    pos = skip_ws_and_comments(bytes, pos);
    let dict = extract_leading_dict(&bytes[pos..])
        .ok_or_else(|| PdfError::Parse("missing trailer dictionary after xref".into()))?;
    if root_id.is_none() {
        *root_id = dict_get_indirect_ref(dict, b"/Root");
    }
    let prev = dict_get_usize(dict, b"/Prev");
    // Hybrid-reference PDFs can also carry `/XRefStm <offset>` in the classic trailer.
    if let Some(xref_stm_off) = dict_get_usize(dict, b"/XRefStm") {
        let _ = parse_xref_stream_section(bytes, xref_stm_off, entries, root_id);
    }
    Ok(prev)
}

fn parse_xref_stream_section(
    bytes: &[u8],
    offset: usize,
    entries: &mut BTreeMap<usize, XrefEntry>,
    root_id: &mut Option<usize>,
) -> PdfResult<Option<usize>> {
    let i = skip_ws_and_comments(bytes, offset);
    let Some((obj_num, _)) = parse_usize_at(bytes, i) else {
        return Err(PdfError::Parse("invalid XRef stream header".into()));
    };
    let body = extract_indirect_obj_at(bytes, i, obj_num)?;
    let dict = extract_leading_dict(&body)
        .ok_or_else(|| PdfError::Parse("XRef stream missing dictionary".into()))?;
    if !dict_has_name(dict, b"/Type", b"XRef") {
        return Err(PdfError::Parse("object at startxref is not /Type /XRef".into()));
    }
    if root_id.is_none() {
        *root_id = dict_get_indirect_ref(dict, b"/Root");
    }
    let prev = dict_get_usize(dict, b"/Prev");
    let size = dict_get_usize(dict, b"/Size").unwrap_or(0);

    let w_bytes = dict_get_raw_value(dict, b"/W")
        .ok_or_else(|| PdfError::Parse("XRef stream missing /W array".into()))?;
    let w_vals = parse_usize_array(w_bytes);
    if w_vals.len() != 3 {
        return Err(PdfError::Parse("XRef stream /W must have 3 entries".into()));
    }
    let (w0, w1, w2) = (w_vals[0], w_vals[1], w_vals[2]);
    let row_len = w0 + w1 + w2;
    if row_len == 0 {
        return Ok(prev);
    }

    let index_pairs: Vec<(usize, usize)> = match dict_get_raw_value(dict, b"/Index") {
        Some(raw) => {
            let nums = parse_usize_array(raw);
            nums.chunks_exact(2).map(|c| (c[0], c[1])).collect()
        }
        None => vec![(0, size)],
    };

    let mut raw_data = decode_stream_payload(&body, dict)?;

    // Handle optional PNG predictor (Predictor >= 10, common in PDF 1.5+ XRef streams).
    if let Some(parms) = dict_get_raw_value(dict, b"/DecodeParms")
        && let Some(pdict) = extract_leading_dict(parms)
    {
        let predictor = dict_get_usize(pdict, b"/Predictor").unwrap_or(1);
        if predictor >= 10 {
            let cols = dict_get_usize(pdict, b"/Columns").unwrap_or(row_len);
            raw_data = unapply_png_predictor(&raw_data, cols)?;
        }
    }

    let mut cursor = 0usize;
    for (first_num, count) in index_pairs {
        for idx in 0..count {
            if cursor + row_len > raw_data.len() {
                break;
            }
            let f0 = if w0 == 0 {
                1usize
            } else {
                read_be_uint(&raw_data[cursor..cursor + w0])
            };
            let f1 = read_be_uint(&raw_data[cursor + w0..cursor + w0 + w1]);
            let f2 = read_be_uint(&raw_data[cursor + w0 + w1..cursor + row_len]);
            cursor += row_len;

            let id = first_num + idx;
            if id == 0 {
                continue;
            }
            match f0 {
                1 => {
                    entries.entry(id).or_insert(XrefEntry::Offset(f1));
                }
                2 => {
                    entries.entry(id).or_insert(XrefEntry::Compressed {
                        obj_stm: f1,
                        index: f2,
                    });
                }
                _ => {}
            }
        }
    }

    Ok(prev)
}

fn unapply_png_predictor(data: &[u8], cols: usize) -> PdfResult<Vec<u8>> {
    if cols == 0 {
        return Ok(data.to_vec());
    }
    let stride = cols + 1;
    let mut out = Vec::with_capacity(data.len());
    let mut prev_row = vec![0u8; cols];
    let mut pos = 0usize;
    while pos + stride <= data.len() {
        let filter = data[pos];
        let row = &data[pos + 1..pos + stride];
        let mut decoded = vec![0u8; cols];
        match filter {
            0 => decoded.copy_from_slice(row),
            1 => {
                for i in 0..cols {
                    let left = if i > 0 { decoded[i - 1] } else { 0 };
                    decoded[i] = row[i].wrapping_add(left);
                }
            }
            2 => {
                for i in 0..cols {
                    decoded[i] = row[i].wrapping_add(prev_row[i]);
                }
            }
            3 => {
                for i in 0..cols {
                    let left = if i > 0 { decoded[i - 1] as u16 } else { 0 };
                    let up = prev_row[i] as u16;
                    decoded[i] = row[i].wrapping_add(((left + up) / 2) as u8);
                }
            }
            4 => {
                for i in 0..cols {
                    let a = if i > 0 { decoded[i - 1] as i32 } else { 0 };
                    let b = prev_row[i] as i32;
                    let c = if i > 0 { prev_row[i - 1] as i32 } else { 0 };
                    let p = a + b - c;
                    let pa = (p - a).abs();
                    let pb = (p - b).abs();
                    let pc = (p - c).abs();
                    let pr = if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    };
                    decoded[i] = row[i].wrapping_add(pr as u8);
                }
            }
            _ => decoded.copy_from_slice(row),
        }
        out.extend_from_slice(&decoded);
        prev_row = decoded;
        pos += stride;
    }
    Ok(out)
}

fn unpack_obj_stm(stm_body: &[u8]) -> PdfResult<BTreeMap<usize, Vec<u8>>> {
    let dict = extract_leading_dict(stm_body)
        .ok_or_else(|| PdfError::Parse("ObjStm missing dictionary".into()))?;
    let n = dict_get_usize(dict, b"/N")
        .ok_or_else(|| PdfError::Parse("ObjStm missing /N".into()))?;
    let first = dict_get_usize(dict, b"/First")
        .ok_or_else(|| PdfError::Parse("ObjStm missing /First".into()))?;
    let data = decode_stream_payload(stm_body, dict)?;
    if first > data.len() {
        return Err(PdfError::Parse("ObjStm /First exceeds stream length".into()));
    }

    let header = &data[..first];
    let mut pairs: Vec<(usize, usize)> = Vec::with_capacity(n);
    let mut p = 0usize;
    for _ in 0..n {
        p = skip_ws_and_comments(header, p);
        let Some((oid, p1)) = parse_usize_at(header, p) else {
            break;
        };
        let p2 = skip_ws_and_comments(header, p1);
        let Some((rel_off, p3)) = parse_usize_at(header, p2) else {
            break;
        };
        pairs.push((oid, rel_off));
        p = p3;
    }

    let mut out = BTreeMap::new();
    for idx in 0..pairs.len() {
        let (oid, rel_start) = pairs[idx];
        let start = first + rel_start;
        let end = if idx + 1 < pairs.len() {
            first + pairs[idx + 1].1
        } else {
            data.len()
        };
        if start <= end && end <= data.len() {
            let trimmed = trim_ascii_ws(&data[start..end]);
            out.insert(oid, trimmed.to_vec());
        }
    }
    Ok(out)
}

fn decode_stream_payload(obj_body: &[u8], dict: &[u8]) -> PdfResult<Vec<u8>> {
    let dict_end = find_dict_end(obj_body, skip_ws_and_comments(obj_body, 0))
        .ok_or_else(|| PdfError::Parse("stream dict not terminated".into()))?;
    let after_dict = skip_ws_and_comments(obj_body, dict_end);
    if !obj_body[after_dict..].starts_with(b"stream") {
        return Err(PdfError::Parse("expected 'stream' keyword".into()));
    }
    let mut data_start = after_dict + b"stream".len();
    if obj_body.get(data_start) == Some(&b'\r') && obj_body.get(data_start + 1) == Some(&b'\n') {
        data_start += 2;
    } else if matches!(obj_body.get(data_start), Some(b'\n' | b'\r')) {
        data_start += 1;
    }

    let raw_slice = if let Some(len) = dict_get_usize(dict, b"/Length")
        && data_start + len <= obj_body.len()
    {
        &obj_body[data_start..data_start + len]
    } else if let Some(end_rel) = rfind_subslice(&obj_body[data_start..], b"endstream") {
        let mut slice = &obj_body[data_start..data_start + end_rel];
        if slice.ends_with(b"\r\n") {
            slice = &slice[..slice.len() - 2];
        } else if slice.ends_with(b"\n") || slice.ends_with(b"\r") {
            slice = &slice[..slice.len() - 1];
        }
        slice
    } else {
        return Err(PdfError::Parse("unterminated stream".into()));
    };

    if dict_has_name(dict, b"/Filter", b"FlateDecode") {
        let mut decoder = ZlibDecoder::new(raw_slice);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| PdfError::Compression(format!("FlateDecode failed: {e}")))?;
        Ok(out)
    } else {
        Ok(raw_slice.to_vec())
    }
}

fn extract_indirect_obj_at(bytes: &[u8], offset: usize, expected_num: usize) -> PdfResult<Vec<u8>> {
    let i = skip_ws_and_comments(bytes, offset);
    let (num, p1) = parse_usize_at(bytes, i)
        .ok_or_else(|| PdfError::Parse(format!("expected obj num at offset {offset}")))?;
    if num != expected_num {
        return Err(PdfError::Parse(format!(
            "xref offset {offset} pointed to obj {num}, expected {expected_num}"
        )));
    }
    let p2 = skip_ws_and_comments(bytes, p1);
    let (_gen, p3) = parse_usize_at(bytes, p2)
        .ok_or_else(|| PdfError::Parse("expected generation number".into()))?;
    let p4 = skip_ws_and_comments(bytes, p3);
    if !bytes[p4..].starts_with(b"obj") {
        return Err(PdfError::Parse("expected 'obj' keyword".into()));
    }
    let body_start = skip_ws_and_comments(bytes, p4 + 3);
    let body_end = locate_endobj(bytes, body_start)?;
    Ok(trim_ascii_ws(&bytes[body_start..body_end]).to_vec())
}

fn locate_endobj(bytes: &[u8], body_start: usize) -> PdfResult<usize> {
    let mut scan = body_start;
    // If object starts with a dict followed by `stream`, jump past the stream payload cleanly.
    if body_start + 2 <= bytes.len()
        && &bytes[body_start..body_start + 2] == b"<<"
        && let Some(dict_end) = find_dict_end(bytes, body_start)
    {
        let after = skip_ws_and_comments(bytes, dict_end);
        if bytes[after..].starts_with(b"stream")
            && (after + 6 >= bytes.len()
                || matches!(bytes[after + 6], b'\r' | b'\n' | b' '))
        {
            let mut data_start = after + 6;
            if bytes.get(data_start) == Some(&b'\r') && bytes.get(data_start + 1) == Some(&b'\n') {
                data_start += 2;
            } else if matches!(bytes.get(data_start), Some(b'\n' | b'\r')) {
                data_start += 1;
            }
            let dict = &bytes[body_start..dict_end];
            if let Some(len) = dict_get_usize(dict, b"/Length")
                && data_start + len <= bytes.len()
            {
                let after_len = data_start + len;
                if let Some(rel_es) = find_subslice(&bytes[after_len..], b"endstream") {
                    scan = after_len + rel_es + b"endstream".len();
                } else {
                    scan = after_len;
                }
            } else if let Some(rel_es) = find_subslice(&bytes[data_start..], b"endstream") {
                scan = data_start + rel_es + b"endstream".len();
            }
        }
    }

    let rel = find_keyword_outside_strings(&bytes[scan..], b"endobj")
        .ok_or_else(|| PdfError::Parse("unterminated indirect object (missing endobj)".into()))?;
    Ok(scan + rel)
}

fn linear_scan_objects(bytes: &[u8]) -> BTreeMap<usize, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let i = skip_ws_and_comments(bytes, pos);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_digit()
            && let Some((num, p1)) = parse_usize_at(bytes, i)
        {
            let p2 = skip_ws_and_comments(bytes, p1);
            if let Some((_gen, p3)) = parse_usize_at(bytes, p2) {
                let p4 = skip_ws_and_comments(bytes, p3);
                if bytes[p4..].starts_with(b"obj")
                    && (p4 + 3 >= bytes.len() || is_pdf_delim_or_ws(bytes[p4 + 3]))
                {
                    let body_start = skip_ws_and_comments(bytes, p4 + 3);
                    if let Ok(body_end) = locate_endobj(bytes, body_start) {
                        out.insert(num, trim_ascii_ws(&bytes[body_start..body_end]).to_vec());
                        pos = body_end + b"endobj".len();
                        continue;
                    }
                }
            }
        }
        // Advance to next line.
        match bytes[i..].iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(nl) => pos = i + nl + 1,
            None => break,
        }
    }
    out
}

fn collect_leaf_pages(doc: &ParsedPdf) -> PdfResult<(Vec<LeafPage>, BTreeSet<usize>)> {
    let catalog = doc
        .objects
        .get(&doc.root_id)
        .ok_or_else(|| PdfError::Parse("missing catalog object".into()))?;
    let catalog_dict = extract_leading_dict(catalog)
        .ok_or_else(|| PdfError::Parse("catalog is not a dictionary".into()))?;
    let pages_root = dict_get_indirect_ref(catalog_dict, b"/Pages")
        .ok_or_else(|| PdfError::Parse("catalog missing /Pages reference".into()))?;

    let mut pages = Vec::new();
    let mut visited = BTreeSet::new();
    let mut tree_nodes = BTreeSet::new();
    walk_page_tree(
        doc,
        pages_root,
        InheritedPageAttrs::default(),
        &mut visited,
        &mut tree_nodes,
        &mut pages,
    )?;
    Ok((pages, tree_nodes))
}

fn walk_page_tree(
    doc: &ParsedPdf,
    node_id: usize,
    mut inherited: InheritedPageAttrs,
    visited: &mut BTreeSet<usize>,
    tree_nodes: &mut BTreeSet<usize>,
    out_pages: &mut Vec<LeafPage>,
) -> PdfResult<()> {
    if !visited.insert(node_id) {
        return Err(PdfError::Parse(format!(
            "cycle detected in /Pages tree at object {node_id}"
        )));
    }
    let body = doc.objects.get(&node_id).ok_or_else(|| {
        PdfError::Parse(format!("page tree node {node_id} not found"))
    })?;
    let dict = extract_leading_dict(body).ok_or_else(|| {
        PdfError::Parse(format!("page tree node {node_id} is not a dictionary"))
    })?;

    if let Some(mb) = dict_get_raw_value(dict, b"/MediaBox") {
        inherited.media_box = Some(mb.to_vec());
    }
    if let Some(cb) = dict_get_raw_value(dict, b"/CropBox") {
        inherited.crop_box = Some(cb.to_vec());
    }
    if let Some(res) = dict_get_raw_value(dict, b"/Resources") {
        inherited.resources = Some(res.to_vec());
    }
    if let Some(rot) = dict_get_raw_value(dict, b"/Rotate") {
        inherited.rotate = Some(rot.to_vec());
    }

    if dict_has_name(dict, b"/Type", b"Page") {
        out_pages.push(LeafPage {
            obj_id: node_id,
            inherited,
        });
        return Ok(());
    }

    // Intermediate /Type /Pages node.
    tree_nodes.insert(node_id);
    let kids_val = dict_get_raw_value(dict, b"/Kids").ok_or_else(|| {
        PdfError::Parse(format!("/Pages node {node_id} missing /Kids"))
    })?;
    let kids_slice = if let Some((kids_ref, _)) = parse_leading_indirect_ref(kids_val) {
        doc.objects
            .get(&kids_ref)
            .map(Vec::as_slice)
            .ok_or_else(|| PdfError::Parse(format!("missing indirect /Kids object {kids_ref}")))?
    } else {
        kids_val
    };

    for (kid_num, _gen) in collect_indirect_refs(kids_slice) {
        walk_page_tree(doc, kid_num, inherited.clone(), visited, tree_nodes, out_pages)?;
    }
    Ok(())
}

/// Removes `/Parent` from a leaf `/Page` dict and inserts any inherited `/MediaBox`, `/CropBox`,
/// `/Resources`, or `/Rotate` entries missing locally.
fn normalize_page_dict(body: &[u8], inherited: &InheritedPageAttrs) -> PdfResult<Vec<u8>> {
    let dict_start = skip_ws_and_comments(body, 0);
    let dict_end = find_dict_end(body, dict_start)
        .ok_or_else(|| PdfError::Parse("leaf /Page object is not a dictionary".into()))?;
    let dict = &body[dict_start..dict_end];
    let entries = parse_dict_entries(dict)?;

    let mut has_media_box = false;
    let mut has_crop_box = false;
    let mut has_resources = false;
    let mut has_rotate = false;

    let mut rebuilt = Vec::with_capacity(dict.len() + 128);
    rebuilt.extend_from_slice(b"<< ");
    for (key, val) in entries {
        if key == b"/Parent" {
            continue;
        }
        if key == b"/MediaBox" {
            has_media_box = true;
        } else if key == b"/CropBox" {
            has_crop_box = true;
        } else if key == b"/Resources" {
            has_resources = true;
        } else if key == b"/Rotate" {
            has_rotate = true;
        }
        rebuilt.extend_from_slice(key);
        rebuilt.push(b' ');
        rebuilt.extend_from_slice(val);
        rebuilt.push(b' ');
    }
    if !has_media_box && let Some(ref mb) = inherited.media_box {
        rebuilt.extend_from_slice(b"/MediaBox ");
        rebuilt.extend_from_slice(mb);
        rebuilt.push(b' ');
    }
    if !has_crop_box && let Some(ref cb) = inherited.crop_box {
        rebuilt.extend_from_slice(b"/CropBox ");
        rebuilt.extend_from_slice(cb);
        rebuilt.push(b' ');
    }
    if !has_resources && let Some(ref res) = inherited.resources {
        rebuilt.extend_from_slice(b"/Resources ");
        rebuilt.extend_from_slice(res);
        rebuilt.push(b' ');
    }
    if !has_rotate && let Some(ref rot) = inherited.rotate {
        rebuilt.extend_from_slice(b"/Rotate ");
        rebuilt.extend_from_slice(rot);
        rebuilt.push(b' ');
    }
    rebuilt.extend_from_slice(b">>");
    Ok(rebuilt)
}

fn inject_parent_ref(page_dict: &[u8], parent_id: usize) -> PdfResult<Vec<u8>> {
    let start = skip_ws_and_comments(page_dict, 0);
    if !page_dict[start..].starts_with(b"<<") {
        return Err(PdfError::Parse("rewritten /Page is not a dictionary".into()));
    }
    let mut out = Vec::with_capacity(page_dict.len() + 24);
    out.extend_from_slice(b"<< /Parent ");
    out.extend_from_slice(parent_id.to_string().as_bytes());
    out.extend_from_slice(b" 0 R ");
    out.extend_from_slice(&page_dict[start + 2..]);
    Ok(out)
}

// =============================================================================
// Stream-Safe Indirect Reference Scanner & Rewriter
// =============================================================================

/// Returns the non-stream portion of an object body (the dictionary before `stream` for stream
/// objects, or the entire body for non-stream objects).
fn non_stream_prefix(body: &[u8]) -> &[u8] {
    let start = skip_ws_and_comments(body, 0);
    if body[start..].starts_with(b"<<")
        && let Some(dict_end) = find_dict_end(body, start)
    {
        let after = skip_ws_and_comments(body, dict_end);
        if body[after..].starts_with(b"stream")
            && (after + 6 >= body.len() || matches!(body[after + 6], b'\r' | b'\n' | b' '))
        {
            return &body[..dict_end];
        }
    }
    body
}

/// Rewrites all `<old_num> <gen> R` indirect references outside strings/comments/stream payloads.
fn rewrite_object_body(body: &[u8], remap: &BTreeMap<usize, usize>) -> Vec<u8> {
    let prefix = non_stream_prefix(body);
    let suffix = &body[prefix.len()..];
    let mut out = rewrite_refs_in_slice(prefix, remap);
    out.extend_from_slice(suffix);
    out
}

fn collect_indirect_refs(buf: &[u8]) -> Vec<(usize, usize)> {
    let mut refs = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'(' => i = skip_literal_string(buf, i),
            b'<' if buf.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => i = skip_hex_string(buf, i),
            b'%' => i = skip_comment(buf, i),
            b'/' => i = skip_name_token(buf, i),
            b'0'..=b'9' => {
                let prev_ok = i == 0 || is_pdf_delim_or_ws(buf[i - 1]);
                if prev_ok && let Some((num, gen_num, end_pos)) = match_indirect_ref_at(buf, i) {
                    refs.push((num, gen_num));
                    i = end_pos;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    refs
}

fn rewrite_refs_in_slice(buf: &[u8], remap: &BTreeMap<usize, usize>) -> Vec<u8> {
    let mut out = Vec::with_capacity(buf.len() + 32);
    let mut i = 0usize;
    while i < buf.len() {
        match buf[i] {
            b'(' => {
                let end = skip_literal_string(buf, i);
                out.extend_from_slice(&buf[i..end]);
                i = end;
            }
            b'<' if buf.get(i + 1) == Some(&b'<') => {
                out.extend_from_slice(b"<<");
                i += 2;
            }
            b'<' => {
                let end = skip_hex_string(buf, i);
                out.extend_from_slice(&buf[i..end]);
                i = end;
            }
            b'%' => {
                let end = skip_comment(buf, i);
                out.extend_from_slice(&buf[i..end]);
                i = end;
            }
            b'/' => {
                let end = skip_name_token(buf, i);
                out.extend_from_slice(&buf[i..end]);
                i = end;
            }
            b'0'..=b'9' => {
                let prev_ok = i == 0 || is_pdf_delim_or_ws(buf[i - 1]);
                if prev_ok && let Some((num, _gen, end_pos)) = match_indirect_ref_at(buf, i) {
                    if let Some(&new_id) = remap.get(&num) {
                        out.extend_from_slice(format!("{new_id} 0 R").as_bytes());
                    } else {
                        out.extend_from_slice(b"null");
                    }
                    i = end_pos;
                    continue;
                }
                out.push(buf[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn match_indirect_ref_at(buf: &[u8], start: usize) -> Option<(usize, usize, usize)> {
    let (num, p1) = parse_usize_at(buf, start)?;
    if p1 == start || p1 >= buf.len() || !is_pdf_ws(buf[p1]) {
        return None;
    }
    let p2 = skip_ws_and_comments(buf, p1);
    let (gen_num, p3) = parse_usize_at(buf, p2)?;
    if p3 == p2 || p3 >= buf.len() || !is_pdf_ws(buf[p3]) {
        return None;
    }
    let p4 = skip_ws_and_comments(buf, p3);
    if buf.get(p4) != Some(&b'R') {
        return None;
    }
    let end = p4 + 1;
    if end < buf.len() && !is_pdf_delim_or_ws(buf[end]) {
        return None;
    }
    Some((num, gen_num, end))
}

// =============================================================================
// Low-level PDF Lexical & Dictionary Helpers
// =============================================================================

fn is_pdf_ws(b: u8) -> bool {
    matches!(b, 0x00 | b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn is_pdf_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_pdf_delim_or_ws(b: u8) -> bool {
    is_pdf_ws(b) || is_pdf_delim(b)
}

fn trim_ascii_ws(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if is_pdf_ws(first) {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = s.last() {
        if is_pdf_ws(last) {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn skip_comment(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() && buf[i] != b'\n' && buf[i] != b'\r' {
        i += 1;
    }
    i
}

fn skip_ws_and_comments(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() {
        if is_pdf_ws(buf[i]) {
            i += 1;
        } else if buf[i] == b'%' {
            i = skip_comment(buf, i);
        } else {
            break;
        }
    }
    i
}

fn skip_literal_string(buf: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < buf.len() && depth > 0 {
        match buf[i] {
            b'\\' => i += 2,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    i.min(buf.len())
}

fn skip_hex_string(buf: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < buf.len() {
        if buf[i] == b'>' {
            return i + 1;
        }
        i += 1;
    }
    buf.len()
}

fn skip_name_token(buf: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < buf.len() && !is_pdf_delim_or_ws(buf[i]) {
        i += 1;
    }
    i
}

fn find_dict_end(buf: &[u8], start: usize) -> Option<usize> {
    if start + 2 > buf.len() || &buf[start..start + 2] != b"<<" {
        return None;
    }
    let mut i = start + 2;
    let mut depth = 1usize;
    while i < buf.len() && depth > 0 {
        match buf[i] {
            b'(' => i = skip_literal_string(buf, i),
            b'%' => i = skip_comment(buf, i),
            b'<' if buf.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'<' => i = skip_hex_string(buf, i),
            b'>' if buf.get(i + 1) == Some(&b'>') => {
                depth -= 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    if depth == 0 { Some(i) } else { None }
}

fn find_array_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < buf.len() && depth > 0 {
        match buf[i] {
            b'(' => i = skip_literal_string(buf, i),
            b'%' => i = skip_comment(buf, i),
            b'<' if buf.get(i + 1) == Some(&b'<') => i += 2,
            b'<' => i = skip_hex_string(buf, i),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth == 0 { Some(i) } else { None }
}

fn extract_leading_dict(buf: &[u8]) -> Option<&[u8]> {
    let start = skip_ws_and_comments(buf, 0);
    let end = find_dict_end(buf, start)?;
    Some(&buf[start..end])
}

fn parse_dict_entries(dict: &[u8]) -> PdfResult<Vec<(&[u8], &[u8])>> {
    if dict.len() < 4 || !dict.starts_with(b"<<") || !dict.ends_with(b">>") {
        return Err(PdfError::Parse("invalid PDF dictionary bounds".into()));
    }
    let inner = &dict[2..dict.len() - 2];
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < inner.len() {
        i = skip_ws_and_comments(inner, i);
        if i >= inner.len() {
            break;
        }
        if inner[i] != b'/' {
            return Err(PdfError::Parse("expected /Key inside PDF dictionary".into()));
        }
        let key_end = skip_name_token(inner, i);
        let key = &inner[i..key_end];
        let val_start = skip_ws_and_comments(inner, key_end);
        let val_end = skip_pdf_value(inner, val_start)?;
        out.push((key, trim_ascii_ws(&inner[val_start..val_end])));
        i = val_end;
    }
    Ok(out)
}

fn skip_pdf_value(buf: &[u8], start: usize) -> PdfResult<usize> {
    if start >= buf.len() {
        return Err(PdfError::Parse("unexpected end of dictionary value".into()));
    }
    match buf[start] {
        b'<' if buf.get(start + 1) == Some(&b'<') => find_dict_end(buf, start)
            .ok_or_else(|| PdfError::Parse("unterminated nested dictionary".into())),
        b'<' => Ok(skip_hex_string(buf, start)),
        b'(' => Ok(skip_literal_string(buf, start)),
        b'[' => find_array_end(buf, start)
            .ok_or_else(|| PdfError::Parse("unterminated array".into())),
        b'/' => Ok(skip_name_token(buf, start)),
        _ => {
            // Check for indirect reference `<num> <gen> R` first!
            if buf[start].is_ascii_digit()
                && let Some((_, _, end_ref)) = match_indirect_ref_at(buf, start)
            {
                return Ok(end_ref);
            }
            let mut i = start;
            while i < buf.len() && !is_pdf_delim_or_ws(buf[i]) {
                i += 1;
            }
            Ok(i)
        }
    }
}

fn dict_get_raw_value<'a>(dict: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let entries = parse_dict_entries(dict).ok()?;
    for (k, v) in entries {
        if k == key {
            return Some(v);
        }
    }
    None
}

fn dict_has_name(dict: &[u8], key: &[u8], expected_name_without_slash: &[u8]) -> bool {
    let Some(val) = dict_get_raw_value(dict, key) else {
        return false;
    };
    if val.starts_with(b"/") {
        let name = &val[1..];
        if name == expected_name_without_slash {
            return true;
        }
    }
    // Also handle array of names like `/Filter [/FlateDecode]`.
    if val.starts_with(b"[") && val.ends_with(b"]") {
        let mut needle = Vec::with_capacity(expected_name_without_slash.len() + 1);
        needle.push(b'/');
        needle.extend_from_slice(expected_name_without_slash);
        if find_subslice(val, &needle).is_some() {
            return true;
        }
    }
    false
}

fn dict_get_indirect_ref(dict: &[u8], key: &[u8]) -> Option<usize> {
    let val = dict_get_raw_value(dict, key)?;
    let (num, _) = parse_leading_indirect_ref(val)?;
    Some(num)
}

fn dict_get_usize(dict: &[u8], key: &[u8]) -> Option<usize> {
    let val = dict_get_raw_value(dict, key)?;
    if parse_leading_indirect_ref(val).is_some() {
        return None;
    }
    let (n, end) = parse_usize_at(val, 0)?;
    if trim_ascii_ws(&val[end..]).is_empty() {
        Some(n)
    } else {
        None
    }
}

fn parse_leading_indirect_ref(buf: &[u8]) -> Option<(usize, usize)> {
    let i = skip_ws_and_comments(buf, 0);
    let (num, gen_num, _) = match_indirect_ref_at(buf, i)?;
    Some((num, gen_num))
}

fn parse_usize_at(buf: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start;
    let mut val: usize = 0;
    let mut any = false;
    while i < buf.len() && buf[i].is_ascii_digit() {
        any = true;
        val = val.checked_mul(10)?.checked_add((buf[i] - b'0') as usize)?;
        i += 1;
    }
    if any { Some((val, i)) } else { None }
}

fn parse_usize_array(buf: &[u8]) -> Vec<usize> {
    let mut nums = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        if buf[i].is_ascii_digit()
            && let Some((n, next)) = parse_usize_at(buf, i)
        {
            nums.push(n);
            i = next;
        } else {
            i += 1;
        }
    }
    nums
}

fn read_be_uint(slice: &[u8]) -> usize {
    let mut v = 0usize;
    for &b in slice {
        v = (v << 8) | (b as usize);
    }
    v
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

fn find_keyword_outside_strings(buf: &[u8], kw: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    while i + kw.len() <= buf.len() {
        match buf[i] {
            b'(' => i = skip_literal_string(buf, i),
            b'%' => i = skip_comment(buf, i),
            b'<' if buf.get(i + 1) != Some(&b'<') => i = skip_hex_string(buf, i),
            _ => {
                if &buf[i..i + kw.len()] == kw {
                    let prev_ok = i == 0 || is_pdf_delim_or_ws(buf[i - 1]);
                    let next_ok =
                        i + kw.len() == buf.len() || is_pdf_delim_or_ws(buf[i + kw.len()]);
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

fn compute_merge_id(total_pages: usize, total_objs: usize, xref_offset: usize) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for b in (total_pages as u64)
        .to_le_bytes()
        .iter()
        .chain(&(total_objs as u64).to_le_bytes())
        .chain(&(xref_offset as u64).to_le_bytes())
    {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 = h2.wrapping_mul(0x100000001b3) ^ u64::from(*b);
    }
    format!("{h1:016X}{h2:016X}")
}
