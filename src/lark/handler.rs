use std::sync::Arc;

use bambulab::Command;
use chrono::{Duration, Utc};
use serde_json::Value;
use tracing::{error, info, warn};

use super::cards;
use super::commands::{PrinterCommand, parse_command};
use crate::AppState;
use crate::db;

/// Process an event. Returns optional card callback response (for in-place card update).
pub async fn handle_event(state: &Arc<AppState>, body: &Value) -> Option<Value> {
    let event_type = body
        .pointer("/header/event_type")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match event_type {
        "im.message.receive_v1" => { handle_message(state, body).await; None }
        "card.action.trigger" => handle_card_action(state, body).await,
        _ => None,
    }
}

async fn handle_message(state: &Arc<AppState>, body: &Value) {
    let msg_type = body
        .pointer("/event/message/message_type")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if msg_type != "text" {
        return;
    }

    let chat_id = body
        .pointer("/event/message/chat_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let chat_type = body
        .pointer("/event/message/chat_type")
        .and_then(|v| v.as_str())
        .unwrap_or("group");
    let sender_id = body
        .pointer("/event/sender/sender_id/open_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    if chat_id.is_empty() {
        return;
    }

    let is_p2p = chat_type == "p2p";
    if !state.config.is_authorized(chat_id, sender_id, is_p2p) {
        warn!(chat_id, sender_id, is_p2p, "unauthorized message");
        return;
    }

    let content_str = body
        .pointer("/event/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("{}");
    let content: Value = serde_json::from_str(content_str).unwrap_or(serde_json::json!({}));
    let text = content.get("text").and_then(|v| v.as_str()).unwrap_or("");

    // Has a /printer or /p command → execute it
    if text.contains("/printer") || text.contains("/p ") {
        info!(chat_id, sender_id, "command: {text}");
        execute_and_reply(state, text, chat_id).await;
        return;
    }

    // @bot without command → welcome card
    let mentions = body.pointer("/event/message/mentions");
    if mentions.is_some() {
        info!(chat_id, "sending welcome card");
        send_welcome(state, chat_id).await;
    }
}

/// Handle card button callback. Returns Some(response) for in-place card update,
/// None for async actions (camera) that send a new message.
async fn handle_card_action(state: &Arc<AppState>, body: &Value) -> Option<Value> {
    let action_value = body.pointer("/event/action/value")?;
    let open_id = body
        .pointer("/event/operator/open_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let action = action_value.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let printer = action_value.get("printer").and_then(|v| v.as_str()).unwrap_or("");

    let chat_id = body
        .pointer("/event/context/open_chat_id")
        .and_then(|v| v.as_str())
        .or(state.config.lark_chat_id.as_deref())
        .unwrap_or("");

    if !state.config.is_authorized(chat_id, open_id, false) && !state.config.is_admin(open_id) {
        warn!(open_id, action, "unauthorized button click");
        return None;
    }

    info!(open_id, action, printer, "button click");

    // Fast actions: return updated card in-place
    let card = match action {
        "status" => {
            // No camera for button callback (must respond within 3s)
            if let Some((config, status)) = state.printer_manager.get_status(printer).await {
                Some(cards::build_status_card(&config, &status, None))
            } else {
                None
            }
        }
        "welcome" => {
            let printers_raw = state.printer_manager.list_printers().await;
            let mut printers = Vec::new();
            for (config, online) in &printers_raw {
                let status = state.printer_manager.get_status(&config.name).await
                    .map(|(_, s)| s).unwrap_or_default();
                printers.push((config.clone(), *online, status));
            }
            Some(cards::build_welcome_card(&printers))
        }
        "help" => Some(cards::build_help_card()),
        "pause" => {
            let msg = match state.printer_manager.send_command(printer, Command::Pause).await {
                Ok(()) => format!("⏸ Pause sent to **{printer}**"),
                Err(e) => e,
            };
            Some(cards::build_success_card(&msg))
        }
        "resume" => {
            let msg = match state.printer_manager.send_command(printer, Command::Resume).await {
                Ok(()) => format!("▶ Resume sent to **{printer}**"),
                Err(e) => e,
            };
            Some(cards::build_success_card(&msg))
        }
        "stop" => {
            let msg = match state.printer_manager.send_command(printer, Command::Stop).await {
                Ok(()) => format!("⏹ Stop sent to **{printer}**"),
                Err(e) => e,
            };
            Some(cards::build_success_card(&msg))
        }
        "camera" => {
            // Camera is slow (capture + upload), handle async and send new message
            let state = state.clone();
            let chat_id = chat_id.to_string();
            let printer = printer.to_string();
            tokio::spawn(async move {
                handle_camera(&state, &chat_id, &printer).await;
            });
            // Return toast immediately
            return Some(serde_json::json!({
                "toast": {"type": "info", "content": "Capturing..."}
            }));
        }
        _ => None,
    };

    // Wrap card in callback response format
    card.map(|c| {
        serde_json::json!({
            "card": {
                "type": "raw",
                "data": {
                    "header": c.header,
                    "elements": c.elements
                }
            }
        })
    })
}

async fn send_welcome(state: &Arc<AppState>, chat_id: &str) {
    let printers_raw = state.printer_manager.list_printers().await;
    let mut printers = Vec::new();
    for (config, online) in &printers_raw {
        let status = state
            .printer_manager
            .get_status(&config.name)
            .await
            .map(|(_, s)| s)
            .unwrap_or_default();
        printers.push((config.clone(), *online, status));
    }
    let card = cards::build_welcome_card(&printers);
    reply_card(state, chat_id, &card).await;
}

async fn execute_and_reply(state: &Arc<AppState>, text: &str, chat_id: &str) {
    let cmd = match parse_command(text) {
        Ok(cmd) => cmd,
        Err(e) => {
            reply_card(state, chat_id, &cards::build_error_card(&e)).await;
            return;
        }
    };

    if let PrinterCommand::Camera { ref name } = cmd {
        handle_camera(state, chat_id, name).await;
        return;
    }

    let card = execute_command(state, cmd).await;
    reply_card(state, chat_id, &card).await;
}

async fn reply_card(state: &AppState, chat_id: &str, card: &super::models::LarkCard) {
    if let Some(ref bot) = state.lark_bot {
        if let Err(e) = bot.reply_to_chat(chat_id, card).await {
            error!("failed to reply: {e}");
        }
    }
}

async fn handle_camera(state: &Arc<AppState>, chat_id: &str, name: &str) {
    let (config, status) = match state.printer_manager.get_status(name).await {
        Some(pair) => pair,
        None => {
            reply_card(state, chat_id, &cards::build_error_card(&format!("Printer '{}' not found.", name))).await;
            return;
        }
    };

    let (ip, ac) = match (&config.lan_ip, &config.lan_access_code) {
        (Some(ip), Some(ac)) => (ip.clone(), ac.clone()),
        _ => {
            reply_card(state, chat_id, &cards::build_error_card("No LAN IP configured. Camera requires LAN access.")).await;
            return;
        }
    };

    let result = tokio::task::spawn_blocking(move || {
        crate::printer::camera::capture_snapshot(&ip, &ac)
    }).await;

    match result {
        Ok(Ok(jpeg)) => {
            if let Some(ref bot) = state.lark_bot {
                match bot.upload_image(&jpeg).await {
                    Ok(image_key) => {
                        let card = cards::build_camera_card(&config, &status, Some(&image_key));
                        reply_card(state, chat_id, &card).await;
                    }
                    Err(e) => reply_card(state, chat_id, &cards::build_error_card(&format!("Image upload: {e}"))).await,
                }
            }
        }
        Ok(Err(e)) => reply_card(state, chat_id, &cards::build_error_card(&format!("Camera: {e}"))).await,
        Err(e) => reply_card(state, chat_id, &cards::build_error_card(&format!("Internal: {e}"))).await,
    }
}

/// Best-effort camera snapshot capture + upload. Returns image_key or None.
async fn try_capture_image(state: &Arc<AppState>, config: &crate::printer::models::PrinterConfig) -> Option<String> {
    let (ip, ac) = match (&config.lan_ip, &config.lan_access_code) {
        (Some(ip), Some(ac)) => (ip.clone(), ac.clone()),
        _ => return None,
    };
    let result = tokio::task::spawn_blocking(move || {
        crate::printer::camera::capture_snapshot(&ip, &ac)
    }).await;
    match result {
        Ok(Ok(jpeg)) => {
            if let Some(ref bot) = state.lark_bot {
                bot.upload_image(&jpeg).await.ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Same as try_capture_image but takes &AppState instead of &Arc<AppState>.
async fn try_capture_image_sync(state: &AppState, config: &crate::printer::models::PrinterConfig) -> Option<String> {
    let (ip, ac) = match (&config.lan_ip, &config.lan_access_code) {
        (Some(ip), Some(ac)) => (ip.clone(), ac.clone()),
        _ => return None,
    };
    let result = tokio::task::spawn_blocking(move || {
        crate::printer::camera::capture_snapshot(&ip, &ac)
    }).await;
    match result {
        Ok(Ok(jpeg)) => {
            if let Some(ref bot) = state.lark_bot {
                bot.upload_image(&jpeg).await.ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

async fn execute_command(state: &AppState, cmd: PrinterCommand) -> super::models::LarkCard {
    match cmd {
        PrinterCommand::Add {
            name,
            ip,
            access_code,
            serial,
        } => match state.printer_manager.add_printer_lan(&name, &ip, &access_code, &serial, None).await {
            Ok(()) => cards::build_success_card(&format!("Printer **{name}** added (LAN). Connecting to {ip}...")),
            Err(e) => cards::build_error_card(&e),
        },

        PrinterCommand::AddCloud { name, serial } => {
            match state.printer_manager.add_printer_cloud(&name, &serial, None, None, None).await {
                Ok(()) => cards::build_success_card(&format!("Printer **{name}** added (Cloud).")),
                Err(e) => cards::build_error_card(&e),
            }
        }

        PrinterCommand::CloudLogin { email, password } => {
            let region = &state.config.cloud_region;
            match state.printer_manager.cloud_login(region, &email, &password).await {
                Ok(crate::printer::manager::CloudLoginResult::Ok) => {
                    cards::build_success_card("Cloud login successful.")
                }
                Ok(crate::printer::manager::CloudLoginResult::NeedVerifyCode) => {
                    cards::build_success_card("Verification code sent.\n`/printer cloud-verify <code>`")
                }
                Err(e) => cards::build_error_card(&format!("Cloud login failed: {e}")),
            }
        }

        PrinterCommand::CloudVerify { code } => {
            match state.printer_manager.cloud_verify(&code).await {
                Ok(()) => cards::build_success_card("Cloud login verified."),
                Err(e) => cards::build_error_card(&format!("Verification failed: {e}")),
            }
        }

        PrinterCommand::CloudList => {
            match state.printer_manager.cloud_list_devices().await {
                Ok(devices) => cards::build_cloud_devices_card(&devices),
                Err(e) => cards::build_error_card(&e),
            }
        }

        PrinterCommand::Remove { name } => match state.printer_manager.remove_printer(&name).await {
            Ok(()) => cards::build_success_card(&format!("Printer **{name}** removed.")),
            Err(e) => cards::build_error_card(&e),
        },

        PrinterCommand::List => {
            let printers = state.printer_manager.list_printers().await;
            cards::build_list_card(&printers)
        }

        PrinterCommand::Status { name } => {
            match state.printer_manager.get_status(&name).await {
                Some((config, status)) => {
                    let image_key = try_capture_image_sync(state, &config).await;
                    cards::build_status_card(&config, &status, image_key.as_deref())
                }
                None => cards::build_error_card(&format!("Printer '{}' not found.", name)),
            }
        }

        PrinterCommand::History { name, days } => {
            let since = Utc::now() - Duration::days(days);
            let conn = state.db.lock().await;
            match db::query_history(&conn, since, name.as_deref()) {
                Ok(records) => {
                    let label = match &name {
                        Some(n) => format!("{n} (last {days} days)"),
                        None => format!("All (last {days} days)"),
                    };
                    cards::build_history_card(&records, &label)
                }
                Err(e) => cards::build_error_card(&format!("Database error: {e}")),
            }
        }

        PrinterCommand::Pause { name } => {
            match state.printer_manager.send_command(&name, Command::Pause).await {
                Ok(()) => cards::build_success_card(&format!("⏸ Pause sent to **{name}**.")),
                Err(e) => cards::build_error_card(&e),
            }
        }

        PrinterCommand::Resume { name } => {
            match state.printer_manager.send_command(&name, Command::Resume).await {
                Ok(()) => cards::build_success_card(&format!("▶ Resume sent to **{name}**.")),
                Err(e) => cards::build_error_card(&e),
            }
        }

        PrinterCommand::Stop { name } => {
            match state.printer_manager.send_command(&name, Command::Stop).await {
                Ok(()) => cards::build_success_card(&format!("⏹ Stop sent to **{name}**.")),
                Err(e) => cards::build_error_card(&e),
            }
        }

        PrinterCommand::Summary { weekly } => {
            let days = if weekly { 7 } else { 1 };
            let since = Utc::now() - Duration::days(days);
            let conn = state.db.lock().await;
            match db::query_history(&conn, since, None) {
                Ok(records) => {
                    let label = if weekly { "Weekly" } else { "Daily" };
                    cards::build_summary_card(label, &records).card
                }
                Err(e) => cards::build_error_card(&format!("Database error: {e}")),
            }
        }

        PrinterCommand::Help => cards::build_help_card(),

        PrinterCommand::Camera { .. } => unreachable!(),
    }
}
