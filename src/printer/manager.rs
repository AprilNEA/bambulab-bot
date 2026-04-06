use std::collections::HashMap;
use std::sync::Arc;

use bambulab::{Client, Command};
use rusqlite::Connection;
use tokio::sync::{Mutex, RwLock, mpsc};
use tokio::task::AbortHandle;
use tracing::info;

use super::cloud;
use super::connection::printer_loop;
use super::models::{ConnectionMode, PrinterConfig, PrinterStatus};
use crate::alert::AlertEvent;
use crate::db;

struct PrinterHandle {
    config: PrinterConfig,
    status: Arc<RwLock<PrinterStatus>>,
    abort_handle: AbortHandle,
    /// LAN client for sending commands (None for cloud)
    lan_client: Option<Client>,
}

pub struct CloudCredentials {
    pub region: String,
    pub username: String, // u_{uid}
    pub token: String,
}

/// Pending login state for verification code flow.
struct PendingLogin {
    account: String,
    region: String,
}

pub enum CloudLoginResult {
    Ok,
    NeedVerifyCode,
}

pub struct PrinterManager {
    connections: RwLock<HashMap<String, PrinterHandle>>,
    db: Arc<Mutex<Connection>>,
    alert_tx: mpsc::UnboundedSender<AlertEvent>,
    cloud_creds: RwLock<Option<CloudCredentials>>,
    pending_login: RwLock<Option<PendingLogin>>,
    http: reqwest::Client,
}

impl PrinterManager {
    pub fn new(
        db: Arc<Mutex<Connection>>,
        alert_tx: mpsc::UnboundedSender<AlertEvent>,
        http: reqwest::Client,
    ) -> Self {
        Self {
            connections: RwLock::new(HashMap::new()),
            db,
            alert_tx,
            cloud_creds: RwLock::new(None),
            pending_login: RwLock::new(None),
            http,
        }
    }

    /// Initialize cloud credentials from config.
    pub async fn init_cloud(&self, region: &str, email: Option<&str>, password: Option<&str>, token: Option<&str>) {
        let token = if let Some(t) = token {
            t.to_string()
        } else if let (Some(e), Some(p)) = (email, password) {
            match cloud::login(&self.http, region, e, p).await {
                Ok(cloud::LoginResult::Ok(t)) => {
                    info!("bambu lab cloud login successful");
                    t
                }
                Ok(cloud::LoginResult::NeedVerifyCode) => {
                    tracing::warn!("cloud login requires verification code, use /printer cloud-login in chat");
                    return;
                }
                Ok(cloud::LoginResult::NeedTfa(_)) => {
                    tracing::warn!("cloud login requires 2FA, use /printer cloud-login in chat");
                    return;
                }
                Err(e) => {
                    tracing::error!("bambu lab cloud login failed: {e}");
                    return;
                }
            }
        } else {
            return;
        };

        self.finalize_login(region, &token).await;
    }

    async fn finalize_login(&self, region: &str, token: &str) {
        match cloud::get_uid(&self.http, region, token).await {
            Ok(username) => {
                info!(username = %username, "cloud credentials ready");
                let mut creds = self.cloud_creds.write().await;
                *creds = Some(CloudCredentials {
                    region: region.to_string(),
                    username,
                    token: token.to_string(),
                });
            }
            Err(e) => {
                tracing::error!("failed to get cloud uid: {e}");
            }
        }
    }

    pub async fn cloud_login(&self, region: &str, account: &str, password: &str) -> Result<CloudLoginResult, String> {
        match cloud::login(&self.http, region, account, password).await? {
            cloud::LoginResult::Ok(token) => {
                self.finalize_login(region, &token).await;
                Ok(CloudLoginResult::Ok)
            }
            cloud::LoginResult::NeedVerifyCode => {
                // Send verification code
                cloud::send_verify_code(&self.http, region, account).await?;
                // Store pending login state
                let mut pending = self.pending_login.write().await;
                *pending = Some(PendingLogin {
                    account: account.to_string(),
                    region: region.to_string(),
                });
                Ok(CloudLoginResult::NeedVerifyCode)
            }
            cloud::LoginResult::NeedTfa(_) => {
                Err("2FA login is not supported yet. Please use a cloud token instead.".into())
            }
        }
    }

    pub async fn cloud_verify(&self, code: &str) -> Result<(), String> {
        let pending = self.pending_login.read().await;
        let pending = pending.as_ref().ok_or("No pending login. Use `/printer cloud-login` first.")?;

        let token = cloud::login_with_code(&self.http, &pending.region, &pending.account, code).await?;
        let region = pending.region.clone();
        let _ = pending;

        self.finalize_login(&region, &token).await;

        // Clear pending state
        let mut pending = self.pending_login.write().await;
        *pending = None;

        Ok(())
    }

    pub async fn cloud_list_devices(&self) -> Result<Vec<cloud::CloudDevice>, String> {
        let creds = self.cloud_creds.read().await;
        let creds = creds.as_ref().ok_or("Not logged in to Bambu Lab cloud. Use `/printer cloud-login` first.")?;
        cloud::list_devices(&self.http, &creds.region, &creds.token).await
    }

    pub async fn has_cloud_creds(&self) -> bool {
        self.cloud_creds.read().await.is_some()
    }

    pub async fn load_from_db(&self) {
        let printers = {
            let conn = self.db.lock().await;
            db::list_printers(&conn).unwrap_or_default()
        };
        for config in printers {
            let already = self.connections.read().await.contains_key(&config.name);
            if already {
                continue;
            }
            info!(printer = %config.name, "restoring printer from database");
            self.spawn_connection(config).await;
        }
    }

