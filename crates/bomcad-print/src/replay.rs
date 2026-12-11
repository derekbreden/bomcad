use crate::types::{PrintPlayback, PrintRoad, RoadKind, TrackSample};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use flate2::read::GzDecoder;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// Safety cap for decompressed JSON replay envelopes (128 MiB).
const MAX_ENVELOPE_BYTES: u64 = 128 * 1024 * 1024;
/// Safety cap for decompressed binary streams inside a replay (256 MiB).
const MAX_STREAM_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum number of synthesized track samples when decoding `detail` payloads.
const MAX_DETAIL_TRACK_SAMPLES: usize = 8_000;

/// Lightweight summary extracted from a replay envelope without decoding binary payloads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayHeader {
    pub total_seconds: f32,
    pub first_layer: u32,
    pub last_layer: u32,
    pub bed_width: f32,
    pub bed_depth: f32,
}

#[derive(Debug, Deserialize)]
struct RawReplayHeader {
    #[serde(default = "default_bed")]
    bed: [f32; 2],
    #[serde(default)]
    seconds: f32,
    #[serde(default)]
    selected_layers: Option<[u32; 2]>,
}

#[derive(Debug, Deserialize)]
struct RawReplay {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    source: String,
    #[serde(default)]
    gcode_sha256: String,
    #[serde(default = "default_bed")]
    bed: [f32; 2],
    #[serde(default)]
    origin: Option<[f32; 3]>,
    #[serde(default = "default_speed")]
    speed: f32,
    #[serde(default)]
    seconds: f32,
    #[serde(default)]
    selected_layers: Option<[u32; 2]>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    sampled: Option<RawSampled>,
    #[serde(default)]
    detail: Option<RawDetail>,
}

