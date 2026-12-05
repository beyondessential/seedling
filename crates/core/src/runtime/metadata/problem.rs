//! The problem details bodies the metadata endpoint answers its own refusals
//! with.

use axum::{
    http::{HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

/// A refusal the runtime makes itself, answered as RFC 9457 problem details.
// spec: META#refusals
#[derive(Debug, Clone, Serialize)]
pub struct Problem {
    /// The problem type, such as `/errors/forwarded`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub title: &'static str,
    #[serde(serialize_with = "serialize_status")]
    pub status: StatusCode,
    /// What the caller can do about the refusal.
    pub detail: String,
    #[serde(skip)]
    headers: Vec<(HeaderName, HeaderValue)>,
}

fn serialize_status<S: serde::Serializer>(
    status: &StatusCode,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_u16(status.as_u16())
}

impl Problem {
    pub fn new(
        status: StatusCode,
        kind: &'static str,
        title: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            title,
            status,
            detail: detail.into(),
            headers: Vec::new(),
        }
    }

    /// The refusal, answered with `name: value` as well.
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let body = serde_json::to_vec(&self).expect("problem details serialise");
        let mut response = (
            self.status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            )],
            body,
        )
            .into_response();
        for (name, value) in self.headers {
            response.headers_mut().insert(name, value);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: META#refusals
    #[tokio::test]
    async fn a_problem_is_answered_as_problem_details() {
        let response = Problem::new(
            StatusCode::FORBIDDEN,
            "/errors/example",
            "Example",
            "Do something else.",
        )
        .with_header(header::RETRY_AFTER, HeaderValue::from_static("5"))
        .into_response();

        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        assert_eq!(response.headers()[header::RETRY_AFTER], "5");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "type": "/errors/example",
                "title": "Example",
                "status": 403,
                "detail": "Do something else.",
            })
        );
    }
}
