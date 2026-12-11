//! A flat scene file written a solid at a time (`crates/io/FORMATS.md`, version 3): each
//! solid's arrays go to a scratch file as they come, and the header is written in front of
//! them at the end, so a scene larger than memory can be written.
use anyhow::{Context, Result};
use bomcad_scene::Solid;
use serde_json::{Map, Value, json};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

pub struct Writer {
    out: PathBuf,
    data: PathBuf,
    arrays: BufWriter<File>,
    at: usize,
    rows: Vec<Value>,
}

impl Writer {
    pub fn new(out: &Path) -> Result<Writer> {
        let data = out.with_extension("arrays");
        let arrays = BufWriter::new(File::create(&data).with_context(|| format!("cannot write {}", data.display()))?);
        Ok(Writer { out: out.to_path_buf(), data, arrays, at: 0, rows: Vec::new() })
    }

    fn push(&mut self, values: impl Iterator<Item = [u8; 4]>) -> Result<[usize; 2]> {
        let start = self.at;
        for v in values {
            self.arrays.write_all(&v)?;
            self.at += 4;
        }
        Ok([start, (self.at - start) / 4])
    }

    /// Adds one solid, its arrays in the order `pos`, `nrm`, `idx`, `fac`, `col`, `uv`.
    pub fn put(&mut self, solid: &Solid) -> Result<()> {
        let pos = self.push(solid.positions.iter().flatten().map(|v| v.to_le_bytes()))?;
        let nrm = self.push(solid.normals.iter().flatten().map(|v| v.to_le_bytes()))?;
        let idx = self.push(solid.indices.iter().map(|v| v.to_le_bytes()))?;
        let fac = self.push(solid.faces.iter().flatten().map(|v| v.to_le_bytes()))?;
        let mut row = json!({"name": solid.name, "color": solid.color, "pos": pos, "nrm": nrm, "idx": idx, "fac": fac});
        if let Some(colors) = &solid.colors {
            row["col"] = json!(self.push(colors.iter().flatten().map(|v| v.to_le_bytes()))?);
        }
        if let Some(uv) = &solid.uv {
            row["uv"] = json!(self.push(uv.iter().flatten().map(|v| v.to_le_bytes()))?);
        }
        if let Some(sources) = &solid.face_sources {
            row["face_sources"] = json!(sources);
        }
        if !solid.features.is_empty() {
            row["features"] = json!(solid.features);
        }
        self.rows.push(row);
        Ok(())
    }

    /// Writes the file: the header with `meta`'s keys, then the arrays.
    pub fn finish(mut self, meta: Map<String, Value>) -> Result<()> {
        self.arrays.flush()?;
        drop(self.arrays);
        let mut head = meta;
        head.insert("v".into(), json!(3));
        head.insert("meshes".into(), Value::Array(self.rows));
        let mut text = serde_json::to_vec(&Value::Object(head))?;
        while text.len() % 4 != 0 {
            text.push(b' ');
        }
        let partial = self.out.with_extension("partial");
        let mut file = BufWriter::new(File::create(&partial)?);
        file.write_all(&u32::try_from(text.len()).context("header longer than 4 GiB")?.to_le_bytes())?;
        file.write_all(&text)?;
        std::io::copy(&mut File::open(&self.data)?, &mut file)?;
        file.flush()?;
        drop(file);
        std::fs::remove_file(&self.data)?;
        std::fs::rename(partial, &self.out)?;
        Ok(())
    }
}
