//! The flat scene file: a u32 little-endian header length, a JSON header, then little-endian
//! f32/u32 arrays addressed by byte offset and element count. `Reader` reads one solid at a time
//! from such a file, or from a shared scene's assets (`shared.rs`); every whole-file read is built
//! on it.
use crate::shared::{self, Asset, Instance};
use anyhow::{Context, Result, bail, ensure};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Versions of the flat layout this reader decodes. Version 4 is the shared scene (`shared.rs`).
pub const VERSIONS: [u64; 2] = [2, 3];
pub const WRITE_VERSION: u64 = 3;

#[derive(Deserialize)]
pub(crate) struct Entry {
    pub name: String,
    pub color: Option<Vec<f64>>,
    pos: [usize; 2],
    nrm: [usize; 2],
    idx: [usize; 2],
    fac: [usize; 2],
    col: Option<[usize; 2]>,
    uv: Option<[usize; 2]>,
    face_sources: Option<Value>,
    #[serde(default)]
    features: Vec<Value>,
}

/// The JSON header and the offset where the arrays begin.
pub fn header(bytes: &[u8]) -> Result<(Value, usize)> {
    ensure!(bytes.len() >= 4, "truncated header: the file is shorter than its 4-byte length");
    let size = u32::from_le_bytes(bytes[..4].try_into()?) as usize;
    let end = size.checked_add(4).context("header length overflow")?;
    let text = bytes.get(4..end).with_context(|| {
        format!("truncated header: it states {size} bytes but the file holds {}", bytes.len() - 4)
    })?;
    let head: Value = serde_json::from_slice(text).context("header is not JSON")?;
    ensure!(head.is_object(), "header is not a JSON object");
    ensure!(end % 4 == 0, "header length {size} is not a multiple of 4");
    Ok((head, end))
}

fn version(head: &Value) -> Result<u64> {
    let version = head["v"].as_u64().context("header has no version `v`")?;
    ensure!(version == 4 || VERSIONS.contains(&version), "unsupported version {version}; this reader knows 2, 3 and 4");
    Ok(version)
}

/// Where a flat scene file's bytes are read from: memory, or a file read in place.
pub(crate) trait Source: Sync {
    /// Fills `out` with the bytes at `at`.
    fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<()>;
}

impl Source for [u8] {
    fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<()> {
        let at = usize::try_from(at).map_err(|_| std::io::ErrorKind::UnexpectedEof)?;
        let bytes = at.checked_add(out.len()).and_then(|end| self.get(at..end)).ok_or(std::io::ErrorKind::UnexpectedEof)?;
        out.copy_from_slice(bytes);
        Ok(())
    }
}

impl<T: Source + ?Sized> Source for &T {
    fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<()> {
        (**self).read_at(at, out)
    }
}

impl Source for std::fs::File {
    #[cfg(unix)]
    fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, out, at)
    }

    #[cfg(windows)]
    fn read_at(&self, mut at: u64, mut out: &mut [u8]) -> std::io::Result<()> {
        while !out.is_empty() {
            match std::os::windows::fs::FileExt::seek_read(self, out, at)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => {
                    out = &mut out[n..];
                    at += n as u64;
                }
            }
        }
        Ok(())
    }

    /// Elsewhere (a browser build) there is no positioned read: seek, then read.
    #[cfg(not(any(unix, windows)))]
    fn read_at(&self, at: u64, out: &mut [u8]) -> std::io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = self;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(out)
    }
}

/// A scene file's header, read: its solids' names and stated colours, its other keys, and how
/// each solid is found.
pub(crate) struct Head {
    pub names: Vec<String>,
    pub colors: Vec<Option<[f64; 3]>>,
    pub meta: Value,
    layout: Layout,
}

enum Layout {
    /// Versions 2 and 3: one header row per solid, its arrays in the data after the header.
    Flat { rows: Vec<Value> },
    /// Version 4: instances placing mesh assets; no data of its own.
    Shared { instances: Vec<Instance> },
}

/// A colour as a header states it: its first three components, when they are finite numbers.
pub(crate) fn stated_color(c: &Value) -> Option<[f64; 3]> {
    let c = c.as_array()?;
    let rgb: Vec<f64> = c.iter().take(3).map(Value::as_f64).collect::<Option<_>>()?;
    (rgb.len() == 3 && rgb.iter().all(|v| v.is_finite())).then(|| [rgb[0], rgb[1], rgb[2]])
}

