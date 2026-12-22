use std::io::{Read, Write};

use bomcad_erp_core::{CompanyCode, EventEnvelope, EventStore};
use bomcad_platform_db::{TenantBackupManifest, TenantRegistry, stage_verified_backup_bundle};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde_json::json;
use tempfile::TempDir;

fn rewrite_archive_manifest(
    archive_bytes: &[u8],
    mutate: impl FnOnce(&mut TenantBackupManifest),
) -> Vec<u8> {
    let mut tar = Vec::new();
    GzDecoder::new(archive_bytes).read_to_end(&mut tar).unwrap();

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let hdr = &tar[pos..pos + 512];
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = std::str::from_utf8(&hdr[..name_end]).unwrap().to_string();
        let size_raw = std::str::from_utf8(&hdr[124..136])
            .unwrap()
            .trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        let size = usize::from_str_radix(size_raw, 8).unwrap_or(0);
        pos += 512;
        let data = tar[pos..pos + size].to_vec();
        pos += size.div_ceil(512) * 512;
        entries.push((name, data));
    }

    for (name, data) in &mut entries {
        if name == "manifest.json" {
            let mut m: TenantBackupManifest = serde_json::from_slice(data).unwrap();
            mutate(&mut m);
            *data = serde_json::to_vec_pretty(&m).unwrap();
            break;
        }
    }

    let mut out_tar = Vec::new();
    for (name, data) in &entries {
        let mut hdr = [0u8; 512];
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        hdr[100..108].copy_from_slice(b"0000600\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let sz = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(sz.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].fill(b' ');
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let chk: u32 = hdr.iter().map(|&b| b as u32).sum();
        let chk_s = format!("{chk:06o}\0 ");
        hdr[148..156].copy_from_slice(chk_s.as_bytes());
        out_tar.extend_from_slice(&hdr);
        out_tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out_tar.resize(out_tar.len() + (512 - rem), 0);
        }
    }
    out_tar.resize(out_tar.len() + 1024, 0);

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&out_tar).unwrap();
    gz.finish().unwrap()
}

#[test]
fn backup_verify_rejects_stale_manifest_event_count_and_last_seq() {
    let dir = TempDir::new().unwrap();
    let reg = TenantRegistry::open(dir.path()).unwrap();
    let db = reg.create_tenant("orchard", Some("ag_farm")).unwrap();
    let ev = EventEnvelope::new(
        CompanyCode::new("FARM"),
        None,
        "owner",
        "test",
        "memo",
        "M-1",
        "memo.recorded",
        json!({ "note": "seed" }),
    );
    db.append(&[ev]).unwrap();

    let archive_path = dir.path().join("orchard.tar.gz");
    let report = reg.backup_tenant("orchard", &archive_path).unwrap();
    assert_eq!(report.manifest.event_count, 1);

    let archive_bytes = std::fs::read(&archive_path).unwrap();
    let stage_ok = TempDir::new().unwrap();
    stage_verified_backup_bundle(&archive_bytes, stage_ok.path()).unwrap();

    let tampered_count = rewrite_archive_manifest(&archive_bytes, |m| {
        m.event_count = 0;
        m.last_seq = 0;
    });
    let stage_bad = TempDir::new().unwrap();
    let err = stage_verified_backup_bundle(&tampered_count, stage_bad.path())
        .expect_err("stage_verified_backup_bundle must reject manifest count/seq mismatch");
    assert!(err.to_string().contains("do not match manifest"), "{err}");
}
