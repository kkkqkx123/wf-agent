//! Release download abstraction for the self-updater.
//!
//! [`HttpReleaseTransport`] is the production implementation (HTTP/1.1,
//! bounded timeouts, retries with backoff); [`ReleaseTransport`] keeps the
//! state machine testable with an in-memory stub.

#![allow(async_fn_in_trait)]

use std::time::Duration;

use crate::update::UpdateError;

/// Number of download attempts before giving up.
pub const DEFAULT_HTTP_ATTEMPTS: u32 = 3;
/// Per-request timeout for release downloads.
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(120);
/// Connect timeout for release downloads.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Fetch release metadata and assets by URL.
pub trait ReleaseTransport {
    /// Fetch a small UTF-8 document such as a `.sha256` checksum file.
    async fn fetch_text(&self, url: &str) -> Result<String, UpdateError>;
    /// Fetch an asset's raw bytes such as a `.tar.gz` archive.
    async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError>;
}

/// Production transport backed by `reqwest` over HTTP/1.1.
#[derive(Debug, Clone)]
pub struct HttpReleaseTransport {
    client: reqwest::Client,
    attempts: u32,
}

impl HttpReleaseTransport {
    /// Build a client tuned for package downloads.
    pub fn new() -> Result<Self, UpdateError> {
        let client = reqwest::Client::builder()
            .http1_only()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .timeout(DEFAULT_HTTP_TIMEOUT)
            .build()
            .map_err(|err| UpdateError::Transport(format!("failed to build HTTP client: {err}")))?;
        Ok(Self {
            client,
            attempts: DEFAULT_HTTP_ATTEMPTS,
        })
    }

    /// Override the number of attempts (tests / tuning).
    pub fn with_attempts(mut self, attempts: u32) -> Self {
        self.attempts = attempts.max(1);
        self
    }

    async fn fetch(&self, url: &str, label: &str) -> Result<Vec<u8>, UpdateError> {
        let mut last_error = String::new();
        for attempt in 1..=self.attempts {
            match self.client.get(url).send().await {
                Ok(response) => {
                    let status = response.status();
                    if status.is_success() {
                        match response.bytes().await {
                            Ok(bytes) => return Ok(bytes.to_vec()),
                            Err(err) => last_error = format!("{label} read failed: {err}"),
                        }
                    } else if status.as_u16() == 404 {
                        return Err(UpdateError::NotFound(format!("{label} not found at {url}")));
                    } else if status.is_client_error() {
                        return Err(UpdateError::Transport(format!(
                            "{label} request failed with HTTP {status} at {url}"
                        )));
                    } else {
                        last_error = format!("{label} request failed with HTTP {status} at {url}");
                    }
                }
                Err(err) => last_error = format!("{label} request failed: {err}"),
            }
            if attempt < self.attempts {
                tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
            }
        }
        Err(UpdateError::Transport(format!(
            "{last_error} (after {} attempt(s))",
            self.attempts
        )))
    }
}

impl ReleaseTransport for HttpReleaseTransport {
    async fn fetch_text(&self, url: &str) -> Result<String, UpdateError> {
        let bytes = self.fetch(url, "release text").await?;
        String::from_utf8(bytes)
            .map_err(|err| UpdateError::Transport(format!("response is not UTF-8: {err}")))
    }

    async fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        self.fetch(url, "release asset").await
    }
}