impl Head {
    pub fn parse(head: Value) -> Result<Head> {
        let version = version(&head)?;
        let Value::Object(mut meta) = head else { unreachable!("`header` returns objects") };
        let rows = meta.remove("meshes");
        meta.remove("v");
        let meta = Value::Object(meta);
        if version == 4 {
            let instances = shared::instances(rows.as_ref().unwrap_or(&Value::Null))?;
            let names = instances.iter().flat_map(|i| i.names.iter().cloned()).collect();
            let colors = instances.iter().flat_map(|i| i.colors.iter().map(stated_color)).collect();
            return Ok(Head { names, colors, meta, layout: Layout::Shared { instances } });
        }
        let Some(Value::Array(rows)) = rows else {
            bail!(if rows.is_none() { "header has no `meshes`" } else { "header `meshes` is not a list" })
        };
        let names = rows
            .iter()
            .enumerate()
            .map(|(i, r)| r["name"].as_str().map(str::to_string).with_context(|| format!("mesh {i} has no name")))
            .collect::<Result<_>>()?;
        let colors = rows.iter().map(|r| stated_color(&r["color"])).collect();
        Ok(Head { names, colors, meta, layout: Layout::Flat { rows } })
    }

    /// Runs of solids read together: a shared scene's instance (one asset), else each solid.
    pub fn groups(&self) -> Vec<std::ops::Range<usize>> {
        match &self.layout {
            Layout::Flat { rows } => (0..rows.len()).map(|i| i..i + 1).collect(),
            Layout::Shared { instances } => instances.iter().map(|i| i.first..i.first + i.names.len()).collect(),
        }
    }
}

/// Reads a scene file's solids one at a time, from its own data (versions 2 and 3) or from the
/// assets its instances place (version 4). Every solid read is checked as any reader's is.
pub(crate) struct Reader<S> {
    pub head: Head,
    /// Where the arrays begin, and how many bytes of them the file holds.
    start: u64,
    data: u64,
    dirs: Vec<PathBuf>,
    /// Assets whose bytes have been found to hash to their names.
    verified: Mutex<HashSet<String>>,
    source: S,
}

impl<S: Source> Reader<S> {
    /// A reader over `source`, `len` bytes long, whose header is `head` with the arrays at
    /// `start`. `origin` is the file's path, from which a shared scene's assets are found.
    pub fn new(head: Head, start: usize, len: u64, origin: Option<&Path>, source: S) -> Reader<S> {
        let dirs = match head.layout {
            Layout::Shared { .. } => shared::asset_dirs(origin),
            Layout::Flat { .. } => Vec::new(),
        };
        Reader { head, start: start as u64, data: len.saturating_sub(start as u64), dirs, verified: Mutex::default(), source }
    }

    /// The solids at `indices` (ascending), each read into `solid` in turn and handed to `each`
    /// with its index. A shared scene opens each asset once for a run of its entries.
    pub fn read_many(&self, indices: impl IntoIterator<Item = usize>, solid: &mut Solid, each: &mut dyn FnMut(usize, &mut Solid) -> Result<()>) -> Result<()> {
        let count = self.head.names.len();
        match &self.head.layout {
            Layout::Flat { rows } => {
                for i in indices {
                    let row = rows.get(i).with_context(|| format!("solid index {i} is out of range ({count} solids)"))?;
                    let entry = Entry::deserialize(row).with_context(|| format!("mesh {i}"))?;
                    read_row(&self.source, self.start, self.data, entry, None, solid).with_context(|| format!("mesh {i}"))?;
                    each(i, solid)?;
                }
            }
            Layout::Shared { instances } => {
                let mut open: Option<(usize, Asset)> = None;
                for i in indices {
                    ensure!(i < count, "solid index {i} is out of range ({count} solids)");
                    let n = instances.partition_point(|inst| inst.first + inst.names.len() <= i);
                    let instance = &instances[n];
                    if open.as_ref().is_none_or(|(m, _)| *m != n) {
                        drop(open.take());
                        open = Some((n, instance.open(&self.dirs, &self.verified)?));
                    }
                    let (_, asset) = open.as_ref().expect("opened above");
                    let entry = asset.entry(instance, i - instance.first).with_context(|| format!("mesh {i}"))?;
                    read_row(asset.bytes(), asset.start(), asset.data(), entry, asset.placement(), solid)
                        .with_context(|| format!("{}: mesh asset {}", instance.label, asset.hash()))
                        .with_context(|| format!("mesh {i}"))?;
                    each(i, solid)?;
                }
            }
        }
        Ok(())
    }
}

