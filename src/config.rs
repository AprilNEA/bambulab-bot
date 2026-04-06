use figment::{Figment, providers::{Env, Format, Toml}};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_db_path")]
    pub db_path: String,
    // Lark Bot
    pub lark_app_id: Option<String>,
    pub lark_app_secret: Option<String>,
    /// "https://open.feishu.cn" or "https://open.larksuite.com"
    #[serde(default = "default_lark_base_url")]
    pub lark_base_url: String,
    /// Chat ID to send notifications to (instead of webhook)
    pub lark_chat_id: Option<String>,
    /// Allowed chat IDs that can send commands (empty = allow all)
    #[serde(default)]
    pub allowed_chat_ids: Vec<String>,
    /// Admin user IDs that can send commands via private chat
    #[serde(default)]
    pub admin_ids: Vec<String>,
    // Bambu Lab cloud
    pub cloud_email: Option<String>,
    pub cloud_password: Option<String>,
    #[serde(default = "default_cloud_region")]
    pub cloud_region: String,
    pub cloud_token: Option<String>,
    #[serde(default)]
    pub printers: Vec<PrinterEntry>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct PrinterEntry {
    pub name: String,
    pub serial: String,
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Printer model (e.g. "P1S", "X1C")
    pub model: Option<String>,
    /// LAN IP (required for LAN mode, optional for cloud mode but needed for camera)
    pub ip: Option<String>,
    /// LAN access code (required for LAN mode, optional for cloud mode but needed for camera)
    pub access_code: Option<String>,
}

fn default_mode() -> String { "cloud".into() }
fn default_cloud_region() -> String { "us".into() }
fn default_lark_base_url() -> String { "https://open.larksuite.com".into() }
fn default_port() -> u16 { 3001 }
fn default_db_path() -> String { "bambulab-bot.db".into() }

impl AppConfig {
    pub fn from_env() -> Self {
        Figment::new()
            .merge(Toml::file("bambulab-bot.toml"))
            .merge(Env::prefixed("BAMBU_"))
            .extract()
            .expect("failed to load config")
    }

    pub fn is_allowed_chat(&self, chat_id: &str) -> bool {
        self.allowed_chat_ids.is_empty() || self.allowed_chat_ids.iter().any(|id| id == chat_id)
    }

    pub fn is_admin(&self, user_id: &str) -> bool {
        self.admin_ids.iter().any(|id| id == user_id)
    }

    pub fn is_authorized(&self, chat_id: &str, user_id: &str, is_p2p: bool) -> bool {
        if is_p2p {
            self.is_admin(user_id)
        } else {
            self.is_allowed_chat(chat_id)
        }
    }
}
