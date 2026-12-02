use serde::{Deserialize, Serialize};

use crate::message::Message;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowVariableInput {
    pub source_path: String,
    pub internal_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowVariableOutput {
    pub internal_name: String,
    pub target_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowMessageInput {
    pub source_context_id: String,
    pub internal_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_messages: Option<Vec<Message>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_history: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowMessageOutput {
    pub internal_name: String,
    pub target_context_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowDataInput {
    pub parent_field: String,
    pub internal_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowDataOutput {
    pub internal_name: String,
    pub output_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowStartConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable_inputs: Option<Vec<WorkflowVariableInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_inputs: Option<Vec<WorkflowMessageInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_inputs: Option<Vec<WorkflowDataInput>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowEndConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variable_outputs: Option<Vec<WorkflowVariableOutput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_outputs: Option<Vec<WorkflowMessageOutput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_outputs: Option<Vec<WorkflowDataOutput>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_mapping_new_fields_roundtrip() {
        let input = WorkflowMessageInput {
            source_context_id: "chat".to_string(),
            internal_name: "seeded".to_string(),
            required: Some(true),
            default_messages: None,
            include_history: Some(true),
            output_mode: Some("append".to_string()),
            description: None,
        };
        let json = serde_json::to_value(&input).expect("input must serialize");
        assert_eq!(json["include_history"], serde_json::json!(true));
        assert_eq!(json["output_mode"], serde_json::json!("append"));
        let back: WorkflowMessageInput =
            serde_json::from_value(json).expect("input must parse");
        assert_eq!(back, input);

        let output = WorkflowMessageOutput {
            internal_name: "seeded".to_string(),
            target_context_id: "merged".to_string(),
            required: Some(true),
            output_mode: Some("replace".to_string()),
            description: None,
        };
        let json = serde_json::to_value(&output).expect("output must serialize");
        let back: WorkflowMessageOutput =
            serde_json::from_value(json).expect("output must parse");
        assert_eq!(back, output);
    }

    #[test]
    fn message_mapping_legacy_json_still_parses() {
        let input: WorkflowMessageInput = serde_json::from_value(serde_json::json!({
            "source_context_id": "chat",
            "internal_name": "seeded",
        }))
        .expect("legacy input must parse");
        assert_eq!(input.include_history, None);
        assert_eq!(input.output_mode, None);
        let output: WorkflowMessageOutput = serde_json::from_value(serde_json::json!({
            "internal_name": "seeded",
            "target_context_id": "merged",
        }))
        .expect("legacy output must parse");
        assert_eq!(output.required, None);
        assert_eq!(output.output_mode, None);
    }
}
