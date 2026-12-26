use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use wf_common::lock::lock_ok;
use wf_types::workspace_collaboration::{
    FileConflictKind, FileConflictMode, FileConflictNotice, WorkspaceCoordinatorEvent,
};

use super::{
    is_external_source, mtime_ms, now_ms, FileConflictRecord, FileObservation, LastWriter,
    WorkspaceCoordinator,
};

/// Result of the read-only pre-write conflict check.
#[derive(Debug, Clone, Default)]
pub struct PreflightOutcome {
    pub notices: Vec<FileConflictNotice>,
    pub mode: FileConflictMode,
    pub requires_ack: bool,
    pub verification_failed: bool,
}

impl PreflightOutcome {
    /// Model-visible warning text (empty when there is no notice).
    pub fn warning_text(&self) -> String {
        if self.notices.is_empty() {
            return String::new();
        }
        self.notices
            .iter()
            .map(FileConflictNotice::summary_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn is_blocking(&self) -> bool {
        self.requires_ack
    }
}

#[derive(Debug, Clone)]
struct CheckpointTouch {
    source: String,
    timestamp: i64,
    hash: Option<String>,
    snapshot_id: Option<String>,
}

impl WorkspaceCoordinator {
    /// Record a full-content observation for one execution. Partial or
    /// truncated reads must not call this so they never become a baseline.
    pub fn record_observation(
        &self,
        execution_id: &str,
        path: &Path,
        hash: String,
        size: u64,
        mtime_ms: Option<i64>,
        snapshot_id: Option<String>,
    ) {
        if !self.config().enabled {
            return;
        }
        let normalized = self.normalize_path(path);
        if self.relative_to_workspace(&normalized).is_none() {
            return;
        }
        let entry = FileObservation {
            hash,
            size,
            mtime_ms,
            recorded_at: now_ms(),
            snapshot_id,
        };
        let execution_map = self
            .inner
            .observations
            .entry(execution_id.to_string())
            .or_default();
        execution_map.insert(normalized, entry);
    }

    /// Record a full read by computing the SHA-256 of the bytes the caller
    /// actually returned.
    pub fn record_read(&self, execution_id: &str, path: &Path, content: &[u8]) {
        let hash = crate::sha256_hex(content);
        let mtime = std::fs::metadata(path).ok().as_ref().and_then(mtime_ms);
        self.record_observation(execution_id, path, hash, content.len() as u64, mtime, None);
    }

    /// Record a successful mutation: update the observation baseline, the
    /// last-writer attribution, the recent change list and the epoch.
    pub fn record_write(&self, execution_id: &str, path: &Path, hash: &str, tool: &str) -> u64 {
        if !self.config().enabled {
            return self.current_epoch();
        }
        let normalized = self.normalize_path(path);
        let Some(_rel) = self.relative_to_workspace(&normalized) else {
            return self.current_epoch();
        };
        let now = now_ms();
        let session_id = self.resolve_session(execution_id);
        let size = std::fs::metadata(&normalized)
            .map(|meta| meta.len())
            .unwrap_or(0);
        let mtime = std::fs::metadata(&normalized)
            .ok()
            .as_ref()
            .and_then(mtime_ms);
        self.record_observation(
            execution_id,
            &normalized,
            hash.to_string(),
            size,
            mtime,
            None,
        );
        self.insert_last_writer(
            normalized.clone(),
            LastWriter {
                execution_id: execution_id.to_string(),
                session_id: session_id.clone(),
                actor: None,
                tool: Some(tool.to_string()),
                hash: Some(hash.to_string()),
                timestamp: now,
                snapshot_id: None,
            },
        );
        if let Some(session_id) = session_id.as_deref() {
            self.heartbeat_session(session_id);
        }
        self.record_change(
            &normalized,
            &format!("tool:{tool}"),
            session_id,
            Some(execution_id.to_string()),
            now,
            true,
        )
    }

    /// Record an external modification observed by an API/watcher path.
    pub fn record_external_modification(
        &self,
        path: &Path,
        source: &str,
        hash: Option<&str>,
    ) -> u64 {
        let normalized = self.normalize_path(path);
        let now = now_ms();
        self.insert_last_writer(
            normalized.clone(),
            LastWriter {
                execution_id: source.to_string(),
                session_id: None,
                actor: Some(source.to_string()),
                tool: None,
                hash: hash.map(str::to_string),
                timestamp: now,
                snapshot_id: None,
            },
        );
        self.record_change(&normalized, source, None, None, now, true)
    }

    /// Query the checkpoint provenance for the newest recorded change of a
    /// workspace-relative path. A missing checkpoint manager is not an error;
    /// a failing provenance query is returned so strict mode can fail closed.
    fn checkpoint_latest(&self, normalized: &Path) -> Result<Option<CheckpointTouch>, String> {
        let manager = self
            .inner
            .checkpoint
            .read()
            .map_err(|_| "checkpoint manager lock poisoned".to_string())?
            .clone();
        let Some(manager) = manager else {
            return Ok(None);
        };
        let Some(rel) = self.relative_to_workspace(normalized) else {
            return Ok(None);
        };
        let changes = manager
            .list_changes_by_path(&rel, None)
            .map_err(|err| err.to_string())?;
        let Some(latest) = changes.into_iter().max_by_key(|summary| summary.timestamp) else {
            return Ok(None);
        };
        Ok(Some(CheckpointTouch {
            source: latest.source,
            timestamp: latest.timestamp,
            hash: (!latest.hash.is_empty()).then_some(latest.hash),
            snapshot_id: Some(latest.snapshot_id),
        }))
    }

    fn touch_to_writer(&self, touch: CheckpointTouch) -> LastWriter {
        let session_id = self.session_from_source(&touch.source);
        LastWriter {
            execution_id: touch.source.clone(),
            session_id,
            actor: Some(touch.source),
            tool: None,
            hash: touch.hash,
            timestamp: touch.timestamp,
            snapshot_id: touch.snapshot_id,
        }
    }

    /// Snapshot the observation hashes of one execution for call-level
    /// baseline tracking. Parallel tool calls receive their own snapshot so
    /// two writes in one batch still detect each other's effect.
    pub fn observation_hashes(&self, execution_id: &str) -> HashMap<PathBuf, String> {
        let Some(map) = self.inner.observations.get(execution_id) else {
            return HashMap::new();
        };
        map.iter()
            .map(|entry| (entry.key().clone(), entry.value().hash.clone()))
            .collect()
    }

    /// Read-only pre-write conflict check. Produces notices according to the
    /// effective conflict mode. `current_hash` may be passed when the caller
    /// already read the current bytes; otherwise the file is hashed here.
    pub fn preflight_write(
        &self,
        execution_id: &str,
        path: &Path,
        current_hash: Option<&str>,
        tool: &str,
        mode_override: Option<FileConflictMode>,
        force: bool,
    ) -> PreflightOutcome {
        self.preflight_write_with_baseline(
            execution_id,
            path,
            current_hash,
            tool,
            mode_override,
            force,
            None,
        )
    }

    /// Pre-write conflict check using an explicit call-level baseline snapshot
    /// instead of the live execution ledger.
    pub fn preflight_write_with_baseline(
        &self,
        execution_id: &str,
        path: &Path,
        current_hash: Option<&str>,
        _tool: &str,
        mode_override: Option<FileConflictMode>,
        force: bool,
        baseline: Option<&HashMap<PathBuf, String>>,
    ) -> PreflightOutcome {
        let config = self.config();
        let mode = mode_override.unwrap_or(config.file_conflict_mode);
        if !config.enabled || mode == FileConflictMode::Off {
            return PreflightOutcome {
                mode,
                ..Default::default()
            };
        }
        let Some(session_id) = self.resolve_session(execution_id) else {
            let blocking = mode == FileConflictMode::RequireAck && !force;
            if blocking {
                tracing::warn!(
                    execution = %execution_id,
                    "workspace conflict preflight could not resolve session ownership; refusing in require_ack mode"
                );
            }
            return PreflightOutcome {
                notices: Vec::new(),
                mode,
                requires_ack: blocking,
                verification_failed: true,
            };
        };
        let normalized = self.normalize_path(path);
        let Some(rel_path) = self.relative_to_workspace(&normalized) else {
            return PreflightOutcome {
                mode,
                ..Default::default()
            };
        };
        let mut observation = self
            .inner
            .observations
            .get(execution_id)
            .and_then(|map| map.get(&normalized).map(|entry| entry.clone()));
        if let Some(baseline) = baseline {
            match baseline.get(&normalized) {
                Some(hash) => {
                    if let Some(entry) = observation.as_mut() {
                        entry.hash = hash.clone();
                    } else {
                        observation = Some(FileObservation {
                            hash: hash.clone(),
                            size: 0,
                            mtime_ms: None,
                            recorded_at: 0,
                            snapshot_id: None,
                        });
                    }
                }
                None => observation = None,
            }
        }
        let current_hash = match current_hash {
            Some(hash) => Some(hash.to_string()),
            None => match std::fs::read(&normalized) {
                Ok(bytes) => Some(crate::sha256_hex(&bytes)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    tracing::warn!(
                        execution = %execution_id,
                        path = %normalized.display(),
                        error = %err,
                        "workspace conflict preflight could not hash target"
                    );
                    let blocking = mode == FileConflictMode::RequireAck && !force;
                    return PreflightOutcome {
                        notices: Vec::new(),
                        mode,
                        requires_ack: blocking,
                        verification_failed: true,
                    };
                }
            },
        };
        let hash_changed = observation
            .as_ref()
            .is_some_and(|obs| Some(&obs.hash) != current_hash.as_ref());

        let memory = self
            .inner
            .last_writers
            .get(&normalized)
            .map(|entry| entry.clone());
        let checkpoint = match self.checkpoint_latest(&normalized) {
            Ok(checkpoint) => checkpoint,
            Err(err) => {
                tracing::warn!(
                    execution = %execution_id,
                    path = %normalized.display(),
                    error = %err,
                    "workspace conflict preflight could not query checkpoint provenance"
                );
                if mode == FileConflictMode::RequireAck && !force {
                    return PreflightOutcome {
                        notices: Vec::new(),
                        mode,
                        requires_ack: true,
                        verification_failed: true,
                    };
                }
                None
            }
        };
        let checkpoint_session = checkpoint
            .as_ref()
            .and_then(|touch| self.session_from_source(&touch.source));
        let checkpoint_external = checkpoint
            .as_ref()
            .is_some_and(|touch| is_external_source(&touch.source));
        let writer = match (memory, checkpoint) {
            (Some(mem), Some(touch)) => {
                let newer = touch.timestamp > mem.timestamp;
                let overrides = newer
                    && (checkpoint_external
                        || checkpoint_session
                            .as_deref()
                            .is_some_and(|other| other != session_id));
                if overrides {
                    Some(self.touch_to_writer(touch))
                } else {
                    Some(mem)
                }
            }
            (Some(mem), None) => Some(mem),
            (None, Some(touch)) => Some(self.touch_to_writer(touch)),
            (None, None) => None,
        };

        let registered_at = self
            .inner
            .sessions
            .get(&session_id)
            .map(|entry| entry.registered_at)
            .unwrap_or(0);
        let mut notices = Vec::new();
        match writer {
            Some(writer) => {
                let writer_hash_matches = writer.hash.as_deref().is_some()
                    && writer.hash.as_deref() == current_hash.as_deref();
                let writer_session = writer.session_id.clone().or_else(|| {
                    if is_external_source(&writer.execution_id) {
                        None
                    } else {
                        self.resolve_session(&writer.execution_id)
                    }
                });
                let writer_external = writer_session.is_none()
                    && (is_external_source(&writer.execution_id)
                        || writer.actor.as_deref().is_some_and(is_external_source)
                        || writer.tool.as_deref() == Some("external"));
                match writer_session.as_deref() {
                    Some(other) if other != session_id => {
                        let already_observed = observation.as_ref().is_some_and(|obs| {
                            !hash_changed && obs.recorded_at >= writer.timestamp
                        });
                        if !already_observed {
                            let active = self.session_is_active(other);
                            notices.push(FileConflictNotice {
                                path: rel_path.clone(),
                                kind: if active {
                                    FileConflictKind::OtherSessionModified
                                } else {
                                    FileConflictKind::InactiveSessionModified
                                },
                                other_session_id: Some(other.to_string()),
                                other_session_title: self.session_title(other),
                                other_actor: Some(
                                    writer
                                        .actor
                                        .clone()
                                        .unwrap_or_else(|| writer.execution_id.clone()),
                                ),
                                other_tool: writer.tool.clone(),
                                last_changed_at: Some(writer.timestamp),
                                observed_hash: observation.as_ref().map(|obs| obs.hash.clone()),
                                current_hash: current_hash.clone(),
                                snapshot_id: writer.snapshot_id.clone(),
                                other_active: active,
                                external: false,
                            });
                        }
                    }
                    Some(_) => {
                        // Same scheduling domain (session + its sub-agents):
                        // suppress cross-session attribution, but still warn
                        // whenever this call's observed baseline is stale so
                        // a parent or parallel call cannot silently overwrite
                        // same-domain edits.
                        if hash_changed {
                            notices.push(self.baseline_notice(
                                &rel_path,
                                observation.as_ref(),
                                current_hash.as_ref(),
                                writer.snapshot_id.clone(),
                            ));
                        }
                    }
                    None => {
                        if writer_external {
                            let changed_after_observation = observation
                                .as_ref()
                                .map(|obs| {
                                    writer.timestamp >= obs.recorded_at
                                        || hash_changed
                                        || !writer_hash_matches
                                })
                                .unwrap_or(
                                    writer.timestamp >= registered_at || !writer_hash_matches,
                                );
                            if changed_after_observation {
                                notices.push(FileConflictNotice {
                                    path: rel_path.clone(),
                                    kind: FileConflictKind::ExternalModified,
                                    other_session_id: None,
                                    other_session_title: None,
                                    other_actor: Some(
                                        writer
                                            .actor
                                            .clone()
                                            .unwrap_or_else(|| writer.execution_id.clone()),
                                    ),
                                    other_tool: writer.tool.clone(),
                                    last_changed_at: Some(writer.timestamp),
                                    observed_hash: observation.as_ref().map(|obs| obs.hash.clone()),
                                    current_hash: current_hash.clone(),
                                    snapshot_id: writer.snapshot_id.clone(),
                                    other_active: false,
                                    external: true,
                                });
                            }
                        } else if hash_changed {
                            notices.push(self.baseline_notice(
                                &rel_path,
                                observation.as_ref(),
                                current_hash.as_ref(),
                                writer.snapshot_id.clone(),
                            ));
                        }
                    }
                }
            }
            None => {
                if hash_changed {
                    notices.push(self.baseline_notice(
                        &rel_path,
                        observation.as_ref(),
                        current_hash.as_ref(),
                        None,
                    ));
                }
            }
        }

        if !notices.is_empty() {
            let now = now_ms();
            let dedup_key = format!(
                "{execution_id}|{}|{:?}|{}",
                rel_path, notices[0].kind, session_id
            );
            let first_report = lock_ok(self.inner.reported_conflicts.lock()).insert(dedup_key);
            if first_report {
                let record = FileConflictRecord {
                    notice: notices[0].clone(),
                    execution_id: execution_id.to_string(),
                    session_id: Some(session_id.clone()),
                    mode,
                    detected_at: now,
                };
                self.push_conflict(record);
                self.emit(WorkspaceCoordinatorEvent::FileConflict {
                    workspace_root: self.inner.root.to_string_lossy().into_owned(),
                    execution_id: execution_id.to_string(),
                    session_id: Some(session_id),
                    notice: notices[0].clone(),
                    detected_at: now,
                });
            }
        }
        let requires_ack = mode == FileConflictMode::RequireAck && !notices.is_empty() && !force;
        PreflightOutcome {
            notices,
            mode,
            requires_ack,
            verification_failed: false,
        }
    }

    fn baseline_notice(
        &self,
        rel_path: &str,
        observation: Option<&FileObservation>,
        current_hash: Option<&String>,
        snapshot_id: Option<String>,
    ) -> FileConflictNotice {
        FileConflictNotice {
            path: rel_path.to_string(),
            kind: FileConflictKind::BaselineChanged,
            other_session_id: None,
            other_session_title: None,
            other_actor: None,
            other_tool: None,
            last_changed_at: observation.map(|obs| obs.recorded_at),
            observed_hash: observation.map(|obs| obs.hash.clone()),
            current_hash: current_hash.cloned(),
            snapshot_id: snapshot_id
                .or_else(|| observation.and_then(|obs| obs.snapshot_id.clone())),
            other_active: false,
            external: false,
        }
    }

    /// Snapshot of the observation baselines held for one execution.
    pub fn execution_observations(
        &self,
        execution_id: &str,
    ) -> Vec<super::WorkspaceFileObservation> {
        let Some(map) = self.inner.observations.get(execution_id) else {
            return Vec::new();
        };
        let mut observations: Vec<super::WorkspaceFileObservation> = map
            .iter()
            .map(|entry| super::WorkspaceFileObservation {
                path: entry.key().to_string_lossy().into_owned(),
                hash: entry.value().hash.clone(),
                size: entry.value().size,
                mtime_ms: entry.value().mtime_ms,
                recorded_at: entry.value().recorded_at,
                snapshot_id: entry.value().snapshot_id.clone(),
            })
            .collect();
        observations.sort_by(|a, b| a.path.cmp(&b.path));
        observations
    }

    /// Remove all recorded observations and writers for a path (used by
    /// tests and explicit resets).
    pub fn forget_path(&self, path: &Path) {
        let normalized = self.normalize_path(path);
        self.inner.last_writers.remove(&normalized);
        for map in self.inner.observations.iter() {
            map.value().remove(&normalized);
        }
    }

    /// Symbols kept for API query helpers.
    pub fn conflict_notices_for_execution(&self, execution_id: &str) -> Vec<FileConflictNotice> {
        let conflicts = lock_ok(self.inner.conflicts.lock());
        conflicts
            .iter()
            .filter(|record| record.execution_id == execution_id)
            .map(|record| record.notice.clone())
            .collect()
    }

    pub fn has_unreported_conflict(&self, execution_id: &str) -> bool {
        let conflicts = lock_ok(self.inner.conflicts.lock());
        let seen: HashSet<String> = conflicts
            .iter()
            .filter(|record| record.execution_id == execution_id)
            .map(|record| record.notice.path.clone())
            .collect();
        !seen.is_empty()
    }
}