    pub async fn add_printer_lan(
        &self,
        name: &str,
        ip: &str,
        access_code: &str,
        serial: &str,
        model: Option<&str>,
    ) -> Result<(), String> {
        {
            let conns = self.connections.read().await;
            if conns.contains_key(name) {
                return Err(format!("Printer '{}' already exists", name));
            }
        }

        let config = {
            let conn = self.db.lock().await;
            db::insert_printer_lan(&conn, name, ip, access_code, serial, model)
                .map_err(|e| format!("Database error: {e}"))?
        };

        self.spawn_connection(config).await;
        Ok(())
    }

    pub async fn add_printer_cloud(
        &self,
        name: &str,
        serial: &str,
        lan_ip: Option<&str>,
        lan_ac: Option<&str>,
        model: Option<&str>,
    ) -> Result<(), String> {
        {
            let creds = self.cloud_creds.read().await;
            if creds.is_none() {
                return Err("Not logged in to Bambu Lab cloud. Use `/printer cloud-login` first.".into());
            }
        }

        {
            let conns = self.connections.read().await;
            if conns.contains_key(name) {
                return Err(format!("Printer '{}' already exists", name));
            }
        }

        let region = {
            let creds = self.cloud_creds.read().await;
            creds.as_ref().unwrap().region.clone()
        };

        let config = {
            let conn = self.db.lock().await;
            db::insert_printer_cloud(&conn, name, serial, &region, lan_ip, lan_ac, model)
                .map_err(|e| format!("Database error: {e}"))?
        };

        self.spawn_connection(config).await;
        Ok(())
    }

    pub fn get_printer_config_sync(&self, name: &str) -> Option<PrinterConfig> {
        let conns = self.connections.try_read().ok()?;
        conns.get(name).map(|h| h.config.clone())
    }

    pub async fn remove_printer(&self, name: &str) -> Result<(), String> {
        {
            let mut conns = self.connections.write().await;
            if let Some(handle) = conns.remove(name) {
                handle.abort_handle.abort();
                info!(printer = %name, "printer connection stopped");
            }
        }

        let removed = {
            let conn = self.db.lock().await;
            db::remove_printer(&conn, name).map_err(|e| format!("Database error: {e}"))?
        };

        if removed {
            Ok(())
        } else {
            Err(format!("Printer '{}' not found", name))
        }
    }

    pub async fn list_printers(&self) -> Vec<(PrinterConfig, bool)> {
        let conns = self.connections.read().await;
        let mut result = Vec::new();
        for handle in conns.values() {
            let online = handle.status.read().await.online;
            result.push((handle.config.clone(), online));
        }
        result
    }

    pub async fn get_status(&self, name: &str) -> Option<(PrinterConfig, PrinterStatus)> {
        let conns = self.connections.read().await;
        let handle = conns.get(name)?;
        let status = handle.status.read().await.clone();
        Some((handle.config.clone(), status))
    }

    pub async fn send_command(&self, name: &str, command: Command) -> Result<(), String> {
        let conns = self.connections.read().await;
        let handle = conns
            .get(name)
            .ok_or_else(|| format!("Printer '{}' not found", name))?;

        if !handle.status.read().await.online {
            return Err(format!("Printer '{}' is offline", name));
        }

        match &handle.config.mode {
            ConnectionMode::Lan { .. } => {
                if let Some(ref client) = handle.lan_client {
                    client
                        .publish(command)
                        .await
                        .map_err(|e| format!("Failed to send command: {e}"))
                } else {
                    Err("LAN client not available".into())
                }
            }
            ConnectionMode::Cloud { region } => {
                let creds = self.cloud_creds.read().await;
                let creds = creds.as_ref().ok_or("Cloud credentials not available")?;
                let host = if region == "cn" {
                    "mqtts://cn.mqtt.bambulab.com:8883"
                } else {
                    "mqtts://us.mqtt.bambulab.com:8883"
                };
                cloud::publish_command(host, &handle.config.serial, &creds.username, &creds.token, command).await
            }
        }
    }

    async fn spawn_connection(&self, config: PrinterConfig) {
        let status = Arc::new(RwLock::new(PrinterStatus::default()));
        let alert_tx = self.alert_tx.clone();

        let config_clone = config.clone();
        let status_clone = status.clone();

        let mut lan_client = None;

        let join_handle = match &config.mode {
            ConnectionMode::Lan { ip, access_code } => {
                // Create a client for command sending
                let (tx, _) = tokio::sync::broadcast::channel::<bambulab::Message>(1);
                let cmd_client = Client::new(
                    ip.clone(),
                    access_code.clone(),
                    config.serial.clone(),
                    tx,
                );
                lan_client = Some(cmd_client);

                let ip = ip.clone();
                let access_code = access_code.clone();
                let serial = config.serial.clone();
                tokio::spawn(async move {
                    printer_loop(config_clone, &ip, &access_code, &serial, status_clone, alert_tx).await;
                })
            }
            ConnectionMode::Cloud { region } => {
                let creds = self.cloud_creds.read().await;
                if let Some(ref c) = *creds {
                    let region = region.clone();
                    let username = c.username.clone();
                    let token = c.token.clone();
                    tokio::spawn(async move {
                        cloud::cloud_printer_loop(config_clone, region, username, token, status_clone, alert_tx).await;
                    })
                } else {
                    tracing::error!(printer = %config.name, "cannot start cloud printer: no cloud credentials");
                    return;
                }
            }
        };

        let handle = PrinterHandle {
            config,
            status,
            abort_handle: join_handle.abort_handle(),
            lan_client,
        };

        let mut conns = self.connections.write().await;
        conns.insert(handle.config.name.clone(), handle);
    }
}