#[derive(Debug, Deserialize)]
struct RawSampled {
    #[serde(default)]
    interval: f32,
    #[serde(default)]
    track: String,
    #[serde(default)]
    roads: String,
    #[serde(default)]
    road_kinds: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawDetail {
    #[serde(default)]
    positions: String,
    #[serde(default)]
    kinematics: String,
    #[serde(default)]
    layers: String,
    #[serde(default)]
    flags: String,
    #[serde(default)]
    dimensions: String,
    #[serde(default)]
    feature_ids: String,
}

fn default_version() -> u32 {
    1
}

fn default_bed() -> [f32; 2] {
    [256.0, 256.0]
}

fn default_speed() -> f32 {
    30.0
}

fn is_gzip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// Map a slicer feature name to its semantic `RoadKind`.
pub fn road_kind_from_feature(feature: &str) -> RoadKind {
    let trimmed = feature.trim();
    if trimmed.eq_ignore_ascii_case("support interface")
        || trimmed.eq_ignore_ascii_case("support-interface")
    {
        return RoadKind::SupportInterface;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("support") {
        if lower.contains("interface") {
            return RoadKind::SupportInterface;
        }
        return RoadKind::Support;
    }
    if lower == "internal bridge" {
        return RoadKind::Model;
    }
    if lower == "bridge" || lower == "bridge infill" {
        return RoadKind::Bridge;
    }
    RoadKind::Model
}

/// Compute exact `[min, max]` bounding box over all deposited roads (falling back to track).
pub fn compute_bounds(roads: &[PrintRoad], track: &[TrackSample]) -> ([f32; 3], [f32; 3]) {
    fn include_point(
        bmin: &mut [f32; 3],
        bmax: &mut [f32; 3],
        any: &mut bool,
        x: f32,
        y: f32,
        z: f32,
    ) {
        if x.is_finite() && y.is_finite() && z.is_finite() {
            if x < bmin[0] {
                bmin[0] = x;
            }
            if y < bmin[1] {
                bmin[1] = y;
            }
            if z < bmin[2] {
                bmin[2] = z;
            }
            if x > bmax[0] {
                bmax[0] = x;
            }
            if y > bmax[1] {
                bmax[1] = y;
            }
            if z > bmax[2] {
                bmax[2] = z;
            }
            *any = true;
        }
    }

    let mut bmin = [f32::INFINITY; 3];
    let mut bmax = [f32::NEG_INFINITY; 3];
    let mut any = false;

    for road in roads {
        include_point(&mut bmin, &mut bmax, &mut any, road.ax, road.ay, road.az);
        include_point(&mut bmin, &mut bmax, &mut any, road.bx, road.by, road.bz);
    }

    if !any {
        for sample in track {
            include_point(&mut bmin, &mut bmax, &mut any, sample.x, sample.y, sample.z);
        }
    }

    if !any {
        ([0.0, 0.0, 0.0], [0.0, 0.0, 0.0])
    } else {
        (bmin, bmax)
    }
}

/// Smoothly interpolate the printhead track state at `time_seconds`.
pub fn interpolate_track(
    track: &[TrackSample],
    sample_interval: f32,
    total_seconds: f32,
    time_seconds: f32,
) -> Option<TrackSample> {
    if track.is_empty() {
        return None;
    }
    if track.len() == 1 {
        return Some(track[0]);
    }

    let max_idx = (track.len() - 1) as f32;
    let clamped_t = if total_seconds.is_finite() && total_seconds > 0.0 {
        time_seconds.clamp(0.0, total_seconds)
    } else {
        time_seconds.max(0.0)
    };

    let fidx = if sample_interval.is_finite() && sample_interval > 0.0 {
        (clamped_t / sample_interval).clamp(0.0, max_idx)
    } else if total_seconds.is_finite() && total_seconds > 0.0 {
        ((clamped_t / total_seconds) * max_idx).clamp(0.0, max_idx)
    } else {
        0.0
    };

    let i0 = (fidx.floor() as usize).min(track.len() - 1);
    let i1 = (i0 + 1).min(track.len() - 1);
    let frac = (fidx - i0 as f32).clamp(0.0, 1.0);

    let a = track[i0];
    let b = track[i1];
    let lerp = |u: f32, v: f32| u + (v - u) * frac;
    let dep = (a.deposited as f64 + (b.deposited as f64 - a.deposited as f64) * frac as f64)
        .round()
        .clamp(0.0, u32::MAX as f64) as u32;

    Some(TrackSample {
        x: lerp(a.x, b.x),
        y: lerp(a.y, b.y),
        z: lerp(a.z, b.z),
        speed: lerp(a.speed, b.speed),
        layer: if frac >= 0.999 { b.layer } else { a.layer },
        feature_id: if frac >= 0.999 {
            b.feature_id
        } else {
            a.feature_id
        },
        deposited: dep,
    })
}

/// Peek only lightweight header metadata from a `.json.gz` or `.json` replay file.
///
/// Uses streaming JSON deserialization so multi-megabyte base64 `sampled` payloads
/// are skipped without allocating strings.
pub fn peek_replay_header(path: &Path) -> Result<ReplayHeader> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut magic = [0u8; 2];
    let n = file.read(&mut magic)?;
    drop(file);

    let file = File::open(path).with_context(|| format!("re-opening {}", path.display()))?;
    let raw: RawReplayHeader = if n == 2 && is_gzip_magic(&magic) {
        let decoder = GzDecoder::new(BufReader::new(file));
        let limited = decoder.take(MAX_ENVELOPE_BYTES);
        serde_json::from_reader(BufReader::new(limited))
            .with_context(|| format!("parsing gzipped replay header {}", path.display()))?
    } else {
        let limited = file.take(MAX_ENVELOPE_BYTES);
        serde_json::from_reader(BufReader::new(limited))
            .with_context(|| format!("parsing replay header {}", path.display()))?
    };

    let bed_w = if raw.bed[0].is_finite() && raw.bed[0] > 0.0 {
        raw.bed[0]
    } else {
        256.0
    };
    let bed_d = if raw.bed[1].is_finite() && raw.bed[1] > 0.0 {
        raw.bed[1]
    } else {
        256.0
    };
    let (first_layer, last_layer) = match raw.selected_layers {
        Some([a, b]) => (a.min(b), a.max(b)),
        None => (0, 0),
    };
    let total_seconds = if raw.seconds.is_finite() && raw.seconds >= 0.0 {
        raw.seconds
    } else {
        0.0
    };

    Ok(ReplayHeader {
        total_seconds,
        first_layer,
        last_layer,
        bed_width: bed_w,
        bed_depth: bed_d,
    })
}

/// Decode a precomputed print playback file (`.json.gz` or raw `.json`).
pub fn decode_replay_file(path: &Path) -> Result<PrintPlayback> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let fallback_id = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(strip_replay_ext)
        .unwrap_or("replay");
    decode_replay_bytes(&bytes, fallback_id)
}

