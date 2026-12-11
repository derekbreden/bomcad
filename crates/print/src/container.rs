//! Containers: a `.gcode.3mf` (a zip of plates, slicer metadata and thumbnails, as Bambu Studio
//! and OrcaSlicer write it) or a plain `.gcode`.
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::Path,
};

/// One sliced plate, as the container lists it, without reading its G-code.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Plate {
    /// The plate's number, from 1.
    pub number: u32,
    /// The zip member holding the plate's G-code; empty for a plain G-code file.
    pub member: String,
    /// Size of the plate's G-code, bytes.
    pub bytes: u64,
    /// The zip member holding the plate's picture, if there is one.
    pub thumbnail: Option<String>,
    /// The slicer's total time for the plate, seconds.
    pub seconds: Option<f64>,
    /// The slicer's total filament weight for the plate, grams.
    pub grams: Option<f64>,
    pub filaments: Vec<StatedFilament>,
    /// The objects on the plate, by name.
    pub objects: Vec<String>,
    /// When the plate's G-code was written into the container (the zip entry's local time).
    pub sliced_at: Option<String>,
    /// The MD5 the container records for the plate's G-code.
    pub gcode_md5: Option<String>,
}

/// A filament the container says a plate uses.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct StatedFilament {
    /// The tool (`T` number) that prints it.
    pub tool: u8,
    pub material: Option<String>,
    pub color: Option<String>,
    pub metres: Option<f64>,
    pub grams: Option<f64>,
}

/// What a sliced file says it was sliced from, so a project can tell a slice is older than its
/// model.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SlicedFrom {
    /// The slicer and version that wrote the file.
    pub application: Option<String>,
    /// The container's creation and modification dates (3MF metadata).
    pub created: Option<String>,
    pub modified: Option<String>,
    pub objects: Vec<SourceObject>,
    /// The model parts stored in the container, with the sizes and CRC-32s its directory records.
    pub meshes: Vec<Member>,
}

/// An object the slice was made from.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SourceObject {
    pub name: String,
    /// The file the object was loaded from, as the slicer recorded it.
    pub source_file: Option<String>,
}

/// A member of the zip container.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Member {
    pub name: String,
    pub bytes: u64,
    pub crc32: u32,
}

/// An opened sliced file: its plates and what it was sliced from.
#[derive(Debug)]
pub struct PrintFile {
    path: std::path::PathBuf,
    archive: bool,
    plates: Vec<Plate>,
    sliced_from: SlicedFrom,
}

type Archive = zip::ZipArchive<File>;

fn text_member(archive: &mut Archive, name: &str, limit: u64) -> Result<Option<String>> {
    let file = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {name} in the container")),
    };
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).with_context(|| format!("reading {name} in the container"))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn plate_number(name: &str) -> Option<u32> {
    name.strip_prefix("Metadata/plate_")?.strip_suffix(".gcode")?.parse().ok()
}

fn iso(time: zip::DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        time.year(),
        time.month(),
        time.day(),
        time.hour(),
        time.minute(),
        time.second()
    )
}

/// The `<metadata name="KEY">VALUE</metadata>` values of a 3MF model part's head.
fn model_metadata(text: &str, key: &str) -> Option<String> {
    let open = format!("<metadata name=\"{key}\">");
    let start = text.find(&open)? + open.len();
    let value = &text[start..start + text[start..].find("</metadata>")?];
    (!value.is_empty()).then(|| value.to_string())
}

fn number(value: Option<&str>) -> Option<f64> {
    value?.trim().parse().ok().filter(|v: &f64| v.is_finite())
}

