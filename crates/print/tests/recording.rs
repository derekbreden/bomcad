use base64::{Engine, engine::general_purpose::STANDARD};
use bomcad_print::{Feature, TimeSource, read_playback};
use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, io::Write};

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn recorded_plate_uses_layer_track_and_has_no_made_up_filament() {
    let dir = std::env::temp_dir().join(format!("bomcad-recording-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut track = Vec::new();
    for (layer, roads) in [(1u16, 0u32), (1, 1), (2, 2), (2, 2)] {
        track.extend([0; 8]);
        track.extend(layer.to_le_bytes());
        track.push(0);
        track.extend(roads.to_le_bytes());
    }
    let mut roads = Vec::new();
    for coords in [[-100_i16, 0, 20, 100, 0, 0], [0, 0, 20, 0, 100, 0]] {
        for coordinate in coords {
            roads.extend(coordinate.to_le_bytes());
        }
        roads.extend([40, 20, 0]);
    }
    let data = json!({
        "version":1,"origin":[10,10,0],"bed":[20,20],"seconds":6,"selected_layers":[1,2],
        "sampled":{"interval":2,"track":STANDARD.encode(gzip(&track)),
          "roads":STANDARD.encode(gzip(&roads)),"road_kinds":STANDARD.encode(gzip(&[0,2]))}
    })
    .to_string();
    let file = dir.join(format!("{:x}.json.gz", Sha256::digest(data.as_bytes())));
    fs::write(&file, gzip(data.as_bytes())).unwrap();
    let path = read_playback(&file, 2, &mut |_| {}).unwrap();
    assert_eq!(path.summary.seconds_source, TimeSource::Recording);
    assert_eq!(path.summary.plate, 2);
    assert_eq!(path.summary.layers, 2);
    assert_eq!(path.layers[0].z, 0.2);
    assert_eq!(path.layers[1].z, 0.4);
    assert_eq!(path.start, [9., 10., 0.2]);
    assert_eq!(path.moves.last().unwrap().time, 6.);
    assert!(path.summary.filament.is_empty());
    let features: Vec<_> = path
        .moves
        .iter()
        .filter(|m| m.extrudes())
        .map(|m| m.feature())
        .collect();
    assert_eq!(features, [Feature::OuterWall, Feature::SupportInterface]);
    fs::write(&file, gzip(b"{}")).unwrap();
    assert!(
        read_playback(&file, 2, &mut |_| {})
            .unwrap_err()
            .to_string()
            .contains("differs")
    );
    fs::remove_dir_all(dir).unwrap();
}
