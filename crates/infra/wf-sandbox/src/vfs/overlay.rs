use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use wf_types::script::sandbox::PathPolicy;

use crate::path_policy::{normalize_path, path_contains};
use crate::resolver::VfsProvider;
use crate::vfs::whiteout::WhiteoutCache;

pub struct OverlayVfs {
    base: PathBuf,
    /// Pending writes, keyed by the path as passed to `write_file`. A plain
    /// mutex is sufficient: guards are never held across await points, and a
    /// synchronous drain (`take_delta`) must be able to lock it.
    delta: Arc<std::sync::Mutex<HashMap<PathBuf, Vec<u8>>>>,
    /// Paths explicitly deleted through `delete_file`. Like writes these stay
    /// in-memory until `flush` commits them onto the base directory.
    whiteouts: Arc<std::sync::Mutex<WhiteoutCache>>,
    /// Policy buckets normalized against `base` at construction, so every
    /// check compares canonical existing prefixes with the same semantics
    /// the kernel applies to Landlock rules.
    read_prefixes: Vec<PathBuf>,
    write_prefixes: Vec<PathBuf>,
    remove_prefixes: Vec<PathBuf>,
}

impl OverlayVfs {
    pub fn new(base: PathBuf, path_policy: PathPolicy) -> Self {
        let normalize_bucket = |entries: &[String]| -> Vec<PathBuf> {
            entries
                .iter()
                .filter_map(|entry| {
                    normalize_path(entry, Some(&base))
                        .ok()
                        .or_else(|| Some(PathBuf::from(entry)))
                })
                .collect()
        };
        Self {
            read_prefixes: normalize_bucket(&path_policy.allowed_read),
            write_prefixes: normalize_bucket(&path_policy.allowed_write),
            remove_prefixes: normalize_bucket(&path_policy.allowed_remove),
            base,
            delta: Arc::new(std::sync::Mutex::new(HashMap::new())),
            whiteouts: Arc::new(std::sync::Mutex::new(WhiteoutCache::new())),
        }
    }

    fn is_whiteouted(&self, path: &Path) -> bool {
        self.whiteouts
            .lock()
            .map(|w| w.is_whiteout(&path.to_path_buf()))
            .unwrap_or(false)
    }

