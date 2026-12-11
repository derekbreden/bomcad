//! Read a saved print preview without treating it as G-code. A recording contains only
//! sampled nozzle positions and simplified roads. It cannot be sent to a printer.
use super::{
    Bed, Dialect, Feature, Layer, Limits, Move, PrintFile, Summary, TimeSource, Toolpath,
    UNITS_PER_MM, dequantise, flags, summary,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

/// Read a sliced plate or a single plate's content-addressed recording. The latter keeps
/// the plate number assigned by the catalog, even when the original archive is absent.
pub fn read_playback(path: &Path, plate: u32, progress: &mut dyn FnMut(f64)) -> Result<Toolpath> {
    let Some(hash) = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".json.gz"))
    else {
        let file = PrintFile::open(path)?;
        return file.read_watched(plate, progress);
    };
    ensure!(plate > 0, "plates count from 1");
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "missing print recording digest"
    );
    let bytes = inflate(File::open(path)?, 16 << 20)?;
    ensure!(
        hash.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(&bytes))),
        "print recording differs from the catalog"
    );
    progress(0.2);
    let recording: Recording = serde_json::from_slice(&bytes).context("invalid print recording")?;
    recording.toolpath(plate, progress)
}

fn inflate(input: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    GzDecoder::new(input)
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "print recording exceeds the size limit"
    );
    Ok(bytes)
}

fn decode(data: &str, limit: usize) -> Result<Vec<u8>> {
    inflate(&STANDARD.decode(data)?[..], limit)
}

#[derive(Deserialize)]
struct Recording {
    version: u32,
    origin: [f64; 3],
    bed: [f64; 2],
    seconds: f64,
    selected_layers: [u16; 2],
    sampled: Samples,
}

#[derive(Deserialize)]
struct Samples {
    interval: f64,
    track: String,
    roads: String,
    road_kinds: Option<String>,
}

// Both binary streams consist of 15-byte records, all integers little-endian.
// Roads store two signed 3D deltas relative to the previous endpoint, a width,
// a height, and a support bit. The signed coordinate grid wraps at 16 bits.
const RECORD: usize = 15;
fn offset(from: [u16; 3], bytes: &[u8]) -> [u16; 3] {
    std::array::from_fn(|i| {
        from[i].wrapping_add(u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]))
    })
}

