//! Transport types shared by the draft routes of every definition kind.
//!
//! A draft is validated and promoted the same way whatever kind of
//! definition it carries, so both kinds answer with the same issue shape.

use serde::Serialize;
use utoipa::ToSchema;

/// One validation issue on a draft: dotted field path plus message.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ValidationIssueDoc {
    pub(crate) field: String,
    pub(crate) message: String,
}

impl From<wf_types::ValidationError> for ValidationIssueDoc {
    fn from(view: wf_types::ValidationError) -> Self {
        Self {
            field: view.field,
            message: view.message,
        }
    }
}

/// Uniform response of every draft promotion: non-blocking validation
/// warnings plus the impact on definitions referencing the promoted one.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct PromotionDoc {
    pub(crate) warnings: Vec<ValidationIssueDoc>,
    pub(crate) impact: crate::api::system::dependencies::PromoteReportDoc,
}


/// Aggregated validation status of one draft.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DraftValidationStatusDoc {
    Valid,
    Invalid,
    Unavailable,
}

impl From<wf_api::DraftValidationStatus> for DraftValidationStatusDoc {
    fn from(status: wf_api::DraftValidationStatus) -> Self {
        match status {
            wf_api::DraftValidationStatus::Valid => Self::Valid,
            wf_api::DraftValidationStatus::Invalid => Self::Invalid,
            wf_api::DraftValidationStatus::Unavailable => Self::Unavailable,
        }
    }
}

/// Structured validation result returned by draft list, detail and validate
/// endpoints. Invalid drafts are a normal 200 outcome, not an HTTP error.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DraftValidationDoc {
    pub(crate) status: DraftValidationStatusDoc,
    pub(crate) errors: Vec<ValidationIssueDoc>,
    pub(crate) warnings: Vec<ValidationIssueDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
}

impl From<wf_api::DraftValidation> for DraftValidationDoc {
    fn from(validation: wf_api::DraftValidation) -> Self {
        Self {
            status: validation.status.into(),
            errors: validation
                .errors
                .into_iter()
                .map(ValidationIssueDoc::from)
                .collect(),
            warnings: validation
                .warnings
                .into_iter()
                .map(ValidationIssueDoc::from)
                .collect(),
            message: validation.message,
        }
    }
}

/// List-level summary of one draft with aggregated validation.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DraftSummaryDoc {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) updated_at: i64,
    pub(crate) validation: DraftValidationDoc,
}

impl From<wf_api::DraftSummary> for DraftSummaryDoc {
    fn from(summary: wf_api::DraftSummary) -> Self {
        Self {
            id: summary.id,
            name: summary.name,
            updated_at: summary.updated_at,
            validation: summary.validation.into(),
        }
    }
}

/// Draft detail: summary + validation + the definition document. The
/// document payload stays per-kind JSON for now (see the OpenAPI allowlist);
/// metadata and validation are strongly typed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DraftDetailDoc {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) updated_at: i64,
    pub(crate) validation: DraftValidationDoc,
    pub(crate) definition: serde_json::Value,
}

impl DraftDetailDoc {
    pub(crate) fn new<D: Serialize>(
        id: impl Into<String>,
        name: impl Into<String>,
        updated_at: i64,
        validation: wf_api::DraftValidation,
        definition: &D,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            updated_at,
            validation: validation.into(),
            definition: serde_json::to_value(definition).unwrap_or(serde_json::Value::Null),
        }
    }
}

/// One per-draft outcome of `promote-all`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct PromoteAllItemDoc {
    pub(crate) id: String,
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) report: Option<crate::api::system::dependencies::PromoteReportDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Lifecycle view of a definition id.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LifecycleStatusDoc {
    Draft,
    Formal,
    Expired,
}

impl From<wf_api::LifecycleStatus> for LifecycleStatusDoc {
    fn from(status: wf_api::LifecycleStatus) -> Self {
        match status {
            wf_api::LifecycleStatus::Draft => Self::Draft,
            wf_api::LifecycleStatus::Formal => Self::Formal,
            wf_api::LifecycleStatus::Expired => Self::Expired,
        }
    }
}