    pub async fn read_file(&self, path: &Path) -> Result<Vec<u8>, std::io::Error> {
        self.check_path(&path.to_string_lossy(), &self.read_prefixes, "Read")?;

        if self.is_whiteouted(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("File deleted in overlay: {}", path.display()),
            ));
        }

        if let Ok(delta) = self.delta.lock() {
            if let Some(data) = delta.get(path) {
                return Ok(data.clone());
            }
        }

        let full_path = self.base.join(path);
        tokio::fs::read(full_path).await
    }

    pub async fn write_file(&self, path: &Path, data: Vec<u8>) -> Result<(), std::io::Error> {
        self.check_write(&path.to_string_lossy()).await?;

        // A write after an explicit delete resurrects the path: drop the
        // whiteout so reads and existence checks see the pending content.
        if let Ok(mut whiteouts) = self.whiteouts.lock() {
            whiteouts.remove_whiteout(&path.to_path_buf());
        }
        if let Ok(mut delta) = self.delta.lock() {
            delta.insert(path.to_path_buf(), data);
        }
        Ok(())
    }

    /// Record an explicit deletion (whiteout) for `path`.
    ///
    /// Deletions are tracked in-memory like writes and only reach the base
    /// directory on [`Self::flush`]. Any pending write for the same path is
    /// discarded because the whiteout supersedes it; reads and existence
    /// checks treat the path as missing immediately. This keeps "file
    /// emptied" (an empty write) distinguishable from "file deleted".
    pub async fn delete_file(&self, path: &Path) -> Result<(), std::io::Error> {
        // Deletion is its own bucket: write access does not imply remove,
        // matching the Landlock and seccomp layers.
        self.check_path(&path.to_string_lossy(), &self.remove_prefixes, "Remove")?;

        if let Ok(mut delta) = self.delta.lock() {
            delta.remove(path);
        }
        if let Ok(mut whiteouts) = self.whiteouts.lock() {
            whiteouts.whiteout(path.to_path_buf());
        }
        Ok(())
    }

    /// Commit the overlay state onto the base directory.
    ///
    /// Pending writes are written back with content addressing: base files
    /// whose bytes already match the delta entry are skipped. Whiteouted
    /// paths are removed from the base directory (missing files are
    /// tolerated). Every pending path is re-checked against its policy
    /// bucket (deletions against remove, writes against write) before any
    /// filesystem mutation so a commit never lands outside the
    /// allowed set, and relative paths are confined inside the canonical
    /// base directory (absolute paths stay governed by the policy gate, the
    /// same rule reads and existence checks use). On success the delta and
    /// whiteout sets are cleared, making `flush` the commit point between
    /// the sandbox's in-memory view and the real filesystem.
    pub async fn flush(&self) -> Result<(), std::io::Error> {
        let writes: Vec<(PathBuf, Vec<u8>)> = self
            .delta
            .lock()
            .map(|delta| {
                delta
                    .iter()
                    .map(|(path, data)| (path.clone(), data.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let deletions: Vec<PathBuf> = self
            .whiteouts
            .lock()
            .map(|whiteouts| whiteouts.paths())
            .unwrap_or_default();

        for rel_path in &deletions {
            self.check_path(&rel_path.to_string_lossy(), &self.remove_prefixes, "Remove")?;
        }
        for (rel_path, _) in &writes {
            self.check_path(&rel_path.to_string_lossy(), &self.write_prefixes, "Write")?;
        }
        let canonical_base = self
            .base
            .canonicalize()
            .unwrap_or_else(|_| self.base.clone());
        let mut targets: Vec<PathBuf> = Vec::with_capacity(deletions.len() + writes.len());
        for rel_path in deletions.iter().chain(writes.iter().map(|(path, _)| path)) {
            targets.push(self.confined_join(&canonical_base, rel_path)?);
        }

        // Deletions run first so a path that was deleted and rewritten ends
        // up with the fresh write.
        for full_path in targets.iter().take(deletions.len()) {
            match tokio::fs::remove_file(&full_path).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }

        for ((_, data), full_path) in writes.iter().zip(targets.iter().skip(deletions.len())) {
            if let Ok(existing) = tokio::fs::read(&full_path).await {
                if existing == *data {
                    continue;
                }
            }
            if let Some(parent) = full_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&full_path, data).await?;
        }

        if let Ok(mut delta) = self.delta.lock() {
            delta.clear();
        }
        if let Ok(mut whiteouts) = self.whiteouts.lock() {
            whiteouts.clear();
        }
        Ok(())
    }

    fn confined_join(
        &self,
        canonical_base: &Path,
        rel_path: &Path,
    ) -> Result<PathBuf, std::io::Error> {
        if rel_path.is_absolute() {
            return Ok(self.base.join(rel_path));
        }
        let full_path = canonical_base.join(rel_path);
        let scope =
            wf_types::config::file_scope::normalize_scope_path(&full_path.to_string_lossy());
        let base_scope =
            wf_types::config::file_scope::normalize_scope_path(&canonical_base.to_string_lossy());
        if !wf_types::config::file_scope::scope_path_contains(&base_scope, &scope) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "flush target '{}' escapes the sandbox base directory",
                    rel_path.display()
                ),
            ));
        }
        let mut anchor = full_path.as_path();
        while !anchor.exists() {
            match anchor.parent() {
                Some(parent) if parent != anchor => anchor = parent,
                _ => break,
            }
        }
        let canonical_anchor = anchor
            .canonicalize()
            .unwrap_or_else(|_| anchor.to_path_buf());
        if !canonical_anchor.starts_with(canonical_base) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "flush target '{}' escapes the sandbox base directory through a link",
                    rel_path.display()
                ),
            ));
        }
        Ok(full_path)
    }

    fn check_path(
        &self,
        path: &str,
        allowed: &[PathBuf],
        action: &str,
    ) -> Result<(), std::io::Error> {
        // Same normalization the Landlock layer uses: relative paths
        // resolve against the overlay base, the longest existing prefix is
        // canonicalized (so a symlink escape is judged by its target), and
        // the missing tail is normalized lexically.
        let normalized = normalize_path(path, Some(&self.base)).map_err(|reason| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{action} not allowed: {reason}"),
            )
        })?;
        if allowed.iter().any(|p| path_contains(p, &normalized)) {
            Ok(())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{action} not allowed"),
            ))
        }
    }

    pub async fn exists(&self, path: &Path) -> bool {
        if self.is_whiteouted(path) {
            return false;
        }

        if let Ok(delta) = self.delta.lock() {
            if delta.contains_key(path) {
                return true;
            }
        }

        let full_path = self.base.join(path);
        tokio::fs::try_exists(full_path).await.unwrap_or(false)
    }
}

