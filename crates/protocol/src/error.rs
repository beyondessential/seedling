use std::fmt;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

// spec: WIRE#error-codes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    NotInstalled,
    AlreadyInstalled,
    OperationInProgress,
    AlreadyQueued,
    RequirementsInvalid,
    ScriptError,
    // spec: PRM#validation
    ValidationFailed,
    // spec: WIRE#error-codes
    EvaluationRunaway,
    // spec: DEFN#bundle-rules
    BundleInvalid,
    // spec: DEFN#seedling-version-support
    UnsupportedSeedling,
    // spec: DEFN#fetching
    FetchFailed,
    // spec: IMGM#removing-an-image
    ImageInUse,
    // spec: DEFN#registry-access
    RegistryNotAllowed,
    ServerBusy,
    Internal,
    // spec: WIRE#error-codes
    NotEnrolled,
    // spec: WIRE#error-codes
    CanopyRefused,
    // spec: WIRE#error-codes
    CanopyUnreachable,
    // spec: WIRE#error-codes
    MeshUnavailable,
    // spec: WIRE#error-codes
    MeshRefused,
    // spec: WIRE#error-codes
    MeshUnreachable,
}

impl ErrorCode {
    /// The name the code goes by on the wire.
    ///
    /// Matched exhaustively, so a code added to the enum does not compile
    /// until it is named here, and the serialisation test holds this to what
    /// serde writes.
    // spec: WIRE#error-codes
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::NotInstalled => "not_installed",
            Self::AlreadyInstalled => "already_installed",
            Self::OperationInProgress => "operation_in_progress",
            Self::AlreadyQueued => "already_queued",
            Self::RequirementsInvalid => "requirements_invalid",
            Self::ScriptError => "script_error",
            Self::ValidationFailed => "validation_failed",
            Self::EvaluationRunaway => "evaluation_runaway",
            Self::BundleInvalid => "bundle_invalid",
            Self::UnsupportedSeedling => "unsupported_seedling",
            Self::FetchFailed => "fetch_failed",
            Self::ImageInUse => "image_in_use",
            Self::RegistryNotAllowed => "registry_not_allowed",
            Self::ServerBusy => "server_busy",
            Self::Internal => "internal",
            Self::NotEnrolled => "not_enrolled",
            Self::CanopyRefused => "canopy_refused",
            Self::CanopyUnreachable => "canopy_unreachable",
            Self::MeshUnavailable => "mesh_unavailable",
            Self::MeshRefused => "mesh_refused",
            Self::MeshUnreachable => "mesh_unreachable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OiError {
    pub code: ErrorCode,
    pub message: String,
}

impl OiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::RequirementsInvalid, message)
    }

    pub fn script_error(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ScriptError, message)
    }

    /// A failure inside the server, such as a failed database read: never
    /// an answer about what was asked for.
    // spec: WIRE#error-codes
    pub fn internal(message: impl fmt::Display) -> Self {
        Self::new(ErrorCode::Internal, message.to_string())
    }
}

pub type HandlerResult = Result<Value, OiError>;

/// What a request is answered with, on the operator interface and between the
/// daemon and its own processes.
// spec: WIRE#control-requests
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Result(Value),
    Error(OiError),
}

impl From<HandlerResult> for Response {
    fn from(answered: HandlerResult) -> Self {
        answered.map_or_else(Self::Error, Self::Result)
    }
}

/// Read the params of a request, where none at all are an empty object.
pub fn read_params<T: DeserializeOwned>(params: Value) -> Result<T, OiError> {
    let params = match params {
        Value::Null => json!({}),
        given => given,
    };
    serde_json::from_value(params).map_err(|error| OiError::invalid(error.to_string()))
}

/// Write what a method answers.
pub fn to_answer(result: impl Serialize) -> HandlerResult {
    serde_json::to_value(result).map_err(OiError::internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: WIRE#control-requests
    #[test]
    fn a_response_holds_a_result_or_an_error() {
        for (answered, expected) in [
            (Ok(json!({"n": 1})), r#"{"result":{"n":1}}"#),
            (
                Err(OiError::not_found("no")),
                r#"{"error":{"code":"not_found","message":"no"}}"#,
            ),
        ] {
            let written = serde_json::to_string(&Response::from(answered)).unwrap();
            assert_eq!(written, expected);
        }
    }

    // spec: WIRE#error-codes
    #[test]
    fn error_codes_serialise_as_snake_case_strings() {
        let cases = [
            (ErrorCode::NotFound, "not_found"),
            (ErrorCode::NotInstalled, "not_installed"),
            (ErrorCode::AlreadyInstalled, "already_installed"),
            (ErrorCode::OperationInProgress, "operation_in_progress"),
            (ErrorCode::AlreadyQueued, "already_queued"),
            (ErrorCode::RequirementsInvalid, "requirements_invalid"),
            (ErrorCode::ScriptError, "script_error"),
            (ErrorCode::ValidationFailed, "validation_failed"),
            (ErrorCode::EvaluationRunaway, "evaluation_runaway"),
            (ErrorCode::BundleInvalid, "bundle_invalid"),
            (ErrorCode::UnsupportedSeedling, "unsupported_seedling"),
            (ErrorCode::FetchFailed, "fetch_failed"),
            (ErrorCode::ImageInUse, "image_in_use"),
            (ErrorCode::RegistryNotAllowed, "registry_not_allowed"),
            (ErrorCode::ServerBusy, "server_busy"),
            (ErrorCode::Internal, "internal"),
            (ErrorCode::NotEnrolled, "not_enrolled"),
            (ErrorCode::CanopyRefused, "canopy_refused"),
            (ErrorCode::CanopyUnreachable, "canopy_unreachable"),
            (ErrorCode::MeshUnavailable, "mesh_unavailable"),
            (ErrorCode::MeshRefused, "mesh_refused"),
            (ErrorCode::MeshUnreachable, "mesh_unreachable"),
        ];
        for (code, expected) in cases {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(expected));
            assert_eq!(code.wire_name(), expected);
            let read: ErrorCode = serde_json::from_value(json!(expected)).unwrap();
            assert_eq!(read, code);
        }
    }
}