/// Decode raw bytes of a `.json.gz` or uncompressed `.json` print playback.
pub fn decode_replay_bytes(bytes: &[u8], fallback_id: &str) -> Result<PrintPlayback> {
    if is_gzip_magic(bytes) {
        let mut decoder = GzDecoder::new(bytes).take(MAX_ENVELOPE_BYTES + 1);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .context("decompressing gzipped replay JSON")?;
        ensure!(
            (out.len() as u64) <= MAX_ENVELOPE_BYTES,
            "replay JSON exceeds {} byte safety limit",
            MAX_ENVELOPE_BYTES
        );
        let text = String::from_utf8(out).context("replay JSON is not valid UTF-8")?;
        decode_replay_json(&text, fallback_id)
    } else {
        let text = std::str::from_utf8(bytes).context("replay JSON is not valid UTF-8")?;
        decode_replay_json(text, fallback_id)
    }
}

/// Decode an uncompressed replay JSON string into a [`PrintPlayback`].
pub fn decode_replay_json(json_str: &str, fallback_id: &str) -> Result<PrintPlayback> {
    let raw: RawReplay = serde_json::from_str(json_str).context("parsing replay JSON")?;
    ensure!(
        raw.version == 1,
        "unsupported print playback version: {}",
        raw.version
    );

    let bed_width = if raw.bed[0].is_finite() && raw.bed[0] > 0.0 {
        raw.bed[0]
    } else {
        256.0
    };
    let bed_depth = if raw.bed[1].is_finite() && raw.bed[1] > 0.0 {
        raw.bed[1]
    } else {
        256.0
    };
    let origin = raw
        .origin
        .filter(|o| o.iter().all(|v| v.is_finite()))
        .unwrap_or([bed_width / 2.0, bed_depth / 2.0, 0.0]);
    let default_speed = if raw.speed.is_finite() && raw.speed > 0.0 {
        raw.speed
    } else {
        30.0
    };
    let mut total_seconds = if raw.seconds.is_finite() && raw.seconds >= 0.0 {
        raw.seconds
    } else {
        0.0
    };

    let (mut roads, track, mut sample_interval) = if let Some(sampled) = raw.sampled.as_ref() {
        let track_bytes = decode_base64_maybe_gzip(&sampled.track)
            .context("decoding sampled.track stream")?;
        let track = decode_sampled_track(&track_bytes)?;

        let road_bytes = decode_base64_maybe_gzip(&sampled.roads)
            .context("decoding sampled.roads stream")?;
        let road_kinds_bytes = match sampled.road_kinds.as_deref() {
            Some(encoded) if !encoded.trim().is_empty() => Some(
                decode_base64_maybe_gzip(encoded)
                    .context("decoding sampled.road_kinds stream")?,
            ),
            _ => None,
        };
        let roads = decode_sampled_roads(&road_bytes, road_kinds_bytes.as_deref())?;
        let interval = if sampled.interval.is_finite() && sampled.interval > 0.0 {
            sampled.interval
        } else if track.len() > 1 && total_seconds > 0.0 {
            total_seconds / (track.len() - 1) as f32
        } else {
            0.0
        };
        (roads, track, interval)
    } else if let Some(detail) = raw.detail.as_ref() {
        let (roads, track, interval, inferred_seconds) =
            decode_detail(detail, &raw.features, total_seconds)?;
        if total_seconds <= 0.0 {
            total_seconds = inferred_seconds;
        }
        (roads, track, interval)
    } else {
        bail!("replay JSON contains neither `sampled` nor `detail` data");
    };

    if sample_interval <= 0.0 && track.len() > 1 && total_seconds > 0.0 {
        sample_interval = total_seconds / (track.len() - 1) as f32;
    }

    let (first_layer, last_layer) = derive_layer_bounds(raw.selected_layers, &track, &roads);

    // For sampled payloads, roads don't store a layer field directly; sweep the
    // monotonic `track.deposited` cursor once to assign every road's layer.
    if raw.sampled.is_some() {
        assign_road_layers(&mut roads, &track, first_layer, last_layer);
    }

    let (bounds_min, bounds_max) = compute_bounds(&roads, &track);

    let source_name = if raw.source.trim().is_empty() {
        fallback_id.to_string()
    } else {
        raw.source.clone()
    };
    let title = strip_slice_ext(&source_name).to_string();

    Ok(PrintPlayback {
        id: fallback_id.to_string(),
        title,
        source_name,
        gcode_sha256: raw.gcode_sha256,
        bed_width,
        bed_depth,
        origin,
        default_speed,
        total_seconds,
        sample_interval,
        first_layer,
        last_layer,
        features: raw.features,
        roads,
        track,
        bounds_min,
        bounds_max,
        filament_grams: None,
        process: BTreeMap::new(),
        resolved_project_path: None,
        resolved_slice_path: None,
        resolved_stl_paths: Vec::new(),
        archive_download_url: None,
    })
}

