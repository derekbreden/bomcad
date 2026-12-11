//! Shared scenes (version 4): a header of instances, each placing a mesh asset (a flat scene file
//! named by its SHA-256) with a 3x4 transform and naming and colouring its entries. An instance's
//! asset is mapped into memory (read whole where mapping is not available), checked against its
//! name, and its entries are read from it one at a time.
use crate::payload::{Entry, header};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Where assets are looked for: each directory in `BOMCAD_ASSETS` (colon-separated), then
/// `.cache/meshes/scene-assets` in the scene file's directory and each directory above it.
pub fn asset_dirs(origin: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var("BOMCAD_ASSETS")
        .unwrap_or_default()
        .split(':')
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect();
    if let Some(origin) = origin {
        let start = std::path::absolute(origin).unwrap_or_else(|_| origin.to_path_buf());
        for dir in start.ancestors().skip(1) {
            let candidate = dir.join(".cache/meshes/scene-assets");
            if candidate.is_dir() {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

/// One instance of a shared scene, as its header row states it.
pub(crate) struct Instance {
    /// `instance <n> (<name>)`, for messages.
    pub label: String,
    asset: Option<String>,
    transform: Value,
    /// Its entries' names and colours, in order.
    pub names: Vec<String>,
    pub colors: Vec<Value>,
    /// Its first entry's index among the scene's solids.
    pub first: usize,
}

/// Every instance of a shared scene's `meshes`, and its entries, from the header alone.
pub(crate) fn instances(meshes: &Value) -> Result<Vec<Instance>> {
    let mut out = Vec::new();
    let mut first = 0;
    for (n, node) in meshes.as_array().context("shared scene has no `meshes` list")?.iter().enumerate() {
        let entries = node["entries"].as_array().with_context(|| format!("instance {n} has no `entries`"))?;
        let names = entries
            .iter()
            .map(|e| e["name"].as_str().map(str::to_string).with_context(|| format!("instance {n}: an entry has no name")))
            .collect::<Result<Vec<_>>>()?;
        let colors = entries
            .iter()
            .map(|e| match e["color"].as_array() {
                Some(c) if c.len() > 3 => json!(&c[..3]),
                _ => e["color"].clone(),
            })
            .collect();
        out.push(Instance {
            label: node["name"].as_str().map_or_else(|| format!("instance {n}"), |s| format!("instance {n} ({s})")),
            asset: node["asset"].as_str().map(str::to_string),
            transform: node["transform"].clone(),
            names,
            colors,
            first,
        });
        first += entries.len();
    }
    Ok(out)
}

/// A row-major 3x4 placement: points through it, normals through its inverse transpose, and
/// triangle winding reversed when it mirrors.
pub(crate) struct Placement {
    a: [[f64; 4]; 3],
    co: [[f64; 3]; 3],
    det: f64,
}

impl Placement {
    fn new(frame: &Value) -> Result<Placement> {
        let m = frame.as_array().context("placement is not a list of rows")?;
        ensure!(
            m.len() >= 3 && m[..3].iter().all(|r| r.as_array().is_some_and(|r| r.len() == 4)),
            "placement is not 3 rows of 4 numbers"
        );
        let mut a = [[0.; 4]; 3];
        for r in 0..3 {
            for c in 0..4 {
                a[r][c] = m[r][c].as_f64().context("placement number")?;
                ensure!(a[r][c].is_finite(), "non-finite placement number");
            }
        }
        let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
            + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
        ensure!(det.abs() > 1e-15, "singular placement");
        let co = [
            [a[1][1] * a[2][2] - a[1][2] * a[2][1], a[1][2] * a[2][0] - a[1][0] * a[2][2], a[1][0] * a[2][1] - a[1][1] * a[2][0]],
            [a[0][2] * a[2][1] - a[0][1] * a[2][2], a[0][0] * a[2][2] - a[0][2] * a[2][0], a[0][1] * a[2][0] - a[0][0] * a[2][1]],
            [a[0][1] * a[1][2] - a[0][2] * a[1][1], a[0][2] * a[1][0] - a[0][0] * a[1][2], a[0][0] * a[1][1] - a[0][1] * a[1][0]],
        ];
        Ok(Placement { a, co, det })
    }

    /// Places a solid's positions, normals and winding, in place.
    pub fn place(&self, solid: &mut bomcad_scene::Solid) {
        let Placement { a, co, det } = self;
        for p in &mut solid.positions {
            let q = p.map(f64::from);
            for r in 0..3 {
                let mut n = a[r][3];
                for c in 0..3 {
                    n += a[r][c] * q[c];
                }
                p[r] = n as f32;
            }
        }
        for n in &mut solid.normals {
            let q = n.map(f64::from);
            let mut values = [0.; 3];
            for r in 0..3 {
                for c in 0..3 {
                    values[r] += co[r][c] * q[c] / det;
                }
            }
            let norm = values.iter().map(|v| v * v).sum::<f64>().sqrt().max(f64::MIN_POSITIVE);
            *n = values.map(|v| (v / norm) as f32);
        }
        if *det < 0. {
            for tri in solid.indices.chunks_exact_mut(3) {
                tri.swap(1, 2);
            }
        }
    }
}

/// A file mapped read-only into memory: its pages are the file's, read as they are touched and
/// never copied into the heap.
#[cfg(unix)]
struct Mapped {
    at: *mut std::ffi::c_void,
    len: usize,
}

#[cfg(unix)]
unsafe extern "C" {
    fn mmap(addr: *mut std::ffi::c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
}

#[cfg(unix)]
impl Mapped {
    fn open(file: &std::fs::File, len: usize) -> std::io::Result<Mapped> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const MAP_PRIVATE: i32 = 2;
        let at = unsafe { mmap(std::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, file.as_raw_fd(), 0) };
        if at as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Mapped { at, len })
    }

    fn bytes(&self) -> &[u8] {
        // The mapping lives, read-only, until this is dropped.
        unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len) }
    }
}

#[cfg(unix)]
impl Drop for Mapped {
    fn drop(&mut self) {
        unsafe { munmap(self.at, self.len) };
    }
}

/// An asset's bytes: mapped where the platform maps files, else read.
enum Bytes {
    #[cfg(unix)]
    Mapped(Mapped),
    Read(Vec<u8>),
}

impl Bytes {
    fn open(path: &Path) -> std::io::Result<Bytes> {
        #[cfg(unix)]
        {
            let file = std::fs::File::open(path)?;
            let len = file.metadata()?.len() as usize;
            if len > 0 {
                return Mapped::open(&file, len).map(Bytes::Mapped);
            }
        }
        std::fs::read(path).map(Bytes::Read)
    }

    fn get(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            Bytes::Mapped(m) => m.bytes(),
            Bytes::Read(v) => v,
        }
    }
}

