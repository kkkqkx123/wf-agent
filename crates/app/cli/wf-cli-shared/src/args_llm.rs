//! LLM-related subcommand arguments (profiles, providers, templates).

use clap::Subcommand;

/// LLM profile subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmProfileSub {
    /// List registered LLM profiles.
    List,
    /// Show a single profile.
    Show {
        /// Profile id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Create a profile from a JSON file.
    Create {
        /// Path to profile JSON file.
        #[arg(long, value_name = "PATH")]
        file: String,
    },
    /// Update a profile from a JSON file.
    Update {
        /// Profile id.
        #[arg(value_name = "ID")]
        id: String,
        /// Path to profile JSON file.
        #[arg(long, value_name = "PATH")]
        file: String,
    },
    /// Delete a profile.
    Delete {
        /// Profile id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Validate a profile file.
    Validate {
        /// Path to profile JSON file.
        #[arg(value_name = "FILE")]
        file: String,
    },
    /// Get or set the default profile.
    Default {
        /// Set default to this profile id.
        #[arg(long, value_name = "ID")]
        set: Option<String>,
    },
    /// Template operations.
    Template {
        #[command(subcommand)]
        sub: LlmTemplateSub,
    },
    /// Export a profile (masked) to stdout or file.
    Export {
        /// Profile id.
        #[arg(value_name = "ID")]
        id: String,
        /// Output file (stdout when omitted).
        #[arg(long = "file", value_name = "FILE")]
        file: Option<String>,
    },
    /// Import a profile from a JSON file.
    Import {
        /// Path to profile JSON file.
        #[arg(value_name = "FILE")]
        file: String,
    },
}

/// LLM provider subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmProviderSub {
    /// List registered LLM providers.
    List,
    /// Show a single provider definition.
    Show {
        /// Provider id.
        #[arg(value_name = "ID")]
        id: String,
    },
    /// List models advertised by a provider (model discovery).
    Models {
        /// Provider id.
        #[arg(value_name = "ID")]
        id: String,
    },
}

/// LLM template subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmTemplateSub {
    /// List available templates.
    List {
        /// Filter by kind (e.g. openai, anthropic).
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,
        /// Filter by category.
        #[arg(long, value_name = "CATEGORY")]
        category: Option<String>,
        /// Filter by tags (comma-separated).
        #[arg(long, value_name = "TAGS")]
        tags: Option<String>,
        /// Filter by author.
        #[arg(long, value_name = "AUTHOR")]
        author: Option<String>,
    },
}

/// Proxy credential subcommands: passwords live only in the credential
/// store under the route-derived key, never in profile or definition files.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmProxySub {
    /// Store the credential for a route-only proxy address.
    Set {
        /// Route-only proxy address.
        #[arg(value_name = "ROUTE")]
        route: String,
        /// Proxy username.
        #[arg(long, value_name = "USERNAME")]
        username: String,
        /// Proxy password; omit to read one line from stdin.
        #[arg(long, value_name = "PASSWORD")]
        password: Option<String>,
    },
    /// Remove the stored credential for a proxy route.
    Delete {
        /// Route-only proxy address.
        #[arg(value_name = "ROUTE")]
        route: String,
    },
    /// List stored proxy credentials, metadata only.
    Status,
}

/// LLM authentication subcommands: login (device / PKCE / API-key entry),
/// logout and status. Login drives the host-side session state machine over
/// HTTP; secrets never appear in output.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmAuthSub {
    /// Start a login for a provider (lists options when omitted).
    Login {
        /// Provider id to authenticate; omit to list declared surfaces.
        #[arg(value_name = "PROVIDER")]
        provider: Option<String>,
    },
    /// Remove the stored credential for a provider.
    Logout {
        /// Provider id to log out.
        #[arg(value_name = "PROVIDER")]
        provider: String,
    },
    /// Show declared auth surfaces and stored-credential status.
    Status,
}

/// API debug console subcommands: send an operator-written request, judge it
/// with assertions, and inspect the raw response.
#[derive(Debug, Clone, Subcommand)]
pub enum LlmProbeSub {
    /// Send one request from a case file and judge the assertions in it.
    Run {
        /// Path to a case JSON file.
        #[arg(long, value_name = "PATH")]
        file: String,
        /// Override the model (also fills the `model` placeholder).
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Extra assertion line, appended to the case file's list.
        #[arg(long = "assert", value_name = "EXPR")]
        assertion: Vec<String>,
        /// Write the full report (including the raw response) to this path.
        #[arg(long = "out", value_name = "PATH")]
        out: Option<String>,
    },
    /// Run one case across a model matrix.
    Batch {
        /// Path to a batch JSON file (`{"case": ..., "matrix": ...}`) or a
        /// bare case file, which is wrapped automatically.
        #[arg(long, value_name = "PATH")]
        file: String,
        /// Comma-separated models written into the `model` placeholder.
        #[arg(long = "models", value_name = "LIST")]
        models: Option<String>,
        /// Concurrent runs, capped at four.
        #[arg(long, value_name = "N")]
        concurrency: Option<usize>,
        /// Write the full report (including the raw responses) to this path.
        #[arg(long = "out", value_name = "PATH")]
        out: Option<String>,
    },
    /// Fetch the model list of a target and print the raw response.
    Models {
        /// Base URL of an ad-hoc endpoint.
        #[arg(value_name = "URL")]
        url: Option<String>,
        /// Registered profile id instead of a URL.
        #[arg(long, value_name = "ID")]
        profile: Option<String>,
        /// API key for the ad-hoc endpoint.
        #[arg(long, value_name = "KEY")]
        key: Option<String>,
        /// Discovery path below the base URL (default `models`).
        #[arg(long, value_name = "PATH")]
        path: Option<String>,
        /// Extra request header as `name: value` (repeatable).
        #[arg(long = "header", value_name = "NAME: VALUE")]
        header: Vec<String>,
        /// JSON path applied to the body when auto-detection fails.
        #[arg(long = "json-path", value_name = "PATH")]
        json_path: Option<String>,
        /// Write the full report to this path.
        #[arg(long = "out", value_name = "PATH")]
        out: Option<String>,
    },
}