/// The solids at `keep` (in that order, repeats allowed), or every solid of `count`, read by
/// `read`, which is given the indices to read in ascending order, each once.
pub(crate) fn gather(
    count: usize,
    keep: Option<&[usize]>,
    read: impl FnOnce(&mut dyn Iterator<Item = usize>, &mut dyn FnMut(usize, &mut Solid) -> Result<()>) -> Result<()>,
) -> Result<Vec<Solid>> {
    let Some(keep) = keep else {
        let mut solids = Vec::with_capacity(count);
        read(&mut (0..count), &mut |_, s| {
            solids.push(std::mem::take(s));
            Ok(())
        })?;
        return Ok(solids);
    };
    if let Some(&bad) = keep.iter().find(|&&k| k >= count) {
        bail!("solid index {bad} is out of range ({count} solids)");
    }
    let mut sorted = keep.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut read_solids: Vec<Option<Solid>> = Vec::with_capacity(sorted.len());
    read(&mut sorted.iter().copied(), &mut |_, s| {
        read_solids.push(Some(std::mem::take(s)));
        Ok(())
    })?;
    let mut uses = vec![0usize; sorted.len()];
    for k in keep {
        uses[sorted.binary_search(k).expect("sorted from keep")] += 1;
    }
    Ok(keep
        .iter()
        .map(|k| {
            let at = sorted.binary_search(k).expect("sorted from keep");
            uses[at] -= 1;
            if uses[at] > 0 { read_solids[at].clone() } else { read_solids[at].take() }.expect("each solid is read once")
        })
        .collect())
}

pub fn decode(bytes: &[u8], origin: Option<&Path>) -> Result<Scene> {
    decode_selected(bytes, origin, None)
}

/// The solids at `keep` (in that order), or every solid. Only the kept rows' arrays are read, and
/// for a shared scene only the assets they come from.
pub fn decode_selected(bytes: &[u8], origin: Option<&Path>, keep: Option<&[usize]>) -> Result<Scene> {
    let (head, start) = header(bytes)?;
    let reader = Reader::new(Head::parse(head)?, start, bytes.len() as u64, origin, bytes);
    let solids = gather(reader.head.names.len(), keep, |indices, each| reader.read_many(indices, &mut Solid::default(), each))?;
    Ok(Scene { digest: String::new(), format: Format::Payload, units: Units::Millimetre, up: Up::Z, solids, meta: reader.head.meta })
}

/// `[offset, count]` checked against the data: its byte offset in it and its length in bytes.
fn span([offset, count]: [usize; 2], data: u64, what: &str) -> Result<(u64, usize)> {
    ensure!(offset % 4 == 0, "array `{what}` starts at byte {offset}, not a multiple of 4");
    let end = count.checked_mul(4).and_then(|n| offset.checked_add(n)).context("array length overflow")?;
    ensure!(end as u64 <= data, "array `{what}` ends at byte {end} past the end of the data ({data} bytes)");
    Ok((offset as u64, count * 4))
}

/// Plain little-endian words: types whose every byte pattern is a value.
trait Words: Copy + Default {}
impl Words for u32 {}
impl Words for [u32; 2] {}
impl Words for [f32; 2] {}
impl Words for [f32; 3] {}

/// `dst` resized to `count` items and filled with the array's bytes, read straight into it.
fn fill<T: Words>(dst: &mut Vec<T>, source: &(impl Source + ?Sized), start: u64, data: u64, range: [usize; 2], per: usize, what: &str) -> Result<()> {
    let (at, len) = span(range, data, what)?;
    dst.clear();
    dst.resize(range[1] / per, T::default());
    // `T` is made only of 4-byte words with no invalid bit patterns, so its storage can be filled
    // as bytes; `len` is the bytes `range[1] / per` items hold, as `count % per == 0` was checked.
    let bytes = unsafe { std::slice::from_raw_parts_mut(dst.as_mut_ptr().cast::<u8>(), dst.len() * std::mem::size_of::<T>()) };
    debug_assert_eq!(bytes.len(), len);
    source
        .read_at(start + at, bytes)
        .with_context(|| format!("array `{what}` ends at byte {} past the end of the data ({data} bytes)", at as usize + len))?;
    if cfg!(target_endian = "big") {
        for word in bytes.chunks_exact_mut(4) {
            word.reverse();
        }
    }
    Ok(())
}