impl Recording {
    fn toolpath(self, plate: u32, progress: &mut dyn FnMut(f64)) -> Result<Toolpath> {
        let Self {
            version,
            origin,
            bed,
            seconds,
            selected_layers: [first, last],
            sampled,
        } = self;
        ensure!(
            version == 1 && first == 1 && last >= first,
            "unsupported print recording or layer range"
        );
        ensure!(
            seconds > 0.0 && seconds <= f32::MAX as f64 && sampled.interval > 0.0,
            "invalid print duration"
        );
        ensure!(
            bed.iter().all(|n| *n > 0.0 && *n < 1e6) && origin.iter().all(|n| n.abs() < 1e6),
            "invalid print bed"
        );
        let roads = decode(&sampled.roads, RECORD * 2_000_000)?;
        let count = roads.len() / RECORD;
        let track = decode(&sampled.track, RECORD * 1_000_000)?;
        let kinds = sampled
            .road_kinds
            .as_deref()
            .map(|k| decode(k, count))
            .transpose()?;
        ensure!(
            count > 0
                && roads.len() % RECORD == 0
                && kinds.as_ref().is_none_or(|k| k.len() == count),
            "incomplete print roads"
        );
        ensure!(
            track.len() >= 2 * RECORD && track.len() % RECORD == 0,
            "incomplete print track"
        );
        let duration = (track.len() / RECORD - 1) as f64 * sampled.interval;
        ensure!(
            (duration - seconds).abs() < 0.01,
            "print duration does not match the track"
        );
        progress(0.6);

        let centre = [32768; 3];
        let origin = origin.map(|v| v - 32768.0 / UNITS_PER_MM);
        let mut end = centre;
        let start = dequantise(origin, offset(end, &roads));
        let mut moves = Vec::with_capacity(count);
        let mut layers = Vec::with_capacity(last as usize);
        let mut deposited = 0;
        let mut previous_layer = first;
        for (i, sample) in track.chunks_exact(RECORD).enumerate() {
            // The track gives a layer and the number of completed roads at each sample.
            // Space those roads within the sampled interval. A discontinuity denotes an
            // unknown path, so mark it as a wait to keep it out of the travel overlay.
            let layer = u16::from_le_bytes([sample[8], sample[9]]);
            let through = u32::from_le_bytes(sample[11..].try_into().unwrap()) as usize;
            ensure!(
                (previous_layer..=last).contains(&layer) && (deposited..=count).contains(&through),
                "invalid print track sequence"
            );
            let from = i.saturating_sub(1) as f64 * sampled.interval;
            let step = (i as f64 * sampled.interval - from) / (through - deposited).max(1) as f64;
            for index in deposited..through {
                let road = &roads[index * RECORD..][..RECORD];
                let begin = offset(end, road);
                let next = offset(begin, &road[6..]);
                let z = dequantise(origin, next)[2] as f32;
                let height = road[13] as f32 / UNITS_PER_MM as f32;
                let kind = kinds.as_ref().map_or(road[14], |k| k[index]);
                let feature = match kind {
                    1 => Feature::Support,
                    2 => Feature::SupportInterface,
                    3 => Feature::Bridge,
                    _ => Feature::OuterWall,
                };
                // A sample may straddle a layer boundary. Retain roads still on the
                // previous plane until the first bead on the new layer.
                let on_previous =
                    layer > previous_layer && layers.last().is_some_and(|l: &Layer| l.z == z);
                let n = if on_previous { previous_layer } else { layer };
                while layers.len() < n as usize {
                    layers.push(Layer {
                        first: moves.len() as u32,
                        z,
                        height,
                    });
                }
                let at = from + (index - deposited) as f64 * step;
                if begin != end || moves.last().is_none_or(|m: &Move| m.time < at as f32) {
                    moves.push(Move {
                        time: at as f32,
                        end: begin,
                        layer: n,
                        kind: Feature::Travel as u8,
                        flags: flags::WAIT,
                        ..Move::default()
                    });
                }
                moves.push(Move {
                    time: (at + step) as f32,
                    end: next,
                    layer: n,
                    width: road[12],
                    height: road[13],
                    kind: feature as u8,
                    flags: flags::EXTRUDE,
                });
                end = next;
                previous_layer = n;
            }
            deposited = through;
        }
        ensure!(deposited == count, "print track ends before its roads");
        while layers.len() < last as usize {
            layers.push(Layer {
                first: moves.len() as u32,
                ..*layers.last().unwrap()
            });
        }
        moves.push(Move {
            time: seconds as f32,
            end,
            layer: last,
            kind: Feature::Travel as u8,
            flags: flags::WAIT,
            ..Move::default()
        });
        let summary = Summary {
            plate,
            plates: 1,
            dialect: Dialect::Unknown,
            slicer: None,
            layers: last.into(),
            stated_layers: Some(last.into()),
            seconds,
            seconds_source: TimeSource::Recording,
            playback_seconds: seconds,
            planner_seconds: 0.0,
            marks: 0,
            stale_marks: false,
            time_scale: None,
            time_disagreement: None,
            first_layer_seconds: moves
                .iter()
                .take_while(|m| m.layer == 1)
                .last()
                .map_or(0.0, |m| m.time as f64),
            filament: Vec::new(),
            grams: 0.0,
            printer: None,
            nozzle: None,
            bed: Some(Bed {
                min: [0.; 2],
                max: bed,
                height: None,
            }),
            sliced_at: None,
            features: Vec::new(),
            build_volume: summary::build_volume(&moves, origin, start),
            moves: moves.len(),
        };
        progress(1.0);
        Ok(Toolpath {
            moves,
            arcs: Vec::new(),
            layers,
            origin,
            start,
            marks: Vec::new(),
            pins: Vec::new(),
            limits: Limits::NEUTRAL,
            summary,
        })
    }
}
