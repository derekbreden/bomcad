//! A model file read a solid at a time: its digest, header and solid list when it is opened, then
//! each solid decoded into storage the caller reuses, so no more than the solid in hand is held.
//! A scene file (`.mesh`, `.step.mesh`) is read in place, and a shared scene's assets are mapped
//! into memory; a format with no such layout is read whole on first need, then its solids are
//! handed out and let go one by one.
use crate::payload::{Head, Reader, gather, header};
use crate::{LoadOptions, Outline, format_of, load};
use anyhow::{Context, Result};
use bomcad_scene::{Format, Scene, Solid, Units, Up};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A model file opened to be read a solid at a time. Its reads may run on several threads at once.
pub struct Stream {
    path: PathBuf,
    digest: String,
    format: Format,
    kind: Kind,
}

enum Kind {
    Scene(Reader<File>),
    Whole { options: LoadOptions, held: Mutex<Option<Held>> },
}

/// A whole-read file's outline, and those of its solids not yet handed out.
struct Held {
    outline: Outline,
    solids: Vec<Option<Solid>>,
}

/// The SHA-256 of a file's bytes, read a megabyte at a time.
pub fn digest_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer).with_context(|| format!("{}: cannot read", path.display()))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Opens `path`: its digest, and for a scene file its header. No solid is read yet.
pub fn stream(path: &Path, options: &LoadOptions) -> Result<Stream> {
    let format = format_of(path).with_context(|| {
        format!("{}: bomcad reads .mesh, .step.mesh, .glb, .gltf, .stl, .3mf, .obj, .step and .stp files", path.display())
    })?;
    let digest = digest_file(path)?;
    let kind = if format == Format::Payload {
        let file = File::open(path).with_context(|| format!("{}: cannot read", path.display()))?;
        let len = file.metadata().with_context(|| format!("{}: cannot read", path.display()))?.len();
        let (head, start) = read_header(&file, len).with_context(|| format!("{}", path.display()))?;
        Kind::Scene(Reader::new(head, start, len, Some(path), file))
    } else {
        Kind::Whole { options: *options, held: Mutex::new(None) }
    };
    Ok(Stream { path: path.to_owned(), digest, format, kind })
}

/// A scene file's header, read from the file alone, and where its arrays begin.
fn read_header(file: &File, len: u64) -> Result<(Head, usize)> {
    use crate::payload::Source;
    let mut size = [0u8; 4];
    let stated = if len >= 4 {
        file.read_at(0, &mut size)?;
        u32::from_le_bytes(size) as u64
    } else {
        0
    };
    let mut bytes = vec![0u8; (4 + stated).min(len) as usize];
    file.read_at(0, &mut bytes)?;
    let (head, start) = header(&bytes)?;
    Ok((Head::parse(head)?, start))
}

impl Stream {
    /// The SHA-256 of the file's bytes, as `Scene.digest` gives it.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the file holds. A format read whole is read on the first call.
    pub fn outline(&self) -> Result<Outline> {
        match &self.kind {
            Kind::Scene(reader) => Ok(Outline {
                digest: self.digest.clone(),
                format: Format::Payload,
                units: Units::Millimetre,
                up: Up::Z,
                names: reader.head.names.clone(),
                colors: reader.head.colors.clone(),
                meta: reader.head.meta.clone(),
            }),
            Kind::Whole { .. } => self.held(|held| Ok(held.outline.clone())),
        }
    }

    /// Runs of solid indices best read together, as one call each: a shared scene's instance
    /// (one asset), else each solid alone. Runs may be read on different threads.
    pub fn groups(&self) -> Result<Vec<Range<usize>>> {
        match &self.kind {
            Kind::Scene(reader) => Ok(reader.head.groups()),
            Kind::Whole { .. } => self.held(|held| Ok((0..held.solids.len()).map(|i| i..i + 1).collect())),
        }
    }

    /// The solids at `indices` (ascending), each decoded into `solid` in turn, its storage
    /// reused, placed in the world and checked, then handed to `each` with its index. A solid of
    /// a format read whole is handed out once and let go; reading it again reads the file again.
    pub fn read_many(&self, indices: impl IntoIterator<Item = usize>, solid: &mut Solid, each: &mut dyn FnMut(usize, &mut Solid) -> Result<()>) -> Result<()> {
        let path = self.path.display();
        match &self.kind {
            Kind::Scene(reader) => reader.read_many(indices, solid, each).with_context(|| format!("{path}")),
            Kind::Whole { options, .. } => {
                let mut again: Option<Vec<Option<Solid>>> = None;
                for i in indices {
                    let held = self.held(|held| {
                        let count = held.solids.len();
                        let slot = held.solids.get_mut(i).with_context(|| format!("{path}: solid index {i} is out of range ({count} solids)"))?;
                        Ok(slot.take())
                    })?;
                    let read = match held {
                        Some(s) => s,
                        None => {
                            if again.is_none() {
                                again = Some(load(&self.path, options)?.solids.into_iter().map(Some).collect());
                            }
                            again.as_mut().and_then(|a| a.get_mut(i)?.take()).with_context(|| format!("{path}: solid {i} changed in the file"))?
                        }
                    };
                    *solid = read;
                    each(i, solid)?;
                }
                Ok(())
            }
        }
    }

    /// The scene of the solids at `keep` (in that order), or of every solid, read one at a time.
    pub fn scene(&self, keep: Option<&[usize]>) -> Result<Scene> {
        let Outline { format, units, up, names, meta, .. } = self.outline()?;
        let solids = gather(names.len(), keep, |indices, each| self.read_many(indices, &mut Solid::default(), each))
            .with_context(|| format!("{}", self.path.display()))?;
        Ok(Scene { digest: self.digest.clone(), format, units, up, solids, meta })
    }

    /// Solid `i` alone.
    pub fn read(&self, i: usize) -> Result<Solid> {
        let mut solid = Solid::default();
        self.read_many([i], &mut solid, &mut |_, _| Ok(()))?;
        Ok(solid)
    }

    /// `then` on the whole-read file's held solids, reading the file first if need be.
    fn held<T>(&self, then: impl FnOnce(&mut Held) -> Result<T>) -> Result<T> {
        let Kind::Whole { options, held } = &self.kind else { unreachable!("only formats read whole hold solids") };
        let mut held = held.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            let scene = load(&self.path, options)?;
            *held = Some(Held {
                outline: Outline {
                    digest: scene.digest,
                    format: scene.format,
                    units: scene.units,
                    up: scene.up,
                    names: scene.solids.iter().map(|s| s.name.clone()).collect(),
                    colors: scene.solids.iter().map(|s| s.color).collect(),
                    meta: scene.meta,
                },
                solids: scene.solids.into_iter().map(Some).collect(),
            });
        }
        then(held.as_mut().expect("read above"))
    }
}
