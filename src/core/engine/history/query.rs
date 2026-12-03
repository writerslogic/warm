// Copyright 2024-2026 WritersLogic Contributors
// SPDX-License-Identifier: Apache-2.0

use serde::{Deserialize, Serialize};

use super::{
    check_control, DocumentRecord, DocumentResult, HistoryBounds, HistoryControl, HistoryOptions,
    HistoryRevision, HistoryView, JournalPosition, Millis, Result, SearchOptions, WarmCore,
};

/// A retained boundary or an ingest time in milliseconds.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum HistoryTarget {
    Position(JournalPosition),
    TimeMs(Millis),
}

/// Read-only access to retained document and raw vector history.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HistoryRequest {
    /// Discover the currently retained boundaries.
    Bounds,
    /// Read one document at a boundary.
    Document { at: HistoryTarget, id: String },
    /// Retrieve passages at a boundary using lexical and supplied dense query signals.
    Search {
        at: HistoryTarget,
        query: String,
        #[serde(default)]
        options: Box<SearchOptions>,
    },
    /// Read a raw sparse hypervector at a boundary.
    Vector { at: HistoryTarget, id: String },
    /// List revisions visible at any boundary in a closed interval.
    Revisions {
        from: JournalPosition,
        to: JournalPosition,
        #[serde(default = "default_revision_limit")]
        limit: usize,
    },
}

fn default_revision_limit() -> usize {
    100
}

/// Active indices of a retained raw hypervector.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HistoricalVector {
    pub dimensions: usize,
    pub indices: Vec<u32>,
}

/// A response to a read-only history request.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HistoryResponse {
    /// Bounds for the live journal generation.
    Bounds { bounds: HistoryBounds },
    /// The document, if it existed at the resolved position.
    Document {
        position: JournalPosition,
        document: Option<DocumentRecord>,
    },
    /// The search hits at the resolved position.
    Search {
        position: JournalPosition,
        results: Vec<DocumentResult>,
    },
    /// The vector, if it existed at the resolved position.
    Vector {
        position: JournalPosition,
        vector: Option<HistoricalVector>,
    },
    /// Metadata describing the revisions in the requested interval.
    Revisions { revisions: Vec<HistoryRevision> },
}

impl WarmCore {
    /// Executes a history request on the live journal generation. Compaction invalidates old
    /// generations, including after a purge. All reads use the same pinned generation.
    ///
    /// # Errors
    ///
    /// Returns a [`super::HistoryError`] for an unavailable position or exceeded bound, and a
    /// [`super::HistoryRequestError`] for invalid queries or interruption.
    pub fn query_history(
        &self,
        request: &HistoryRequest,
        options: &HistoryOptions,
        control: Option<&HistoryControl>,
    ) -> Result<HistoryResponse> {
        check_control(control)?;
        let result = match request {
            HistoryRequest::Bounds => {
                let pinned = self.pin_history(control)?;
                HistoryResponse::Bounds {
                    bounds: Self::pinned_bounds(&pinned),
                }
            }
            HistoryRequest::Revisions { from, to, limit } => HistoryResponse::Revisions {
                revisions: self.history_revisions_controlled(
                    from,
                    to,
                    *limit,
                    options.max_state_bytes,
                    control,
                )?,
            },
            HistoryRequest::Document { at, id } => {
                self.read_history_target(at, options, control, |view, position| {
                    Ok(HistoryResponse::Document {
                        document: view.read_document(id)?,
                        position,
                    })
                })?
            }
            HistoryRequest::Search {
                at,
                query,
                options: search,
            } => self.read_history_target(at, options, control, |view, position| {
                Ok(HistoryResponse::Search {
                    results: view.search(query, search)?,
                    position,
                })
            })?,
            HistoryRequest::Vector { at, id } => {
                self.read_history_target(at, options, control, |view, position| {
                    Ok(HistoryResponse::Vector {
                        vector: view.state.vectors.get(id).map(|vector| HistoricalVector {
                            dimensions: vector.dim,
                            indices: vector.indices().to_vec(),
                        }),
                        position,
                    })
                })?
            }
        };
        check_control(control)?;
        Ok(result)
    }

    fn read_history_target(
        &self,
        at: &HistoryTarget,
        options: &HistoryOptions,
        control: Option<&HistoryControl>,
        read: impl FnOnce(HistoryView<'_>, JournalPosition) -> Result<HistoryResponse>,
    ) -> Result<HistoryResponse> {
        let pinned = self.pin_history(control)?;
        let position = match at {
            HistoryTarget::Position(position) => position.clone(),
            HistoryTarget::TimeMs(time) => self.resolve_pinned(&pinned, *time, control)?.position,
        };
        let view = self.history_view_pinned(&pinned, &position, options, control)?;
        check_control(control)?;
        read(view, position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HistoryError, HistoryRequestError};
    use std::time::Instant;

    #[test]
    fn interval_counts_only_revisions_visible_at_atomic_boundaries() -> Result<()> {
        use crate::core::engine::BatchOp;

        let directory = tempfile::tempdir()?;
        let core = WarmCore::new(256, Some(directory.path().display().to_string()), None)?;
        let options = HistoryOptions::default();
        let document = |version| {
            Ok::<_, serde_json::Error>(BatchOp::Memorize {
                document: serde_json::from_value(serde_json::json!({
                    "id": "doc", "version": version, "text": "evidence"
                }))?,
            })
        };
        let start = core.journal_position();
        core.write_batch(vec![document("hidden")?, document("visible")?])?;
        let end = core.journal_position();
        let request = HistoryRequest::Revisions {
            from: start,
            to: end,
            limit: 1,
        };
        let HistoryResponse::Revisions { revisions } =
            core.query_history(&request, &options, None)?
        else {
            panic!("revisions expected")
        };
        assert_eq!(revisions.len(), 1);
        assert_eq!(revisions[0].version.as_deref(), Some("visible"));
        let small = HistoryOptions { max_state_bytes: 1 };
        let error = core.query_history(&request, &small, None).unwrap_err();
        assert_eq!(
            error.downcast_ref::<HistoryError>(),
            Some(&HistoryError::StateTooLarge { limit: 1 })
        );
        Ok(())
    }

    #[test]
    fn history_does_not_wait_past_deadline_for_compaction() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let core = WarmCore::new(256, Some(directory.path().display().to_string()), None)?;
        let options = HistoryOptions::default();
        let _compaction = core.compaction.lock();
        let deadline =
            HistoryControl::with_deadline(Instant::now() + std::time::Duration::from_millis(10));
        let error = core
            .query_history(&HistoryRequest::Bounds, &options, Some(&deadline))
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<HistoryRequestError>(),
            Some(&HistoryRequestError::DeadlineExceeded)
        );
        let cancelled = HistoryControl::default();
        cancelled.clone().cancel();
        let error = core
            .query_history(&HistoryRequest::Bounds, &options, Some(&cancelled))
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<HistoryRequestError>(),
            Some(&HistoryRequestError::Cancelled)
        );
        Ok(())
    }
}
