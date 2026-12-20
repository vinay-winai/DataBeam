//! Optional DataBeam metadata, carried as a normal collection blob. Other Sendme
//! clients can still receive every file; DataBeam additionally restores empty dirs.
use serde::{Deserialize, Serialize};

pub const NAME: &str = ".databeam-directories-v1.json";
const KIND: &str = "databeam-empty-directories";
pub const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    kind: String,
    version: u8,
    directories: Vec<String>,
}

pub fn encode(directories: Vec<String>) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        directories.len() <= 65536,
        "too many empty directories in this share"
    );
    let bytes = serde_json::to_vec(&Manifest {
        kind: KIND.into(),
        version: 1,
        directories,
    })?;
    anyhow::ensure!(
        bytes.len() <= MAX_BYTES,
        "too many empty directories in this share"
    );
    Ok(bytes)
}

pub fn decode(bytes: &[u8]) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(bytes.len() <= MAX_BYTES, "directory metadata is too large");
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        manifest.kind == KIND && manifest.version == 1,
        "unsupported directory metadata"
    );
    anyhow::ensure!(manifest.directories.len() <= 65536, "too many directories");
    for name in &manifest.directories {
        for component in name.split('/') {
            super::receive::validate_path_component(component)?;
        }
    }
    Ok(manifest.directories)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_untrusted_directory_paths() {
        for path in [
            "../escape",
            "/absolute",
            "a\\b",
            "C:/escape",
            "a//b",
            ".",
            "",
        ] {
            assert!(
                decode(&encode(vec![path.into()]).unwrap()).is_err(),
                "{path}"
            );
        }
        assert_eq!(
            decode(&encode(vec!["folder/empty".into()]).unwrap()).unwrap(),
            vec!["folder/empty"]
        );
    }
}
