use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use qmp_contracts::api::{ApiError, ErrorCode};

/// Réponse d'erreur conforme au schéma `api-error`.
#[derive(Debug)]
pub struct Failure {
    status: StatusCode,
    body: ApiError,
}

impl Failure {
    #[must_use]
    pub fn new(status: StatusCode, code: ErrorCode, message: &str) -> Self {
        Self {
            status,
            body: ApiError {
                code,
                message: message.to_owned(),
                fields: Vec::new(),
            },
        }
    }

    #[must_use]
    pub fn with_fields(mut self, fields: Vec<String>) -> Self {
        self.body.fields = fields;
        self
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}