/// An instance's mesh asset, open: its bytes checked against its name, its header read.
pub(crate) struct Asset {
    hash: String,
    bytes: Bytes,
    rows: Vec<Value>,
    start: usize,
    placement: Option<Placement>,
}

impl Instance {
    /// This instance's asset, found in `dirs`, checked against its name unless `verified` holds
    /// it, and its rows matched to this instance's entries.
    pub fn open(&self, dirs: &[PathBuf], verified: &Mutex<HashSet<String>>) -> Result<Asset> {
        let label = &self.label;
        let hash = self.asset.as_deref().with_context(|| format!("{label} has no `asset`"))?;
        let bytes = find(hash, dirs, verified).with_context(|| label.clone())?;
        let (mut object, start) = header(bytes.get()).with_context(|| format!("mesh asset {hash}"))?;
        ensure!(
            matches!(object["v"].as_u64(), Some(2 | 3)),
            "mesh asset {hash} has version {}; assets are flat scene files of version 2 or 3",
            object["v"]
        );
        let Value::Array(rows) = object["meshes"].take() else { bail!("mesh asset {hash} has no `meshes`") };
        ensure!(rows.len() == self.names.len(), "{label} names {} entries but mesh asset {hash} holds {}", self.names.len(), rows.len());
        let placement = match &self.transform {
            Value::Null => None,
            t => Some(Placement::new(t).with_context(|| label.clone())?),
        };
        Ok(Asset { hash: hash.to_string(), bytes, rows, start, placement })
    }
}

impl Asset {
    pub fn hash(&self) -> &str {
        &self.hash
    }

    pub fn bytes(&self) -> &[u8] {
        self.bytes.get()
    }

    /// Where the asset's arrays begin, and how many bytes of them it holds.
    pub fn start(&self) -> u64 {
        self.start as u64
    }

    pub fn data(&self) -> u64 {
        (self.bytes().len() - self.start) as u64
    }

    pub fn placement(&self) -> Option<&Placement> {
        self.placement.as_ref()
    }

    /// Entry `k` of `instance`: the asset's row `k`, named and coloured by the instance.
    pub fn entry(&self, instance: &Instance, k: usize) -> Result<Entry> {
        let mut entry = Entry::deserialize(&self.rows[k])?;
        entry.name = instance.names[k].clone();
        entry.color = Option::<Vec<f64>>::deserialize(&instance.colors[k])?;
        Ok(entry)
    }
}

/// The asset named `hash` from the first of `dirs` that holds it, checked against its name.
fn find(hash: &str, dirs: &[PathBuf], verified: &Mutex<HashSet<String>>) -> Result<Bytes> {
    ensure!(
        hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "mesh asset reference `{hash}` is not a SHA-256 digest"
    );
    for dir in dirs {
        if let Ok(bytes) = Bytes::open(&dir.join(format!("{hash}.mesh"))) {
            let known = verified.lock().unwrap_or_else(|e| e.into_inner()).contains(hash);
            if !known {
                ensure!(crate::digest(bytes.get()) == hash, "mesh asset {hash} in {} does not match its digest", dir.display());
                verified.lock().unwrap_or_else(|e| e.into_inner()).insert(hash.to_string());
            }
            return Ok(bytes);
        }
    }
    let searched = if dirs.is_empty() {
        "no asset directory was found".to_string()
    } else {
        format!("searched {}", dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", "))
    };
    bail!(
        "mesh asset {hash}.mesh is missing ({searched}); put the assets in .cache/meshes/scene-assets \
         beside or above the scene file, or list their directory in BOMCAD_ASSETS"
    )
}
