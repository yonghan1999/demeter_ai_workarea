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
}

impl Storage {
    pub fn open(root: PathBuf) -> Result<Self> {
        if !root.is_absolute() || root.canonicalize().ok().as_ref() != Some(&root) {
            return Err(Error::Internal);
        }
        let meta = fs::symlink_metadata(&root).map_err(|_| Error::Internal)?;
        let storage = Self {
            root: Arc::new(root),
            identity: (meta.dev(), meta.ino()),
        };
        storage.probe()?;
        Ok(storage)
    }

    // A vanished mount may expose a second, empty directory at the same path.
    // Refuse to upload or mark documents deleted on that replacement volume.
    pub fn root(&self) -> Result<&Path> {
        let meta = fs::symlink_metadata(&*self.root).map_err(|_| Error::Internal)?;
        if !meta.is_dir()
            || meta.permissions().mode() & 0o077 != 0
            || self.identity != (meta.dev(), meta.ino())
        {
            return Err(Error::Internal);
        }
        Ok(&self.root)
    }

    pub fn probe(&self) -> Result<()> {
        let test = self.root()?.join(format!(".probe-{}", Uuid::new_v4()));
        fs::File::create_new(&test)
            .and_then(|_| fs::remove_file(test))
            .map_err(|_| Error::Internal)
    }

    // Neither tenant labels, original filenames nor request paths are filesystem components.
    pub fn path(&self, tenant: &str, id: &str) -> Result<PathBuf> {
        let uuid = Uuid::parse_str(id).map_err(|_| Error::Internal)?;
        Ok(self
            .root()?
            .join(format!("{:x}-{uuid}.image", Sha256::digest(tenant))))
    }

    pub async fn read(&self, tenant: &str, id: &str) -> Result<Vec<u8>> {
        let path = self.path(tenant, id)?;
        tokio::task::spawn_blocking(move || {
            if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                return Err(Error::Internal);
            }
            let mut bytes = Vec::new();
            fs::File::open(path)
                .and_then(|f| f.take(10485761).read_to_end(&mut bytes))
                .map_err(|_| Error::Internal)?;
            Ok(bytes)
        })
        .await
        .map_err(|_| Error::Internal)?
    }

    pub async fn store(&self, tenant: &str, id: &str, data: Vec<u8>) -> Result<PendingFile> {
        let path = self.path(tenant, id)?;
        tokio::task::spawn_blocking(move || {
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)
                .map_err(|_| Error::Internal)?;
            let pending = PendingFile(Some(path.clone()));
            file.write_all(&data)
                .and_then(|()| file.sync_all())
                .and_then(|()| sync_parent(&path))
                .map_err(|_| Error::Internal)?;
            Ok(pending)
        })
        .await
        .map_err(|_| Error::Internal)?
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
        let storage = Storage::open(root.clone()).unwrap();
        fs::rename(&root, &previous).unwrap();
        create();
        assert!(storage.probe().is_err());
        assert!(storage.path("t", &Uuid::new_v4().to_string()).is_err());
        fs::remove_dir(root).unwrap();
        fs::remove_dir(previous).unwrap();
    }
}
