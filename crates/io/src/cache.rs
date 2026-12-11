//! The converted-STEP cache's size: kept under a cap by deleting the least recently used files.
use std::{
    fs::FileTimes,
    path::Path,
    time::SystemTime,
};

/// The most the converted STEP files in a cache folder may take, in bytes (2 GiB). Past it, the
/// least recently used are deleted.
pub const STEP_CACHE_BYTES: u64 = 2 << 30;

/// Marks a cached file as used now, by its modification time.
pub fn used(path: &Path) {
    if let Ok(file) = std::fs::File::options().append(true).open(path) {
        let _ = file.set_times(FileTimes::new().set_modified(SystemTime::now()));
    }
}

/// Deletes the least recently used `.mesh` files of `dir` until the rest take at most `cap`
/// bytes. Answers how many bytes were deleted.
pub fn trim_step_cache(dir: &Path, cap: u64) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut files: Vec<(SystemTime, u64, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "mesh"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    let mut freed = 0;
    for (_, size, path) in files {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= size;
            freed += size;
        }
    }
    freed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_least_recently_used_go_first() {
        let dir = std::env::temp_dir().join(format!("bomcad-step-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let start = SystemTime::now() - Duration::from_secs(3600);
        for (i, name) in ["a.mesh", "b.mesh", "c.mesh", "d.mesh"].iter().enumerate() {
            let path = dir.join(name);
            std::fs::write(&path, vec![0u8; 100]).unwrap();
            let file = std::fs::File::options().append(true).open(&path).unwrap();
            file.set_times(FileTimes::new().set_modified(start + Duration::from_secs(60 * i as u64))).unwrap();
        }
        std::fs::write(dir.join("notes.txt"), vec![0u8; 1000]).unwrap();
        used(&dir.join("a.mesh"));
        assert_eq!(trim_step_cache(&dir, 250), 200, "four files of 100 bytes kept under 250: two go");
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["a.mesh", "d.mesh", "notes.txt"], "b and c were used least recently; a was just used");
        assert_eq!(trim_step_cache(&dir, 250), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