fn decode_base64_maybe_gzip(encoded: &str) -> Result<Vec<u8>> {
    let trimmed = encoded.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let decoded = if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        let compact: String = trimmed
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        BASE64_STANDARD
            .decode(compact.as_bytes())
            .context("invalid base64 payload")?
    } else {
        BASE64_STANDARD
            .decode(trimmed.as_bytes())
            .context("invalid base64 payload")?
    };

    if is_gzip_magic(&decoded) {
        let mut decoder = GzDecoder::new(decoded.as_slice()).take(MAX_STREAM_BYTES + 1);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .context("decompressing gzipped base64 stream")?;
        ensure!(
            (out.len() as u64) <= MAX_STREAM_BYTES,
            "decompressed replay stream exceeds {} byte safety limit",
            MAX_STREAM_BYTES
        );
        Ok(out)
    } else {
        Ok(decoded)
    }
}

fn decode_sampled_track(bytes: &[u8]) -> Result<Vec<TrackSample>> {
    ensure!(
        bytes.len() % 15 == 0,
        "malformed sampled.track buffer: {} bytes is not a multiple of 15",
        bytes.len()
    );
    let mut track = Vec::with_capacity(bytes.len() / 15);
    for c in bytes.chunks_exact(15) {
        let x = i16::from_le_bytes([c[0], c[1]]) as f32 / 100.0;
        let y = i16::from_le_bytes([c[2], c[3]]) as f32 / 100.0;
        let z = i16::from_le_bytes([c[4], c[5]]) as f32 / 100.0;
        let speed = u16::from_le_bytes([c[6], c[7]]) as f32;
        let layer = u16::from_le_bytes([c[8], c[9]]) as u32;
        let feature_id = c[10] as u32;
        let deposited = u32::from_le_bytes([c[11], c[12], c[13], c[14]]);
        track.push(TrackSample {
            x,
            y,
            z,
            speed,
            layer,
            feature_id,
            deposited,
        });
    }
    Ok(track)
}

fn decode_sampled_roads(
    road_bytes: &[u8],
    road_kinds_bytes: Option<&[u8]>,
) -> Result<Vec<PrintRoad>> {
    ensure!(
        road_bytes.len() % 15 == 0,
        "malformed sampled.roads buffer: {} bytes is not a multiple of 15",
        road_bytes.len()
    );
    let count = road_bytes.len() / 15;
    let mut roads = Vec::with_capacity(count);
    let mut prev = [0i16; 3];

    for (idx, c) in road_bytes.chunks_exact(15).enumerate() {
        let dx0 = i16::from_le_bytes([c[0], c[1]]);
        let dy0 = i16::from_le_bytes([c[2], c[3]]);
        let dz0 = i16::from_le_bytes([c[4], c[5]]);
        let dx1 = i16::from_le_bytes([c[6], c[7]]);
        let dy1 = i16::from_le_bytes([c[8], c[9]]);
        let dz1 = i16::from_le_bytes([c[10], c[11]]);
        let w = c[12];
        let h = c[13];
        let legacy_support = c[14];

        let ax_i = prev[0].wrapping_add(dx0);
        let ay_i = prev[1].wrapping_add(dy0);
        let az_i = prev[2].wrapping_add(dz0);
        let bx_i = ax_i.wrapping_add(dx1);
        let by_i = ay_i.wrapping_add(dy1);
        let bz_i = az_i.wrapping_add(dz1);
        prev = [bx_i, by_i, bz_i];

        let kind_byte = road_kinds_bytes
            .and_then(|kinds| kinds.get(idx).copied())
            .unwrap_or(legacy_support);

        roads.push(PrintRoad {
            ax: ax_i as f32 / 100.0,
            ay: ay_i as f32 / 100.0,
            az: az_i as f32 / 100.0,
            bx: bx_i as f32 / 100.0,
            by: by_i as f32 / 100.0,
            bz: bz_i as f32 / 100.0,
            width: w.max(10) as f32 / 100.0,
            height: h.max(8) as f32 / 100.0,
            kind: RoadKind::from_u8(kind_byte),
            layer: 0,
        });
    }

    Ok(roads)
}

