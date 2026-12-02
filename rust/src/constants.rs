//! Shared tunables and branding constants for Ibex (formerly GoatCode).

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_NAME: &str = "ibex";
pub const REPO_SLUG: &str = "Arhan-w/GoatCode";
pub const DEFAULT_MODEL: &str = "goated-flash/goated-1-flash";

pub const APP_DIR_NAME: &str = ".ibex";
pub const LEGACY_APP_DIR_NAME: &str = ".goatcode";
pub const PROJECT_CONFIG_NAME: &str = "ibex.json";
pub const LEGACY_PROJECT_CONFIG_NAME: &str = "goatcode.json";
pub const MCP_FILE_NAME: &str = ".mcp.json";

pub const DEFAULT_MAX_TOKENS: u32 = 8192;
pub const DEFAULT_MAX_STEPS: usize = 40;
pub const SUBAGENT_MAX_STEPS: usize = 25;
pub const ULTRACODE_FANOUT: usize = 8;
pub const DEFAULT_FANOUT: usize = 4;

pub const REQUEST_TIMEOUT_SECS: u64 = 120;
pub const LLM_MAX_ATTEMPTS: usize = 4;
pub const RETRY_BASE_MS: u64 = 1_000;
pub const RETRY_MAX_MS: u64 = 20_000;

pub const MAX_READ_BYTES: usize = 128_000;
pub const MAX_BASH_OUTPUT: usize = 32_000;
pub const BASH_TIMEOUT_SECS: u64 = 120;
pub const MAX_WEBFETCH_BYTES: usize = 200_000;
pub const WEBFETCH_TIMEOUT_SECS: u64 = 30;
pub const MAX_IMAGE_BYTES: usize = 5_000_000;
pub const COMPACT_TRIGGER_CHARS: usize = 220_000;
pub const WEB_DEFAULT_PORT: u16 = 4847;
pub const SERVE_DEFAULT_PORT: u16 = 8788;
