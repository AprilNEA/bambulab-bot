use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{RwLock, mpsc};
use tracing::{error, info, warn};

use super::models::{GcodeState, PrinterConfig, PrinterStatus};
use super::state::PrinterStateTracker;
use crate::alert::AlertEvent;

const API_BASE_US: &str = "https://api.bambulab.com";
const API_BASE_CN: &str = "https://api.bambulab.cn";
const MQTT_HOST_US: &str = "mqtts://us.mqtt.bambulab.com:8883";
const MQTT_HOST_CN: &str = "mqtts://cn.mqtt.bambulab.com:8883";

fn api_base(region: &str) -> &'static str {
    if region == "cn" { API_BASE_CN } else { API_BASE_US }
}

fn mqtt_host(region: &str) -> &'static str {
    if region == "cn" { MQTT_HOST_CN } else { MQTT_HOST_US }
}

#[derive(Deserialize)]
struct LoginResponse {
    #[serde(rename = "accessToken")]
    access_token: Option<String>,
    #[serde(rename = "loginType")]
    login_type: Option<String>,
}

#[derive(Deserialize)]
struct PreferenceResponse {
    uid: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CloudDevice {
    pub dev_id: String,
    pub name: String,
    pub online: bool,
    pub dev_product_name: Option<String>,
}

#[derive(Deserialize)]
struct DeviceListResponse {
    devices: Option<Vec<CloudDevice>>,
}

pub enum LoginResult {
    Ok(String),           // access token
    NeedVerifyCode,       // SMS verification required
    NeedTfa(String),      // 2FA required (tfaKey)
}

/// Login to Bambu Lab cloud. May require verification code.
pub async fn login(
    http: &reqwest::Client,
    region: &str,
    account: &str,
    password: &str,
) -> Result<LoginResult, String> {
    let url = format!("{}/v1/user-service/user/login", api_base(region));
    let resp = http
        .post(&url)
        .json(&json!({
            "account": account,
            "password": password,
        }))
        .send()
        .await
        .map_err(|e| format!("login request failed: {e}"))?;

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("login response parse failed: {e}"))?;

    let login_type = body.get("loginType").and_then(|v| v.as_str()).unwrap_or("");

    match login_type {
        "verifyCode" => Ok(LoginResult::NeedVerifyCode),
        "tfa" => {
            let tfa_key = body.get("tfaKey").and_then(|v| v.as_str()).unwrap_or("").to_string();
            Ok(LoginResult::NeedTfa(tfa_key))
        }
        _ => {
            let token = body.get("accessToken")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("login failed: {body}"))?
                .to_string();
            Ok(LoginResult::Ok(token))
        }
    }
}

/// Send SMS/email verification code for login.
pub async fn send_verify_code(
    http: &reqwest::Client,
    region: &str,
    account: &str,
) -> Result<(), String> {
    let url = format!("{}/v1/user-service/user/sendemail/code", api_base(region));
    let resp = http
        .post(&url)
        .json(&json!({
            "email": account,
            "type": "codeLogin",
        }))
        .send()
        .await
        .map_err(|e| format!("send code request failed: {e}"))?;

    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else {
        let text = resp.text().await.unwrap_or_default();
        Err(format!("send code failed ({status}): {text}"))
    }
}

/// Login with verification code (SMS/email).
pub async fn login_with_code(
    http: &reqwest::Client,
    region: &str,
    account: &str,
    code: &str,
) -> Result<String, String> {
    let url = format!("{}/v1/user-service/user/login", api_base(region));
    let resp = http
        .post(&url)
        .json(&json!({
            "account": account,
            "code": code,
        }))
        .send()
        .await
        .map_err(|e| format!("code login request failed: {e}"))?;

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("code login parse failed: {e}"))?;

    body.get("accessToken")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("code login failed: {body}"))
}

/// Get the numeric user ID from the access token.
pub async fn get_uid(
    http: &reqwest::Client,
    region: &str,
    token: &str,
) -> Result<String, String> {
    let url = format!("{}/v1/design-user-service/my/preference", api_base(region));
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| format!("preference request failed: {e}"))?;

    let body: PreferenceResponse = resp
        .json()
        .await
        .map_err(|e| format!("preference parse failed: {e}"))?;

    let uid = body.uid.ok_or("no uid in preference response")?;
    Ok(format!("u_{uid}"))
}