impl PrintFile {
    /// Opens a `.gcode.3mf` or a plain `.gcode` and lists its plates. Reads the container's
    /// directory and small metadata parts, never the G-code.
    pub fn open(path: &Path) -> Result<PrintFile> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut magic = [0u8; 4];
        let read = file.read(&mut magic).with_context(|| format!("reading {}", path.display()))?;
        file.rewind()?;
        if read == 4 && magic == *b"PK\x03\x04" {
            PrintFile::open_archive(path, file)
        } else {
            let bytes = file.metadata()?.len();
            let mut reader = BufReader::new(file);
            let head = crate::thumbnail::head(&mut reader)?;
            Ok(PrintFile {
                path: path.to_path_buf(),
                archive: false,
                plates: vec![Plate { number: 1, bytes, ..Plate::default() }],
                sliced_from: SlicedFrom { application: head.application, ..SlicedFrom::default() },
            })
        }
    }

    fn open_archive(path: &Path, file: File) -> Result<PrintFile> {
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("{} is not a readable zip container", path.display()))?;
        let names: Vec<String> = archive.file_names().map(|n| n.map(|n| n.into_owned())).collect::<Result<_, _>>()?;
        let mut plates = Vec::new();
        let mut meshes = Vec::new();
        for (index, name) in names.iter().enumerate() {
            if let Some(number) = plate_number(name) {
                let entry = archive.by_index_raw(index)?;
                plates.push(Plate {
                    number,
                    member: name.clone(),
                    bytes: entry.size(),
                    // A zip writer that records no time leaves the DOS epoch, 1980-01-01.
                    sliced_at: entry.last_modified().filter(|t| t.year() > 1980).map(iso),
                    ..Plate::default()
                });
            } else if name.starts_with("3D/") && name.ends_with(".model") {
                let entry = archive.by_index_raw(index)?;
                meshes.push(Member { name: name.clone(), bytes: entry.size(), crc32: entry.crc32() });
            }
        }
        ensure!(
            !plates.is_empty(),
            "{} holds no sliced plate (no Metadata/plate_N.gcode); slice it and export the sliced file (.gcode.3mf)",
            path.display()
        );
        plates.sort_by_key(|p| p.number);
        for plate in &mut plates {
            let picture = format!("Metadata/plate_{}.png", plate.number);
            plate.thumbnail = names.contains(&picture).then_some(picture);
            plate.gcode_md5 =
                text_member(&mut archive, &format!("{}.md5", plate.member), 64)?.map(|s| s.trim().to_string());
        }
        if let Some(info) = text_member(&mut archive, "Metadata/slice_info.config", 1 << 22)? {
            slice_info(&info, &mut plates).context("reading Metadata/slice_info.config")?;
        }
        let mut sliced_from = SlicedFrom { meshes, ..SlicedFrom::default() };
        if let Some(model) = text_member(&mut archive, "3D/3dmodel.model", 1 << 16)? {
            sliced_from.application = model_metadata(&model, "Application");
            sliced_from.created = model_metadata(&model, "CreationDate");
            sliced_from.modified = model_metadata(&model, "ModificationDate");
        }
        if let Some(settings) = text_member(&mut archive, "Metadata/model_settings.config", 1 << 24)? {
            sliced_from.objects = model_settings(&settings).context("reading Metadata/model_settings.config")?;
        }
        Ok(PrintFile { path: path.to_path_buf(), archive: true, plates, sliced_from })
    }

    pub fn plates(&self) -> &[Plate] {
        &self.plates
    }

    pub fn sliced_from(&self) -> &SlicedFrom {
        &self.sliced_from
    }

    pub fn plate(&self, number: u32) -> Result<&Plate> {
        self.plates.iter().find(|p| p.number == number).with_context(|| {
            let numbers: Vec<String> = self.plates.iter().map(|p| p.number.to_string()).collect();
            format!("{} has no plate {number}; its plates are {}", self.path.display(), numbers.join(", "))
        })
    }

    /// The plate's picture as PNG bytes: the container's plate image, or the largest PNG thumbnail
    /// embedded in a plain G-code file's header.
    pub fn thumbnail(&self, number: u32) -> Result<Option<Vec<u8>>> {
        let plate = self.plate(number)?;
        if !self.archive {
            let mut reader = BufReader::new(File::open(&self.path)?);
            return Ok(crate::thumbnail::head(&mut reader)?.png);
        }
        let Some(member) = &plate.thumbnail else { return Ok(None) };
        let mut archive = zip::ZipArchive::new(File::open(&self.path)?)?;
        let mut bytes = Vec::new();
        archive.by_name(member)?.read_to_end(&mut bytes).with_context(|| format!("reading {member}"))?;
        Ok(Some(bytes))
    }

    /// Streams the plate's G-code through `read`, straight out of the container.
    pub(crate) fn with_gcode<T>(
        &self,
        number: u32,
        read: impl FnOnce(&mut dyn BufRead, u64) -> Result<T>,
    ) -> Result<T> {
        let plate = self.plate(number)?;
        let file = File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        if !self.archive {
            return read(&mut BufReader::with_capacity(1 << 20, file), plate.bytes);
        }
        let mut archive = zip::ZipArchive::new(file)?;
        let entry = archive.by_name(&plate.member).with_context(|| format!("opening {}", plate.member))?;
        read(&mut BufReader::with_capacity(1 << 20, entry), plate.bytes)
    }

    pub fn is_archive(&self) -> bool {
        self.archive
    }
}

fn slice_info(text: &str, plates: &mut [Plate]) -> Result<()> {
    let document = roxmltree::Document::parse(text)?;
    for node in document.descendants().filter(|n| n.has_tag_name("plate")) {
        let metadata = |key: &str| {
            node.children()
                .find(|c| c.has_tag_name("metadata") && c.attribute("key") == Some(key))
                .and_then(|c| c.attribute("value"))
        };
        let Some(index) = metadata("index").and_then(|v| v.parse::<u32>().ok()) else { continue };
        let Some(plate) = plates.iter_mut().find(|p| p.number == index) else { continue };
        plate.seconds = number(metadata("prediction")).filter(|s| *s > 0.0);
        plate.grams = number(metadata("weight"));
        for child in node.children().filter(|c| c.is_element()) {
            match child.tag_name().name() {
                "object" if child.attribute("skipped") != Some("true") => {
                    if let Some(name) = child.attribute("name") {
                        plate.objects.push(name.to_string());
                    }
                }
                "filament" => {
                    let Some(id) = child.attribute("id").and_then(|v| v.parse::<u8>().ok()) else { continue };
                    if id == 0 || id > 16 {
                        bail!("filament id {id} is outside 1 to 16");
                    }
                    plate.filaments.push(StatedFilament {
                        tool: id - 1,
                        material: child.attribute("type").map(str::to_string),
                        color: child.attribute("color").map(str::to_string),
                        metres: number(child.attribute("used_m")),
                        grams: number(child.attribute("used_g")),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn model_settings(text: &str) -> Result<Vec<SourceObject>> {
    let document = roxmltree::Document::parse(text)?;
    let value = |node: roxmltree::Node, key: &str| {
        node.children()
            .find(|c| c.has_tag_name("metadata") && c.attribute("key") == Some(key))
            .and_then(|c| c.attribute("value"))
            .map(str::to_string)
    };
    let mut objects = Vec::new();
    for object in document.root_element().children().filter(|n| n.has_tag_name("object")) {
        let Some(name) = value(object, "name") else { continue };
        let source_file =
            object.children().filter(|n| n.has_tag_name("part")).find_map(|part| value(part, "source_file"));
        objects.push(SourceObject { name, source_file });
    }
    Ok(objects)
}
