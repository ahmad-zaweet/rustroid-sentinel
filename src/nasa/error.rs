//! # NASA API Error Types
//!
//! This module defines error types specifically for NASA API interactions.

use reqwest_retry::RetryError;
use thiserror::Error;

/// Errors specifically related to interacting with NASA APIs.
///
/// This enum encapsulates all possible errors that can occur when
/// communicating with NASA's NeoWs API.
///
/// # Variants
///
/// * `HttpRequest` - Network-level failures (timeout, connection refused, etc.)
/// * `Deserialization` - Response body couldn't be parsed
/// * `ApiError` - API returned an error status code
/// * `Io` - File I/O errors
/// * `Json` - JSON parsing errors
#[derive(Error, Debug)]
pub enum NasaApiError {
    /// An error occurred during the HTTP request or connection phase.
    ///
    /// This includes network failures, timeouts, DNS resolution errors,
    /// and middleware errors from reqwest.
    #[error("HTTP request failed: {0}")]
    HttpRequest(#[source] reqwest_middleware::Error),

    /// The API responded successfully, but the body could not be deserialized.
    ///
    /// This typically indicates a schema mismatch between the expected
    /// response format and what the API actually returned.
    #[error("Failed to deserialize response: {0}")]
    Deserialization(#[source] reqwest::Error),

    /// The API returned a non-success status code or a structured error message.
    ///
    /// Contains the error body returned by the API for debugging.
    #[error("API returned an error: {0}")]
    ApiError(String),

    /// An I/O error occurred while reading or writing data.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// A JSON parsing error occurred.
    #[error("JSON parsing error: {0}")]
    Json(#[from] serde_json::Error),
}

// The conversions are written by hand, not derived with `#[from]`, because the
// NeoWs URL carries the API key in its query and must never reach a log.
impl From<reqwest_middleware::Error> for NasaApiError {
    fn from(error: reqwest_middleware::Error) -> Self {
        Self::HttpRequest(strip_request_url(error))
    }
}

impl From<reqwest::Error> for NasaApiError {
    fn from(error: reqwest::Error) -> Self {
        Self::Deserialization(error.without_url())
    }
}

/// Removes the request URL from a client error, including one that the retry
/// middleware wrapped, where `without_url` alone has no effect.
fn strip_request_url(error: reqwest_middleware::Error) -> reqwest_middleware::Error {
    let reqwest_middleware::Error::Middleware(middleware_error) = error else {
        return error.without_url();
    };
    match middleware_error.downcast::<RetryError>() {
        Ok(RetryError::WithRetries { retries, err }) => {
            reqwest_middleware::Error::middleware(RetryError::WithRetries {
                retries,
                err: strip_request_url(err),
            })
        }
        Ok(RetryError::Error(inner_error)) => {
            reqwest_middleware::Error::middleware(RetryError::Error(strip_request_url(inner_error)))
        }
        Err(other_error) => reqwest_middleware::Error::Middleware(other_error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest_middleware::ClientBuilder;
    use reqwest_retry::{RetryTransientMiddleware, policies::ExponentialBackoff};

    #[test]
    fn test_api_error_display() {
        let err = NasaApiError::ApiError("Rate Limit Exceeded".to_string());
        assert_eq!(
            err.to_string(),
            "API returned an error: Rate Limit Exceeded"
        );
    }

    #[tokio::test]
    async fn retried_request_error_does_not_carry_the_api_key() {
        let retry_policy = ExponentialBackoff::builder().build_with_max_retries(1);
        let client = ClientBuilder::new(reqwest::Client::new())
            .with(RetryTransientMiddleware::new_with_policy(retry_policy))
            .build();

        // Nothing listens on port 1, so the connection is refused and retried.
        let request_error = client
            .get("http://127.0.0.1:1/feed?api_key=secret-api-key")
            .send()
            .await
            .expect_err("a refused connection fails the request");
        let error = anyhow::Error::new(NasaApiError::from(request_error));

        assert!(!format!("{error:#}").contains("secret-api-key"));
        assert!(!format!("{error:?}").contains("secret-api-key"));
    }
}
