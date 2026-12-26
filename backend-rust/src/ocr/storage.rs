use crate::error::{Error, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Storage {
    root: Arc<PathBuf>,
    identity: (u64, u64),
    volume_id: Uuid,
}

impl Storage {
    pub fn open(root: PathBuf, volume_id: Uuid) -> Result<Self> {
        if !root.is_absolute() {
            return Err(Error::OcrStorage);
        }
        let meta = fs::symlink_metadata(&root).map_err(|_| Error::OcrStorage)?;
        let storage = Self {
            root: Arc::new(root),
            volume_id,
            identity: (meta.dev(), meta.ino()),
        };
        storage.probe()?;
        Ok(storage)
    }

    // The marker detects a mismatched database even across restarts. Pin the
    // first valid mount as well, so a replacement cannot inherit in-flight work.
    pub fn root(&self) -> Result<&Path> {
        let root = self.root.as_path();
        let meta = fs::symlink_metadata(root).map_err(|_| Error::OcrStorage)?;
        let marker = root.join(".demeter-volume");
        if !meta.is_dir()
            || meta.permissions().mode() & 0o077 != 0
            || self.identity != (meta.dev(), meta.ino())
            || root.canonicalize().as_deref().ok() != Some(root)
            || !marker
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == 37)
            || fs::read_to_string(marker).map_err(|_| Error::OcrStorage)?
                != format!("{}\n", self.volume_id)
        {
            return Err(Error::OcrStorage);
        }
        Ok(root)
    }

    pub fn probe(&self) -> Result<()> {
        let test = self.root()?.join(format!(".probe-{}", Uuid::new_v4()));
        fs::File::create_new(&test)
            .and_then(|_| fs::remove_file(test))
            .map_err(|_| Error::OcrStorage)
    }

    // Neither tenant labels, original filenames nor request paths are filesystem components.
    pub fn path(&self, tenant: &str, id: &str) -> Result<PathBuf> {
        let uuid = Uuid::parse_str(id).map_err(|_| Error::OcrStorage)?;
        Ok(self
            .root()?
            .join(format!("{:x}-{uuid}.image", Sha256::digest(tenant))))
    }

    pub async fn read(&self, tenant: &str, id: &str) -> Result<Vec<u8>> {
        let path = self.path(tenant, id)?;
        tokio::task::spawn_blocking(move || {
            if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err(Error::OcrStorage);
            }
            let mut bytes = Vec::new();
            fs::File::open(path)
                .and_then(|f| f.take(10485761).read_to_end(&mut bytes))
                .map_err(|_| Error::OcrStorage)?;
            Ok(bytes)
        })
        .await
        .map_err(|_| Error::OcrStorage)?
    }

    pub async fn store(&self, tenant: &str, id: &str, data: Vec<u8>) -> Result<PendingFile> {
        let path = self.path(tenant, id)?;
        tokio::task::spawn_blocking(move || {
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| Error::OcrStorage)?;
            let pending = PendingFile(Some(path.clone()));
            file.write_all(&data)
                .and_then(|()| file.sync_all())
                .and_then(|()| sync_parent(&path))
                .map_err(|_| Error::OcrStorage)?;
            Ok(pending)
        })
        .await
        .map_err(|_| Error::OcrStorage)?
    }
}

fn sync_parent(path: &Path) -> std::io::Result<()> {
    fs::File::open(path.parent().expect("object inside root"))?.sync_all()
}

pub struct PendingFile(Option<PathBuf>);
impl PendingFile {
    pub fn retain(mut self) {
        self.0.take();
    }
}
impl Drop for PendingFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && fs::remove_file(path).is_err()
        {
            eprintln!("event=ocr_compensation_pending");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_volume_is_not_an_empty_store() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(Uuid::new_v4().to_string());
        let previous = root.with_extension("previous");
        let create = || {
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        };
        create();
        let id = Uuid::new_v4();
        assert!(Storage::open(root.clone(), id).is_err());
        fs::write(root.join(".demeter-volume"), format!("{id}\n")).unwrap();
        let storage = Storage::open(root.clone(), id).unwrap();
        assert!(Storage::open(root.clone(), Uuid::new_v4()).is_err());
        fs::rename(&root, &previous).unwrap();
        create();
        fs::write(root.join(".demeter-volume"), format!("{id}\n")).unwrap();
        assert!(storage.probe().is_err());
        assert!(storage.path("t", &Uuid::new_v4().to_string()).is_err());
        fs::remove_file(root.join(".demeter-volume")).unwrap();
        fs::remove_file(previous.join(".demeter-volume")).unwrap();
        fs::remove_dir(root).unwrap();
        fs::remove_dir(previous).unwrap();
    }
}