fn assign_road_layers(
    roads: &mut [PrintRoad],
    track: &[TrackSample],
    first_layer: u32,
    last_layer: u32,
) {
    if roads.is_empty() {
        return;
    }
    let mut cursor = 0usize;
    let mut current_layer = first_layer.max(1);

    for sample in track {
        if sample.layer > 0 {
            current_layer = sample.layer;
        }
        let dep = (sample.deposited as usize).min(roads.len());
        if dep > cursor {
            for road in &mut roads[cursor..dep] {
                road.layer = current_layer;
            }
            cursor = dep;
        }
    }

    if cursor < roads.len() {
        let tail_layer = track
            .last()
            .map(|s| s.layer)
            .filter(|&l| l > 0)
            .unwrap_or_else(|| last_layer.max(current_layer));
        for road in &mut roads[cursor..] {
            road.layer = tail_layer;
        }
    }
}

fn derive_layer_bounds(
    selected_layers: Option<[u32; 2]>,
    track: &[TrackSample],
    roads: &[PrintRoad],
) -> (u32, u32) {
    if let Some([a, b]) = selected_layers
        && (a > 0 || b > 0)
    {
        return (a.min(b), a.max(b));
    }

    let mut lo = u32::MAX;
    let mut hi = 0u32;
    for s in track {
        if s.layer > 0 {
            lo = lo.min(s.layer);
            hi = hi.max(s.layer);
        }
    }
    for r in roads {
        if r.layer > 0 {
            lo = lo.min(r.layer);
            hi = hi.max(r.layer);
        }
    }
    if hi == 0 { (0, 0) } else { (lo, hi) }
}