/// One header row's solid read into `solid` (its arrays' storage reused), placed by `placement`,
/// and checked.
fn read_row(source: &(impl Source + ?Sized), start: u64, data: u64, e: Entry, placement: Option<&shared::Placement>, solid: &mut Solid) -> Result<()> {
    let name = e.name;
    let ctx = || format!("({name})");
    ensure!(e.pos[1] % 3 == 0, "`pos` count is not a multiple of 3 {}", ctx());
    ensure!(e.idx[1] % 3 == 0, "`idx` count is not a multiple of 3 {}", ctx());
    ensure!(e.fac[1] % 2 == 0, "`fac` count is not a multiple of 2 {}", ctx());
    ensure!(e.nrm[1] == e.pos[1], "`nrm` count differs from `pos` count {}", ctx());
    fill(&mut solid.positions, source, start, data, e.pos, 3, "pos")?;
    fill(&mut solid.normals, source, start, data, e.nrm, 3, "nrm")?;
    match e.col {
        None => solid.colors = None,
        Some(range) => {
            ensure!(range[1] == e.pos[1], "`col` count differs from `pos` count {}", ctx());
            fill(solid.colors.get_or_insert_default(), source, start, data, range, 3, "col")?;
        }
    }
    match e.uv {
        None => solid.uv = None,
        Some(range) => {
            ensure!(range[1] == solid.positions.len() * 2, "`uv` count is not two per vertex {}", ctx());
            fill(solid.uv.get_or_insert_default(), source, start, data, range, 2, "uv")?;
        }
    }
    fill(&mut solid.indices, source, start, data, e.idx, 1, "idx")?;
    fill(&mut solid.faces, source, start, data, e.fac, 2, "fac")?;
    solid.face_sources = match e.face_sources {
        None | Some(Value::Null) => None,
        Some(Value::Array(groups)) => Some(
            groups
                .into_iter()
                .enumerate()
                .map(|(f, group)| match group {
                    Value::Array(records) if records.iter().all(|r| r.is_null() || r.is_object()) => Ok(records),
                    _ => bail!("`face_sources[{f}]` is not a list of records {}", ctx()),
                })
                .collect::<Result<Vec<_>>>()?,
        ),
        Some(_) => bail!("`face_sources` is not a list {}", ctx()),
    };
    solid.color = match e.color {
        None => None,
        Some(c) if c.len() == 3 || c.len() == 4 => {
            ensure!(c.iter().all(|v| v.is_finite()), "non-finite `color` {}", ctx());
            Some([c[0], c[1], c[2]])
        }
        Some(c) => bail!("`color` has {} components {}", c.len(), ctx()),
    };
    solid.features = e.features;
    solid.name = name;
    if let Some(placement) = placement {
        placement.place(solid);
    }
    crate::one_color(solid);
    crate::check(solid)
}

/// Version 3: the scene's `meta` keys, then `v` and `meshes`; arrays in solid order, each solid's
/// `pos`, `nrm`, `idx`, `fac`, then `col` and `uv` when present.
pub fn write(scene: &Scene) -> Result<Vec<u8>> {
    let mut head = match &scene.meta {
        Value::Object(map) => map.clone(),
        Value::Null => Map::new(),
        _ => bail!("scene meta is not a JSON object"),
    };
    let mut blob: Vec<u8> = Vec::new();
    let mut rows = Vec::with_capacity(scene.solids.len());
    for solid in &scene.solids {
        crate::check(solid)?;
        let mut push = |values: &mut dyn Iterator<Item = [u8; 4]>| -> [usize; 2] {
            let at = blob.len();
            for v in values {
                blob.extend_from_slice(&v);
            }
            [at, (blob.len() - at) / 4]
        };
        let pos = push(&mut solid.positions.iter().flatten().map(|v| v.to_le_bytes()));
        let nrm = push(&mut solid.normals.iter().flatten().map(|v| v.to_le_bytes()));
        let idx = push(&mut solid.indices.iter().map(|v| v.to_le_bytes()));
        let fac = push(&mut solid.faces.iter().flatten().map(|v| v.to_le_bytes()));
        let mut row = json!({"name": solid.name, "color": solid.color, "pos": pos, "nrm": nrm, "idx": idx, "fac": fac});
        if let Some(colors) = &solid.colors {
            row["col"] = json!(push(&mut colors.iter().flatten().map(|v| v.to_le_bytes())));
        }
        if let Some(uv) = &solid.uv {
            row["uv"] = json!(push(&mut uv.iter().flatten().map(|v| v.to_le_bytes())));
        }
        if let Some(sources) = &solid.face_sources {
            row["face_sources"] = json!(sources);
        }
        if !solid.features.is_empty() {
            row["features"] = json!(solid.features);
        }
        rows.push(row);
    }
    head.insert("v".into(), json!(WRITE_VERSION));
    head.insert("meshes".into(), Value::Array(rows));
    encode(&Value::Object(head), &blob)
}

/// Header length, header padded with spaces to a multiple of 4, then the arrays.
pub fn encode(head: &Value, blob: &[u8]) -> Result<Vec<u8>> {
    let mut text = serde_json::to_vec(head)?;
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let size = u32::try_from(text.len()).context("header longer than 4 GiB")?;
    let mut out = Vec::with_capacity(4 + text.len() + blob.len());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend(text);
    out.extend_from_slice(blob);
    Ok(out)
}