#[async_trait::async_trait]
impl VfsProvider for OverlayVfs {
    async fn read_file(&self, path: &str) -> Result<Vec<u8>, std::io::Error> {
        self.read_file(Path::new(path)).await
    }

    async fn write_file(&self, path: &str, data: Vec<u8>) -> Result<(), std::io::Error> {
        self.write_file(Path::new(path), data).await
    }

    async fn exists(&self, path: &str) -> bool {
        self.exists(Path::new(path)).await
    }

    async fn check_read(&self, path: &str) -> Result<(), std::io::Error> {
        self.check_path(path, &self.read_prefixes, "Read")
    }

    async fn check_write(&self, path: &str) -> Result<(), std::io::Error> {
        self.check_path(path, &self.write_prefixes, "Write")
    }

    fn take_delta(&self) -> HashMap<PathBuf, Vec<u8>> {
        self.delta
            .lock()
            .map(|mut delta| delta.drain().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy_allowing(prefix: &str) -> PathPolicy {
        PathPolicy {
            allowed_read: vec![prefix.to_string()],
            allowed_write: vec![prefix.to_string()],
            allowed_remove: vec![prefix.to_string()],
            allowed_execute: vec![],
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn test_write_and_read() {
        let dir = std::env::temp_dir().join("vfs-test-overlay");
        let _ = tokio::fs::create_dir_all(&dir).await;

        let policy = PathPolicy {
            allowed_read: vec!["/tmp".to_string()],
            allowed_write: vec!["/tmp".to_string()],
            allowed_remove: vec!["/tmp".to_string()],
            allowed_execute: vec![],
        };
        let vfs = OverlayVfs::new(dir.clone(), policy);

        let test_path = Path::new("/tmp/test.txt");
        vfs.write_file(test_path, b"hello world".to_vec())
            .await
            .unwrap();

        let data = vfs.read_file(test_path).await.unwrap();
        assert_eq!(data, b"hello world");

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_write_denied_permission() {
        let dir = std::env::temp_dir().join("vfs-test-deny");
        let _ = tokio::fs::create_dir_all(&dir).await;

        let policy = PathPolicy::default();
        let vfs = OverlayVfs::new(dir.clone(), policy);

        let result = vfs.write_file(Path::new("/etc/passwd"), vec![]).await;
        assert!(result.is_err());

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_take_delta_drains_pending_writes() {
        let dir = temp_dir("vfs-test-take-delta");

        let vfs = OverlayVfs::new(dir.clone(), policy_allowing("data"));
        vfs.write_file(Path::new("data/a.txt"), b"A".to_vec())
            .await
            .unwrap();
        vfs.write_file(Path::new("data/b.txt"), b"B".to_vec())
            .await
            .unwrap();

        let delta = vfs.take_delta();
        assert_eq!(delta.len(), 2);
        assert_eq!(
            delta.get(Path::new("data/a.txt")).map(|v| v.as_slice()),
            Some(b"A".as_slice())
        );
        assert_eq!(
            delta.get(Path::new("data/b.txt")).map(|v| v.as_slice()),
            Some(b"B".as_slice())
        );

        assert!(
            vfs.take_delta().is_empty(),
            "drain must clear pending writes so repeated calls do not re-report"
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_delete_records_whiteout_and_hides_path() {
        let dir = temp_dir("vfs-test-whiteout-hide");

        let vfs = OverlayVfs::new(dir.clone(), policy_allowing("data"));
        vfs.write_file(Path::new("data/c.txt"), b"C".to_vec())
            .await
            .unwrap();
        vfs.delete_file(Path::new("data/c.txt")).await.unwrap();

        // The whiteout supersedes the pending write: nothing left to drain.
        assert!(
            vfs.take_delta().is_empty(),
            "deleted path must not appear in the write delta"
        );
        assert!(
            !vfs.exists(Path::new("data/c.txt")).await,
            "whiteouted path must report as missing"
        );
        let err = vfs.read_file(Path::new("data/c.txt")).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(
            !tokio::fs::try_exists(dir.join("data").join("c.txt"))
                .await
                .unwrap_or(true),
            "delete must not touch the base directory before flush"
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_write_after_delete_resurrects_path() {
        let dir = temp_dir("vfs-test-resurrect");

        let vfs = OverlayVfs::new(dir.clone(), policy_allowing("data"));
        vfs.delete_file(Path::new("data/d.txt")).await.unwrap();
        vfs.write_file(Path::new("data/d.txt"), b"D".to_vec())
            .await
            .unwrap();

        assert!(
            vfs.exists(Path::new("data/d.txt")).await,
            "a write after delete must resurrect the path"
        );
        assert_eq!(vfs.read_file(Path::new("data/d.txt")).await.unwrap(), b"D");

        vfs.flush().await.unwrap();
        let flushed = tokio::fs::read(dir.join("data").join("d.txt")).await;
        assert_eq!(flushed.unwrap(), b"D");

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_flush_commits_writes_and_deletions_to_base() {
        let dir = temp_dir("vfs-test-flush-commit");
        let data_dir = dir.join("data");
        tokio::fs::create_dir_all(&data_dir).await.unwrap();
        tokio::fs::write(data_dir.join("gone.txt"), b"OLD")
            .await
            .unwrap();
        tokio::fs::write(data_dir.join("same.txt"), b"SAME")
            .await
            .unwrap();

        let vfs = OverlayVfs::new(dir.clone(), policy_allowing("data"));
        vfs.write_file(Path::new("data/made.txt"), b"made".to_vec())
            .await
            .unwrap();
        vfs.write_file(Path::new("data/nested/deep.txt"), b"deep".to_vec())
            .await
            .unwrap();
        // Identical to the base copy: flush must skip rewriting it.
        vfs.write_file(Path::new("data/same.txt"), b"SAME".to_vec())
            .await
            .unwrap();
        vfs.delete_file(Path::new("data/gone.txt")).await.unwrap();

        vfs.flush().await.unwrap();

        assert_eq!(
            tokio::fs::read(data_dir.join("made.txt")).await.unwrap(),
            b"made"
        );
        assert_eq!(
            tokio::fs::read(data_dir.join("nested").join("deep.txt"))
                .await
                .unwrap(),
            b"deep",
            "flush must create missing parent directories"
        );
        assert_eq!(
            tokio::fs::read(data_dir.join("same.txt")).await.unwrap(),
            b"SAME"
        );
        assert!(
            !tokio::fs::try_exists(data_dir.join("gone.txt"))
                .await
                .unwrap_or(true),
            "whiteouted path must be removed from the base directory"
        );

        // Commit clears the state: drained delta is empty and reads fall
        // through to the base directory.
        assert!(vfs.take_delta().is_empty());
        assert_eq!(
            vfs.read_file(Path::new("data/made.txt")).await.unwrap(),
            b"made"
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_flush_tolerates_missing_whiteouted_base_file() {
        let dir = temp_dir("vfs-test-flush-missing");

        let vfs = OverlayVfs::new(dir.clone(), policy_allowing("data"));
        vfs.delete_file(Path::new("data/never-existed.txt"))
            .await
            .unwrap();

        vfs.flush()
            .await
            .expect("deleting a non-existent base file must not fail flush");

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn test_delete_requires_remove_bucket_not_just_write() {
        let dir = temp_dir("vfs-test-remove-bucket");
        std::fs::create_dir_all(dir.join("data")).unwrap();

        let policy = PathPolicy {
            allowed_read: vec!["data".to_string()],
            allowed_write: vec!["data".to_string()],
            allowed_remove: vec![],
            allowed_execute: vec![],
        };
        let vfs = OverlayVfs::new(dir.clone(), policy);
        let err = vfs.delete_file(Path::new("data/x.txt")).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("Remove"), "error: {err}");

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_symlink_escape_is_denied_by_canonical_prefix() {
        let dir = temp_dir("vfs-test-symlink-escape");
        let ws = dir.join("ws");
        let outside = dir.join("outside");
        tokio::fs::create_dir_all(&ws).await.unwrap();
        tokio::fs::create_dir_all(&outside).await.unwrap();
        tokio::fs::write(outside.join("secret.txt"), b"s")
            .await
            .unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();

        let ws_text = ws.to_string_lossy().into_owned();
        let vfs = OverlayVfs::new(
            dir.clone(),
            PathPolicy {
                allowed_read: vec![ws_text.clone()],
                allowed_write: vec![ws_text],
                allowed_remove: vec![],
                allowed_execute: vec![],
            },
        );

        // Lexically inside the workspace, canonically outside: the check
        // must follow the link target, like the kernel does.
        let escape = ws.join("link").join("secret.txt");
        let err = vfs.read_file(&escape).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

        // A `..` tail that stays inside after lexical resolution passes.
        let inside = ws.join("missing/../ok.txt");
        vfs.write_file(&inside, b"ok".to_vec()).await.unwrap();

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