/// List devices bound to the account.
pub async fn list_devices(
    http: &reqwest::Client,
    region: &str,
    token: &str,
) -> Result<Vec<CloudDevice>, String> {
    let url = format!("{}/v1/iot-service/api/user/bind", api_base(region));
    let resp = http
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| format!("device list request failed: {e}"))?;

    let body: DeviceListResponse = resp
        .json()
        .await
        .map_err(|e| format!("device list parse failed: {e}"))?;

    Ok(body.devices.unwrap_or_default())
}

/// Cloud MQTT connection loop for a single printer.
pub async fn cloud_printer_loop(
    config: PrinterConfig,
    region: String,
    username: String,
    token: String,
    status: Arc<RwLock<PrinterStatus>>,
    alert_tx: mpsc::UnboundedSender<AlertEvent>,
) {
    let mut state_tracker = PrinterStateTracker::new(config.id, config.name.clone(), config.model.clone());
    let mut consecutive_failures: u32 = 0;
    let host = mqtt_host(&region);

    loop {
        info!(printer = %config.name, mode = "cloud", "connecting via cloud MQTT");

        let client_id = format!("bambu-bot-{}", config.serial);
        let create_opts = paho_mqtt::CreateOptionsBuilder::new()
            .server_uri(host)
            .client_id(&client_id)
            .max_buffered_messages(25)
            .finalize();

        let mut mqtt = match paho_mqtt::AsyncClient::new(create_opts) {
            Ok(c) => c,
            Err(e) => {
                error!(printer = %config.name, "failed to create MQTT client: {e}");
                consecutive_failures += 1;
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
        };

        let mut stream = mqtt.get_stream(25);

        // Cloud uses system CA, no custom cert needed
        let ssl_opts = paho_mqtt::SslOptionsBuilder::new().finalize();

        let conn_opts = paho_mqtt::ConnectOptionsBuilder::new()
            .ssl_options(ssl_opts)
            .keep_alive_interval(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .user_name(&username)
            .password(&token)
            .clean_session(true)
            .finalize();

        if let Err(e) = mqtt.connect(conn_opts).await {
            error!(printer = %config.name, "cloud MQTT connect failed: {e}");
            consecutive_failures += 1;
            let delay = Duration::from_secs((10 * consecutive_failures as u64).min(120));
            if consecutive_failures == 3 {
                let _ = alert_tx.send(AlertEvent::PrinterOffline {
                    printer_name: config.name.clone(),
                    model: config.model.clone(),
                });
            }
            tokio::time::sleep(delay).await;
            continue;
        }

        let topic = format!("device/{}/report", config.serial);
        if let Err(e) = mqtt.subscribe(&topic, paho_mqtt::QOS_0).await {
            error!(printer = %config.name, "subscribe failed: {e}");
            let _ = mqtt.disconnect(None).await;
            consecutive_failures += 1;
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }

        consecutive_failures = 0;
        info!(printer = %config.name, "cloud MQTT connected");
        {
            let mut s = status.write().await;
            s.online = true;
        }
        let _ = alert_tx.send(AlertEvent::PrinterOnline {
            printer_name: config.name.clone(),
            model: config.model.clone(),
        });

        // Request full status
        let req_topic = format!("device/{}/request", config.serial);
        let pushall = r#"{"pushing":{"sequence_id":"0","command":"pushall"}}"#;
        let msg = paho_mqtt::Message::new(&req_topic, pushall, paho_mqtt::QOS_0);
        if let Err(e) = mqtt.publish(msg).await {
            warn!(printer = %config.name, "failed to send pushall: {e}");
        }

        // Message loop
        loop {
            let msg_opt = stream.next().await;
            match msg_opt {
                Some(Some(msg)) => {
                    let payload = msg.payload_str();
                    let json: serde_json::Value = match serde_json::from_str(&payload) {
                        Ok(v) => v,
                        Err(_) => {
                            tracing::trace!(printer = %config.name, len = payload.len(), "non-json message");
                            continue;
                        }
                    };

                    // Only process messages with "print" key
                    if json.get("print").is_none() {
                        let keys: Vec<&String> = json.as_object().map(|o| o.keys().collect()).unwrap_or_default();
                        if !keys.is_empty() {
                            tracing::debug!(printer = %config.name, ?keys, "non-print message");
                        }
                        continue;
                    }

                    tracing::debug!(printer = %config.name,
                        gcode_state = ?json.pointer("/print/gcode_state"),
                        mc_percent = ?json.pointer("/print/mc_percent"),
                        nozzle = ?json.pointer("/print/nozzle_temper"),
                        bed = ?json.pointer("/print/bed_temper"),
                        layer = ?json.pointer("/print/layer_num"),
                        subtask = ?json.pointer("/print/subtask_name"),
                        "print data");
                    let raw_json = json.clone();
                    if let Ok(print_msg) = serde_json::from_value::<bambulab::Print>(json) {
                        // Update status
                        {
                            let mut s = status.write().await;
                            let d = &print_msg.print;
                            if let Some(ref state_str) = d.gcode_state {
                                s.gcode_state = GcodeState::from_str(state_str);
                            }
                            if d.mc_percent.is_some() { s.progress_pct = d.mc_percent; }
                            if d.mc_remaining_time.is_some() { s.remaining_minutes = d.mc_remaining_time; }
                            if d.layer_num.is_some() { s.layer_current = d.layer_num; }
                            if d.total_layer_num.is_some() { s.layer_total = d.total_layer_num; }
                            if d.nozzle_temper.is_some() { s.nozzle_temp = d.nozzle_temper; }
                            if d.nozzle_target_temper.is_some() { s.nozzle_target = d.nozzle_target_temper; }
                            if d.bed_temper.is_some() { s.bed_temp = d.bed_temper; }
                            if d.bed_target_temper.is_some() { s.bed_target = d.bed_target_temper; }
                            if d.chamber_temper.is_some() { s.chamber_temp = d.chamber_temper; }
                            if d.subtask_name.is_some() { s.subtask_name = d.subtask_name.clone(); }
                            if d.gcode_file.is_some() { s.gcode_file = d.gcode_file.clone(); }
                            if d.wifi_signal.is_some() { s.wifi_signal = d.wifi_signal.clone(); }
                            if d.spd_lvl.is_some() { s.spd_lvl = d.spd_lvl; }
                            s.last_update = std::time::Instant::now();
                        }

                        let alerts = state_tracker.process(&print_msg.print);
                        for alert in alerts {
                            let _ = alert_tx.send(alert);
                        }
                    } else if let Err(e) = serde_json::from_value::<bambulab::Print>(serde_json::json!({"print": {}})) {
                        // re-try to get actual error message
                        tracing::warn!(printer = %config.name, error = %e, "deserialize error (baseline)");
                    } else {
                        // Manually extract fields since bambulab::Print can't parse this model's data
                        let p = &raw_json["print"];
                        let mut s = status.write().await;
                        if let Some(v) = p.get("gcode_state").and_then(|v| v.as_str()) { s.gcode_state = GcodeState::from_str(v); }
                        if let Some(v) = p.get("mc_percent").and_then(|v| v.as_i64()) { s.progress_pct = Some(v); }
                        if let Some(v) = p.get("mc_remaining_time").and_then(|v| v.as_i64()) { s.remaining_minutes = Some(v); }
                        if let Some(v) = p.get("layer_num").and_then(|v| v.as_i64()) { s.layer_current = Some(v); }
                        if let Some(v) = p.get("total_layer_num").and_then(|v| v.as_i64()) { s.layer_total = Some(v); }
                        if let Some(v) = p.get("nozzle_temper").and_then(|v| v.as_f64()) { s.nozzle_temp = Some(v); }
                        if let Some(v) = p.get("nozzle_target_temper").and_then(|v| v.as_i64()) { s.nozzle_target = Some(v); }
                        if let Some(v) = p.get("bed_temper").and_then(|v| v.as_f64()) { s.bed_temp = Some(v); }
                        if let Some(v) = p.get("bed_target_temper").and_then(|v| v.as_i64()) { s.bed_target = Some(v); }
                        if let Some(v) = p.get("chamber_temper").and_then(|v| v.as_i64()) { s.chamber_temp = Some(v); }
                        if let Some(v) = p.get("subtask_name").and_then(|v| v.as_str()) { s.subtask_name = Some(v.to_string()); }
                        if let Some(v) = p.get("gcode_file").and_then(|v| v.as_str()) { s.gcode_file = Some(v.to_string()); }
                        if let Some(v) = p.get("wifi_signal").and_then(|v| v.as_str()) { s.wifi_signal = Some(v.to_string()); }
                        if let Some(v) = p.get("spd_lvl").and_then(|v| v.as_i64()) { s.spd_lvl = Some(v); }
                        s.last_update = std::time::Instant::now();
                        drop(s);

                        // Also run state tracker with manual PrintData
                        let manual_data = bambulab::PrintData {
                            gcode_state: p.get("gcode_state").and_then(|v| v.as_str()).map(String::from),
                            mc_percent: p.get("mc_percent").and_then(|v| v.as_i64()),
                            mc_remaining_time: p.get("mc_remaining_time").and_then(|v| v.as_i64()),
                            layer_num: p.get("layer_num").and_then(|v| v.as_i64()),
                            total_layer_num: p.get("total_layer_num").and_then(|v| v.as_i64()),
                            nozzle_temper: p.get("nozzle_temper").and_then(|v| v.as_f64()),
                            nozzle_target_temper: p.get("nozzle_target_temper").and_then(|v| v.as_i64()),
                            bed_temper: p.get("bed_temper").and_then(|v| v.as_f64()),
                            bed_target_temper: p.get("bed_target_temper").and_then(|v| v.as_i64()),
                            chamber_temper: p.get("chamber_temper").and_then(|v| v.as_i64()),
                            subtask_name: p.get("subtask_name").and_then(|v| v.as_str()).map(String::from),
                            gcode_file: p.get("gcode_file").and_then(|v| v.as_str()).map(String::from),
                            print_error: p.get("print_error").and_then(|v| v.as_i64()),
                            hms: p.get("hms").cloned().and_then(|v| serde_json::from_value(v).ok()),
                            ..Default::default()
                        };
                        let alerts = state_tracker.process(&manual_data);
                        for alert in alerts {
                            let _ = alert_tx.send(alert);
                        }
                    }
                    // Ignore non-print messages (info, system, etc.)
                }
                Some(None) => {
                    // Disconnected
                    warn!(printer = %config.name, "cloud MQTT disconnected");
                    {
                        let mut s = status.write().await;
                        s.online = false;
                    }
                    break;
                }
                None => {
                    // Stream ended
                    break;
                }
            }
        }

        let _ = alert_tx.send(AlertEvent::PrinterOffline {
            printer_name: config.name.clone(),
            model: config.model.clone(),
        });
        consecutive_failures += 1;
        let delay = Duration::from_secs((10 * consecutive_failures as u64).min(120));
        warn!(printer = %config.name, "reconnecting in {:?}", delay);
        tokio::time::sleep(delay).await;
    }
}

fn command_payload(command: &bambulab::Command) -> String {
    match command {
        bambulab::Command::Pause => r#"{"print":{"sequence_id":"0","command":"pause"}}"#.into(),
        bambulab::Command::Resume => r#"{"print":{"sequence_id":"0","command":"resume"}}"#.into(),
        bambulab::Command::Stop => r#"{"print":{"sequence_id":"0","command":"stop"}}"#.into(),
        bambulab::Command::PushAll => r#"{"pushing":{"sequence_id":"0","command":"pushall"}}"#.into(),
        _ => r#"{"pushing":{"sequence_id":"0","command":"pushall"}}"#.into(),
    }
}

/// Send a command to a cloud-connected printer.
pub async fn publish_command(
    host: &str,
    serial: &str,
    username: &str,
    token: &str,
    command: bambulab::Command,
) -> Result<(), String> {
    let topic = format!("device/{}/request", serial);
    let payload = command_payload(&command);

    let client_id = format!("bambu-cmd-{}", serial);
    let create_opts = paho_mqtt::CreateOptionsBuilder::new()
        .server_uri(host)
        .client_id(&client_id)
        .finalize();

    let mqtt = paho_mqtt::AsyncClient::new(create_opts)
        .map_err(|e| format!("create client failed: {e}"))?;

    let ssl_opts = paho_mqtt::SslOptionsBuilder::new().finalize();
    let conn_opts = paho_mqtt::ConnectOptionsBuilder::new()
        .ssl_options(ssl_opts)
        .keep_alive_interval(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(5))
        .user_name(username)
        .password(token)
        .clean_session(true)
        .finalize();

    mqtt.connect(conn_opts)
        .await
        .map_err(|e| format!("connect failed: {e}"))?;

    let msg = paho_mqtt::Message::new(&topic, payload, paho_mqtt::QOS_0);
    mqtt.publish(msg)
        .await
        .map_err(|e| format!("publish failed: {e}"))?;

    let _ = mqtt.disconnect(None).await;
    Ok(())
}