fn decode_detail(
    detail: &RawDetail,
    features: &[String],
    declared_seconds: f32,
) -> Result<(Vec<PrintRoad>, Vec<TrackSample>, f32, f32)> {
    let positions = decode_base64_maybe_gzip(&detail.positions)
        .context("decoding detail.positions")?;
    let kinematics = decode_base64_maybe_gzip(&detail.kinematics)
        .context("decoding detail.kinematics")?;
    let layers = decode_base64_maybe_gzip(&detail.layers).context("decoding detail.layers")?;
    let flags = decode_base64_maybe_gzip(&detail.flags).context("decoding detail.flags")?;
    let dimensions = decode_base64_maybe_gzip(&detail.dimensions)
        .context("decoding detail.dimensions")?;
    let feature_ids = decode_base64_maybe_gzip(&detail.feature_ids)
        .context("decoding detail.feature_ids")?;

    let pos_count = positions.len() / 6;
    let move_count = pos_count
        .saturating_sub(1)
        .min(kinematics.len() / 24)
        .min(layers.len() / 2)
        .min(flags.len())
        .min(dimensions.len() / 2)
        .min(feature_ids.len());

    if move_count == 0 {
        return Ok((Vec::new(), Vec::new(), 0.0, declared_seconds.max(0.0)));
    }

    let pos_at = |idx: usize| -> [f32; 3] {
        let base = idx * 6;
        [
            i16::from_le_bytes([positions[base], positions[base + 1]]) as f32 / 100.0,
            i16::from_le_bytes([positions[base + 2], positions[base + 3]]) as f32 / 100.0,
            i16::from_le_bytes([positions[base + 4], positions[base + 5]]) as f32 / 100.0,
        ]
    };

    let feature_kinds: Vec<RoadKind> = features
        .iter()
        .map(|name| road_kind_from_feature(name))
        .collect();

    let mut roads = Vec::new();
    let mut end_times = Vec::with_capacity(move_count);
    let mut speeds = Vec::with_capacity(move_count);
    let mut move_layers = Vec::with_capacity(move_count);
    let mut move_features = Vec::with_capacity(move_count);
    let mut deposited_after = Vec::with_capacity(move_count);

    let mut prev_end_time = 0.0f32;
    for i in 0..move_count {
        let kbase = i * 24;
        let raw_end = f32::from_le_bytes([
            kinematics[kbase],
            kinematics[kbase + 1],
            kinematics[kbase + 2],
            kinematics[kbase + 3],
        ]);
        let peak = f32::from_le_bytes([
            kinematics[kbase + 12],
            kinematics[kbase + 13],
            kinematics[kbase + 14],
            kinematics[kbase + 15],
        ]);
        let end_time = if raw_end.is_finite() && raw_end >= prev_end_time {
            raw_end
        } else {
            prev_end_time
        };
        prev_end_time = end_time;

        let layer = u16::from_le_bytes([layers[i * 2], layers[i * 2 + 1]]) as u32;
        let is_extrusion = flags[i] != 0;
        let w = dimensions[i * 2];
        let h = dimensions[i * 2 + 1];
        let feat_id = feature_ids[i] as u32;

        if is_extrusion {
            let a = pos_at(i);
            let b = pos_at(i + 1);
            let kind = feature_kinds
                .get(feat_id as usize)
                .copied()
                .unwrap_or(RoadKind::Model);
            roads.push(PrintRoad {
                ax: a[0],
                ay: a[1],
                az: a[2],
                bx: b[0],
                by: b[1],
                bz: b[2],
                width: w.max(10) as f32 / 100.0,
                height: h.max(8) as f32 / 100.0,
                kind,
                layer,
            });
        }

        end_times.push(end_time);
        speeds.push(if peak.is_finite() && peak >= 0.0 {
            peak
        } else {
            0.0
        });
        move_layers.push(layer);
        move_features.push(if is_extrusion { feat_id } else { 0 });
        deposited_after.push(roads.len() as u32);
    }

    let duration = if declared_seconds.is_finite() && declared_seconds > 0.0 {
        declared_seconds
    } else {
        *end_times.last().unwrap_or(&0.0)
    };

    let intervals = if duration > 0.0 {
        ((duration / 0.25).ceil() as usize).clamp(1, MAX_DETAIL_TRACK_SAMPLES - 1)
    } else {
        1
    };
    let interval = if duration > 0.0 {
        duration / intervals as f32
    } else {
        0.0
    };

    let mut track = Vec::with_capacity(intervals + 1);
    let mut m_idx = 0usize;
    let total_end = *end_times.last().unwrap_or(&0.0);
    let time_scale = if duration > 0.0 && total_end > 0.0 {
        total_end / duration
    } else {
        1.0
    };

    for s in 0..=intervals {
        let t_out = if s == intervals {
            duration
        } else {
            s as f32 * interval
        };
        let t = t_out * time_scale;

        while m_idx + 1 < move_count && end_times[m_idx] < t {
            m_idx += 1;
        }
        let start_t = if m_idx == 0 { 0.0 } else { end_times[m_idx - 1] };
        let dt = (end_times[m_idx] - start_t).max(0.0);
        let frac = if dt > 1e-7 {
            ((t - start_t) / dt).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let a = pos_at(m_idx);
        let b = pos_at(m_idx + 1);
        let deposited = if s == intervals {
            roads.len() as u32
        } else if frac >= 1.0 {
            deposited_after[m_idx]
        } else if m_idx == 0 {
            0
        } else {
            deposited_after[m_idx - 1]
        };

        track.push(TrackSample {
            x: a[0] + (b[0] - a[0]) * frac,
            y: a[1] + (b[1] - a[1]) * frac,
            z: a[2] + (b[2] - a[2]) * frac,
            speed: speeds[m_idx],
            layer: move_layers[m_idx],
            feature_id: move_features[m_idx],
            deposited,
        });
    }

    Ok((roads, track, interval, duration))
}

fn strip_replay_ext(name: &str) -> &str {
    name.strip_suffix(".json.gz")
        .or_else(|| name.strip_suffix(".json"))
        .unwrap_or(name)
}

fn strip_slice_ext(name: &str) -> &str {
    name.strip_suffix(".gcode.3mf")
        .or_else(|| name.strip_suffix(".gcode"))
        .or_else(|| name.strip_suffix(".3mf"))
        .unwrap_or(name)
}

/// Ensure malformed inputs never panic and verify exact Int16LE wrapping & track interpolation.
#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    fn gz_b64(raw: &[u8]) -> String {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        let compressed = enc.finish().unwrap();
        BASE64_STANDARD.encode(compressed)
    }

    #[test]
    fn decodes_wrapping_int16_roads_and_assigns_layers_from_track() {
        // Test coordinates spanning more than i16::MAX (330mm bed: -165.00 .. +165.00 -> delta 33000 > 32767!)
        let pts: [([i16; 3], [i16; 3], u8, u8, u8); 4] = [
            ([-16500, -16000, 20], [16500, -16000, 20], 42, 20, 0), // huge +33000 dx1 wraps i16!
            ([16500, 16000, 20], [-16500, 16000, 20], 5, 4, 1),     // clamped w>=10, h>=8, legacy support=1
            ([-16500, 0, 44], [0, 0, 44], 45, 24, 1),               // road_kinds overrides to SupportInterface (2)
            ([0, 0, 68], [5000, 0, 68], 40, 24, 0),                 // road_kinds overrides to Bridge (3)
        ];

        let mut road_bytes = Vec::new();
        let mut prev = [0i16; 3];
        for (a, b, w, h, legacy) in pts {
            for axis in 0..3 {
                road_bytes.extend_from_slice(&a[axis].wrapping_sub(prev[axis]).to_le_bytes());
            }
            for axis in 0..3 {
                road_bytes.extend_from_slice(&b[axis].wrapping_sub(a[axis]).to_le_bytes());
            }
            road_bytes.push(w);
            road_bytes.push(h);
            road_bytes.push(legacy);
            prev = b;
        }
        let road_kinds = vec![0u8, 1u8, 2u8, 3u8];

        // 4 track samples at t = 0, 10, 20, 30
        let track_records: [([i16; 3], u16, u16, u8, u32); 4] = [
            ([-16500, -16000, 20], 100, 1, 1, 0),
            ([16500, 16000, 20], 150, 1, 1, 2),
            ([0, 0, 44], 80, 2, 2, 3),
            ([5000, 0, 68], 25, 3, 3, 4),
        ];
        let mut track_bytes = Vec::new();
        for (p, speed, layer, feat, dep) in track_records {
            for coord in p {
                track_bytes.extend_from_slice(&coord.to_le_bytes());
            }
            track_bytes.extend_from_slice(&speed.to_le_bytes());
            track_bytes.extend_from_slice(&layer.to_le_bytes());
            track_bytes.push(feat);
            track_bytes.extend_from_slice(&dep.to_le_bytes());
        }

        let payload = serde_json::json!({
            "version": 1,
            "source": "wrapping-test.gcode.3mf",
            "gcode_sha256": "deadbeef",
            "bed": [330.0, 320.0],
            "origin": [165.0, 160.0, 0.0],
            "speed": 30.0,
            "seconds": 30.0,
            "selected_layers": [1, 3],
            "features": ["Travel", "Outer wall", "Support interface", "Bridge"],
            "sampled": {
                "interval": 10.0,
                "track": gz_b64(&track_bytes),
                "roads": gz_b64(&road_bytes),
                "road_kinds": gz_b64(&road_kinds),
            }
        });

        let json_bytes = serde_json::to_vec(&payload).unwrap();
        let mut gz_env = GzEncoder::new(Vec::new(), Compression::default());
        gz_env.write_all(&json_bytes).unwrap();
        let compressed_env = gz_env.finish().unwrap();

        let pb = decode_replay_bytes(&compressed_env, "test-id").unwrap();
        assert_eq!(pb.id, "test-id");
        assert_eq!(pb.bed_width, 330.0);
        assert_eq!(pb.bed_depth, 320.0);
        assert_eq!(pb.first_layer, 1);
        assert_eq!(pb.last_layer, 3);
        assert_eq!(pb.roads.len(), 4);
        assert_eq!(pb.track.len(), 4);

        // Road 0 wrapped delta +33000 -> exact -165.0 to +165.0!
        assert!((pb.roads[0].ax - (-165.0)).abs() < 1e-4);
        assert!((pb.roads[0].bx - 165.0).abs() < 1e-4);
        assert!((pb.roads[0].width - 0.42).abs() < 1e-4);
        assert!((pb.roads[0].height - 0.20).abs() < 1e-4);
        assert_eq!(pb.roads[0].kind, RoadKind::Model);
        assert_eq!(pb.roads[0].layer, 1);

        // Road 1 clamped width>=0.10, height>=0.08
        assert!((pb.roads[1].ax - 165.0).abs() < 1e-4);
        assert!((pb.roads[1].bx - (-165.0)).abs() < 1e-4);
        assert!((pb.roads[1].width - 0.10).abs() < 1e-4);
        assert!((pb.roads[1].height - 0.08).abs() < 1e-4);
        assert_eq!(pb.roads[1].kind, RoadKind::Support);
        assert_eq!(pb.roads[1].layer, 1);

        // Road 2 & 3 kinds & layers
        assert_eq!(pb.roads[2].kind, RoadKind::SupportInterface);
        assert_eq!(pb.roads[2].layer, 2);
        assert_eq!(pb.roads[3].kind, RoadKind::Bridge);
        assert_eq!(pb.roads[3].layer, 3);

        // Exact bounds
        assert!((pb.bounds_min[0] - (-165.0)).abs() < 1e-4);
        assert!((pb.bounds_max[0] - 165.0).abs() < 1e-4);
        assert!((pb.bounds_min[1] - (-160.0)).abs() < 1e-4);
        assert!((pb.bounds_max[1] - 160.0).abs() < 1e-4);
        assert!((pb.bounds_min[2] - 0.20).abs() < 1e-4);
        assert!((pb.bounds_max[2] - 0.68).abs() < 1e-4);

        // Track interpolation midpoint t = 5.0 (halfway between sample 0 and sample 1)
        let mid = interpolate_track(&pb.track, pb.sample_interval, pb.total_seconds, 5.0).unwrap();
        assert!((mid.x - 0.0).abs() < 1e-3);
        assert!((mid.y - 0.0).abs() < 1e-3);
        assert!((mid.speed - 125.0).abs() < 1e-3);
        assert_eq!(mid.deposited, 1);
    }

    #[test]
    fn decodes_detail_fallback_cleanly() {
        let mut positions = Vec::new();
        for p in [[0i16, 0, 20], [1000, 0, 20], [1000, 1000, 20]] {
            for v in p {
                positions.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut kinematics = Vec::new();
        for (end_t, len, peak) in [(0.5f32, 10.0f32, 50.0f32), (1.0f32, 10.0f32, 25.0f32)] {
            for v in [end_t, len, 10.0, peak, 10.0, 2000.0] {
                kinematics.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut layers = Vec::new();
        layers.extend_from_slice(&1u16.to_le_bytes());
        layers.extend_from_slice(&1u16.to_le_bytes());
        let flags = [1u8, 1u8];
        let dims = [42u8, 20u8, 40u8, 20u8];
        let fids = [1u8, 2u8];

        let payload = serde_json::json!({
            "version": 1,
            "source": "detail-test.gcode",
            "bed": [256.0, 256.0],
            "seconds": 1.0,
            "selected_layers": [1, 1],
            "features": ["Travel", "Outer wall", "Bridge"],
            "detail": {
                "positions": BASE64_STANDARD.encode(&positions),
                "kinematics": BASE64_STANDARD.encode(&kinematics),
                "layers": BASE64_STANDARD.encode(&layers),
                "flags": BASE64_STANDARD.encode(&flags),
                "dimensions": BASE64_STANDARD.encode(&dims),
                "feature_ids": BASE64_STANDARD.encode(&fids),
            }
        });

        let pb = decode_replay_json(&payload.to_string(), "detail-id").unwrap();
        assert_eq!(pb.roads.len(), 2);
        assert_eq!(pb.roads[0].kind, RoadKind::Model);
        assert_eq!(pb.roads[1].kind, RoadKind::Bridge);
        assert!((pb.roads[1].bx - 10.0).abs() < 1e-4);
        assert!((pb.roads[1].by - 10.0).abs() < 1e-4);
        assert!(!pb.track.is_empty());
        assert_eq!(pb.track.last().unwrap().deposited, 2);
    }

    #[test]
    fn malformed_replay_returns_err_never_panics() {
        assert!(decode_replay_bytes(b"not json at all", "bad").is_err());
        assert!(decode_replay_bytes(&[0x1f, 0x8b, 0xff, 0x00], "bad-gz").is_err());
        let bad_len = serde_json::json!({
            "version": 1,
            "sampled": {
                "track": gz_b64(&[1, 2, 3]),
                "roads": gz_b64(&[]),
            }
        });
        assert!(decode_replay_json(&bad_len.to_string(), "bad-len").is_err());
    }
}
