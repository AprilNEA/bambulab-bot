use serde_json::json;

use super::models::{LarkCard, LarkHeader, LarkMessage, LarkTitle};
use crate::alert::AlertEvent;
use crate::printer::cloud::CloudDevice;
use crate::printer::models::{ConnectionMode, PrintRecord, PrinterConfig, PrinterStatus};

pub fn build_alert_card(event: &AlertEvent) -> LarkMessage {
    let (template, title, elements) = match event {
        AlertEvent::PrintStarted {
            printer_name,
            model,
            file_name,
            nozzle_target,
            bed_target,
            layer_total,
        } => {
            let label = alert_label(printer_name, model);
            let mut text = format!("**文件:** {file_name}");
            if let (Some(nt), Some(bt)) = (nozzle_target, bed_target) {
                text.push_str(&format!("\n**目标温度:** Nozzle→{nt}°C, Bed→{bt}°C"));
            }
            if let Some(layers) = layer_total {
                text.push_str(&format!("\n**总层数:** {layers}"));
            }
            let mut elems = vec![md_block(&text)];
            elems.push(json!({
                "tag": "action",
                "actions": [
                    action_btn("📷 Camera", "default", json!({"action": "camera", "printer": printer_name})),
                ]
            }));
            ("green", format!("打印开始 — {label}"), elems)
        }

        AlertEvent::PrintCompleted {
            printer_name,
            model,
            file_name,
            duration_minutes,
            total_layers,
            ..
        } => {
            let label = alert_label(printer_name, model);
            let mut text = format!("**文件:** {file_name}\n**耗时:** {}",
                format_duration(*duration_minutes));
            if let Some(layers) = total_layers {
                text.push_str(&format!("\n**总层数:** {layers}"));
            }
            let mut elems = vec![md_block(&text)];
            elems.push(json!({
                "tag": "action",
                "actions": [
                    action_btn("📷 Camera", "default", json!({"action": "camera", "printer": printer_name})),
                ]
            }));
            ("green", format!("打印完成 — {label}"), elems)
        }

        AlertEvent::PrintFailed {
            printer_name,
            model,
            file_name,
            duration_minutes,
            error_code,
            hms_messages,
            ..
        } => {
            let label = alert_label(printer_name, model);
            let mut text = format!("**文件:** {file_name}\n**耗时:** {}",
                format_duration(*duration_minutes));
            if let Some(code) = error_code {
                text.push_str(&format!("\n**错误码:** {code}"));
            }
            if !hms_messages.is_empty() {
                text.push_str("\n**HMS 消息:**");
                for msg in hms_messages {
                    text.push_str(&format!("\n- {msg}"));
                }
            }
            ("red", format!("打印失败 — {label}"), vec![md_block(&text)])
        }

        AlertEvent::PrintCancelled {
            printer_name,
            model,
            file_name,
            duration_minutes,
            ..
        } => {
            let label = alert_label(printer_name, model);
            (
                "orange",
                format!("打印取消 — {label}"),
                vec![md_block(&format!("**文件:** {file_name}\n**耗时:** {}",
                    format_duration(*duration_minutes)))],
            )
        }

        AlertEvent::PrintPaused {
            printer_name,
            model,
            file_name,
        } => {
            let label = alert_label(printer_name, model);
            (
                "yellow",
                format!("打印暂停 — {label}"),
                vec![md_block(&format!("**文件:** {file_name}"))],
            )
        }

        AlertEvent::PrintResumed {
            printer_name,
            model,
            file_name,
        } => {
            let label = alert_label(printer_name, model);
            (
                "blue",
                format!("打印恢复 — {label}"),
                vec![md_block(&format!("**文件:** {file_name}"))],
            )
        }

        AlertEvent::ProgressMilestone {
            printer_name,
            model,
            file_name,
            percent,
            remaining_minutes,
            layer_current,
            layer_total,
            nozzle_temp,
            bed_temp,
        } => {
            let label = alert_label(printer_name, model);
            let mut text = format!("**文件:** {file_name}\n**进度:** {percent}%");
            if let (Some(cur), Some(total)) = (layer_current, layer_total) {
                text.push_str(&format!("\n**层数:** {cur}/{total}"));
            }
            if let Some(mins) = remaining_minutes {
                text.push_str(&format!("\n**剩余时间:** {}", format_duration(*mins)));
            }
            if let (Some(nt), Some(bt)) = (nozzle_temp, bed_temp) {
                text.push_str(&format!("\n**温度:** Nozzle {nt:.0}°C / Bed {bt:.0}°C"));
            }
            ("blue", format!("进度 {percent}% — {label}"), vec![md_block(&text)])
        }

        AlertEvent::TempAnomaly {
            printer_name,
            model,
            component,
            current,
            target,
        } => {
            let label = alert_label(printer_name, model);
            let deviation = current - target;
            let text = format!(
                "**组件:** {component}\n**当前:** {current:.1}°C\n**目标:** {target:.1}°C\n**偏差:** {deviation:+.1}°C"
            );
            ("red", format!("温度异常 — {label}"), vec![md_block(&text)])
        }

        AlertEvent::PrintError {
            printer_name,
            model,
            error_code,
            hms_messages,
        } => {
            let label = alert_label(printer_name, model);
            let mut text = String::new();
            if let Some(code) = error_code {
                text.push_str(&format!("**错误码:** {code}\n"));
            }
            if !hms_messages.is_empty() {
                text.push_str("**HMS 消息:**");
                for msg in hms_messages {
                    text.push_str(&format!("\n- {msg}"));
                }
            }
            ("red", format!("打印错误 — {label}"), vec![md_block(&text)])
        }

        AlertEvent::PrinterOffline { printer_name, model } => {
            let label = alert_label(printer_name, model);
            (
                "red",
                format!("打印机离线 — {label}"),
                vec![md_block("打印机连接已断开。")],
            )
        }

        AlertEvent::PrinterOnline { printer_name, model } => {
            let label = alert_label(printer_name, model);
            (
                "green",
                format!("打印机上线 — {label}"),
                vec![md_block("打印机连接成功。")],
            )
        }
    };

    LarkMessage {
        msg_type: "interactive",
        card: LarkCard {
            header: LarkHeader {
                template: template.to_string(),
                title: LarkTitle {
                    content: title,
                    tag: "plain_text",
                },
            },
            elements,
        },
    }
}

pub fn build_status_card(config: &PrinterConfig, status: &PrinterStatus, image_key: Option<&str>) -> LarkCard {
    let pct = status.progress_pct.unwrap_or(0);
    let file = status.subtask_name.as_deref()
        .or(status.gcode_file.as_deref())
        .unwrap_or("--");
    let layers = match (status.layer_current, status.layer_total) {
        (Some(c), Some(t)) if t > 0 => format!("{c}/{t} ({}%)", c * 100 / t),
        (Some(c), Some(t)) => format!("{c}/{t}"),
        (Some(c), None) => format!("{c}"),
        _ => "--".into(),
    };
    let remaining = status.remaining_minutes.map(|m| format_duration(m)).unwrap_or_else(|| "--".into());
    let nozzle = match (status.nozzle_temp, status.nozzle_target) {
        (Some(c), Some(t)) if t > 0 => format!("{c:.0}/{t}°C"),
        (Some(c), _) => format!("{c:.0}°C"),
        _ => "--".into(),
    };
    let bed = match (status.bed_temp, status.bed_target) {
        (Some(c), Some(t)) if t > 0 => format!("{c:.0}/{t}°C"),
        (Some(c), _) => format!("{c:.0}°C"),
        _ => "--".into(),
    };
    let chamber = status.chamber_temp.map(|t| format!("{t}°C")).unwrap_or_else(|| "--".into());
    let mode_label = match &config.mode {
        ConnectionMode::Lan { ip, .. } => format!("LAN {ip}"),
        ConnectionMode::Cloud { region } => format!("Cloud ({region})"),
    };

    let name = &config.name;
    let label = config.label();
    let is_printing = matches!(status.gcode_state, crate::printer::models::GcodeState::Running | crate::printer::models::GcodeState::Pause);

    let mut elements = Vec::new();

    // Image first (if available)
    if let Some(key) = image_key {
        elements.push(json!({
            "tag": "img",
            "img_key": key,
            "alt": { "tag": "plain_text", "content": "Camera" },
            "mode": "fit_horizontal"
        }));
    }

    elements.push(json!({
        "tag": "column_set",
        "flex_mode": "bisect",
        "columns": [
            col_kv("Progress", &format!("{pct}%")),
            col_kv("Layers", &layers),
            col_kv("ETA", &remaining),
        ]
    }));
    elements.push(json!({"tag": "hr"}));
    elements.push(json!({
        "tag": "column_set",
        "flex_mode": "bisect",
        "columns": [
            col_kv("Nozzle", &nozzle),
            col_kv("Bed", &bed),
            col_kv("Chamber", &chamber),
        ]
    }));
    elements.push(json!({"tag": "hr"}));

    // WiFi signal & speed level
    let mut extra_info = format!("**File:** {file}");
    if let Some(ref wifi) = status.wifi_signal {
        extra_info.push_str(&format!("\n**WiFi:** {wifi}"));
    }
    if let Some(spd) = status.spd_lvl {
        let spd_label = match spd {
            1 => "Silent",
            2 => "Standard",
            3 => "Sport",
            4 => "Ludicrous",
            _ => "Unknown",
        };
        extra_info.push_str(&format!("\n**Speed:** {spd_label}"));
    }
    elements.push(md_block(&extra_info));

    // Action buttons
    let mut actions = vec![
        action_btn("📷 Camera", "default", json!({"action": "camera", "printer": name})),
    ];
    if is_printing {
        if status.gcode_state == crate::printer::models::GcodeState::Pause {
            actions.push(action_btn("▶ Resume", "primary", json!({"action": "resume", "printer": name})));
        } else {
            actions.push(action_btn("⏸ Pause", "default", json!({"action": "pause", "printer": name})));
        }
        actions.push(action_btn_confirm("⏹ Stop", "danger", json!({"action": "stop", "printer": name}), "Stop Print?", "This will cancel the current print job."));
    }
    actions.push(action_btn("🔄 Refresh", "default", json!({"action": "status", "printer": name})));
    elements.push(json!({"tag": "action", "actions": actions}));

    // Footer
    elements.push(json!({
        "tag": "note",
        "elements": [{ "tag": "plain_text", "content": format!("{mode_label} · {}", config.serial) }]
    }));

    let title_state = status.gcode_state.display_name();
    let state_emoji = if status.online { "🟢" } else { "🔴" };
    let title_pct = if pct > 0 { format!(" · {pct}%") } else { String::new() };

    LarkCard {
        header: LarkHeader {
            template: state_color(&status.gcode_state, status.online),
            title: LarkTitle {
                content: format!("{state_emoji} {title_state}{title_pct} — {label}"),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_list_card(printers: &[(PrinterConfig, bool)]) -> LarkCard {
    let elements = if printers.is_empty() {
        vec![md_block("No printers configured. Use `/printer add` to add one.")]
    } else {
        printers
            .iter()
            .map(|(config, online)| {
                let emoji = if *online { "🟢" } else { "🔴" };
                let mode_label = match &config.mode {
                    ConnectionMode::Lan { ip, .. } => format!("LAN {ip}"),
                    ConnectionMode::Cloud { region } => format!("Cloud ({region})"),
                };
                md_block(&format!("{emoji} **{}** - {} | {}", config.label(), mode_label, config.serial))
            })
            .collect()
    };

    LarkCard {
        header: LarkHeader {
            template: "blue".to_string(),
            title: LarkTitle {
                content: format!("[Bambu] Printers ({})", printers.len()),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_history_card(records: &[PrintRecord], label: &str) -> LarkCard {
    let elements = if records.is_empty() {
        vec![md_block("No print records found.")]
    } else {
        let mut items: Vec<serde_json::Value> = records
            .iter()
            .take(20)
            .map(|r| {
                let emoji = match r.result {
                    crate::printer::models::PrintResult::Completed => "✅",
                    crate::printer::models::PrintResult::Failed => "❌",
                    crate::printer::models::PrintResult::Cancelled => "⚠️",
                };
                md_block(&format!(
                    "{emoji} **{}** | {} | {} | {}",
                    r.file_name,
                    r.printer_name,
                    format_duration(r.duration_minutes),
                    r.finished_at.format("%m-%d %H:%M"),
                ))
            })
            .collect();

        if records.len() > 20 {
            items.push(md_block(&format!("... and {} more", records.len() - 20)));
        }
        items
    };

    LarkCard {
        header: LarkHeader {
            template: "blue".to_string(),
            title: LarkTitle {
                content: format!("[Bambu] Print History - {label}"),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_summary_card(label: &str, records: &[PrintRecord]) -> LarkMessage {
    let total = records.len();
    let completed = records.iter().filter(|r| r.result == crate::printer::models::PrintResult::Completed).count();
    let failed = records.iter().filter(|r| r.result == crate::printer::models::PrintResult::Failed).count();
    let cancelled = records.iter().filter(|r| r.result == crate::printer::models::PrintResult::Cancelled).count();
    let total_minutes: i64 = records.iter().map(|r| r.duration_minutes).sum();

    let text = format!(
        "**Total Prints:** {total}\n✅ Completed: {completed}  |  ❌ Failed: {failed}  |  ⚠️ Cancelled: {cancelled}\n**Total Print Time:** {}",
        format_duration(total_minutes)
    );

    LarkMessage {
        msg_type: "interactive",
        card: LarkCard {
            header: LarkHeader {
                template: "blue".to_string(),
                title: LarkTitle {
                    content: format!("[Bambu] {label} Summary"),
                    tag: "plain_text",
                },
            },
            elements: vec![md_block(&text)],
        },
    }
}

pub fn build_camera_card(config: &PrinterConfig, status: &PrinterStatus, image_key: Option<&str>) -> LarkCard {
    let now = chrono::Local::now().format("%m-%d %H:%M:%S");
    let pct = status.progress_pct.unwrap_or(0);
    let file = status.subtask_name.as_deref()
        .or(status.gcode_file.as_deref())
        .unwrap_or("--");

    let mut elements = Vec::new();

    // Image first (if available)
    if let Some(key) = image_key {
        elements.push(json!({
            "tag": "img",
            "img_key": key,
            "alt": { "tag": "plain_text", "content": "Camera" },
            "mode": "fit_horizontal"
        }));
    }

    // Compact status bar using column_set
    let layers = match (status.layer_current, status.layer_total) {
        (Some(c), Some(t)) => format!("{c}/{t}"),
        _ => "--".into(),
    };
    let nozzle = status.nozzle_temp.map(|t| format!("{t:.0}")).unwrap_or_else(|| "--".into());
    let bed = status.bed_temp.map(|t| format!("{t:.0}")).unwrap_or_else(|| "--".into());
    let remaining = status.remaining_minutes.map(|m| format_duration(m)).unwrap_or_else(|| "--".into());

    elements.push(json!({
        "tag": "column_set",
        "flex_mode": "bisect",
        "horizontal_spacing": "default",
        "columns": [
            {
                "tag": "column",
                "width": "weighted",
                "weight": 1,
                "elements": [
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**Progress** {pct}%") } },
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**Nozzle** {nozzle}°C") } },
                ]
            },
            {
                "tag": "column",
                "width": "weighted",
                "weight": 1,
                "elements": [
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**Layers** {layers}") } },
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**Bed** {bed}°C") } },
                ]
            },
            {
                "tag": "column",
                "width": "weighted",
                "weight": 1,
                "elements": [
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**ETA** {remaining}") } },
                    { "tag": "div", "text": { "tag": "lark_md", "content": format!("**File** {file}") } },
                ]
            }
        ]
    }));

    // Action buttons
    let name = &config.name;
    elements.push(json!({
        "tag": "action",
        "actions": [
            action_btn("🔄 Refresh", "default", json!({"action": "camera", "printer": name})),
            action_btn("📊 Status", "default", json!({"action": "status", "printer": name})),
        ]
    }));

    // Footer note
    let label = config.label();
    elements.push(json!({
        "tag": "note",
        "elements": [{ "tag": "plain_text", "content": format!("{label} · {now}") }]
    }));

    let title_state = status.gcode_state.display_name();
    let title_pct = if pct > 0 { format!(" · {pct}%") } else { String::new() };

    LarkCard {
        header: LarkHeader {
            template: state_color(&status.gcode_state, status.online),
            title: LarkTitle {
                content: format!("{title_state}{title_pct} — {label}"),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_welcome_card(printers: &[(PrinterConfig, bool, PrinterStatus)]) -> LarkCard {
    let mut elements = Vec::new();

    if printers.is_empty() {
        elements.push(md_block("No printers configured.\nUse `/printer add` or `/printer add-cloud` to get started."));
    } else {
        for (config, online, status) in printers {
            let emoji = if *online { "🟢" } else { "🔴" };
            let state = status.gcode_state.display_name();
            let pct_str = status.progress_pct.map(|p| format!(" · {p}%")).unwrap_or_default();
            let name = &config.name;
            let label = config.label();

            elements.push(md_block(&format!("{emoji} **{label}** — {state}{pct_str}")));
            elements.push(json!({
                "tag": "action",
                "actions": [
                    action_btn("📊 Status", "default", json!({"action": "status", "printer": name})),
                    action_btn("📷 Camera", "default", json!({"action": "camera", "printer": name})),
                ]
            }));
        }
    }

    elements.push(json!({"tag": "hr"}));
    elements.push(json!({
        "tag": "action",
        "actions": [
            action_btn("📋 Help", "default", json!({"action": "help"})),
            action_btn("🔄 Refresh", "default", json!({"action": "welcome"})),
        ]
    }));

    LarkCard {
        header: LarkHeader {
            template: "blue".to_string(),
            title: LarkTitle {
                content: format!("Bambu Lab Bot · {} printers", printers.len()),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_cloud_devices_card(devices: &[CloudDevice]) -> LarkCard {
    let elements = if devices.is_empty() {
        vec![md_block("No devices found in your Bambu Lab account.")]
    } else {
        devices
            .iter()
            .map(|d| {
                let emoji = if d.online { "🟢" } else { "🔴" };
                let model = d.dev_product_name.as_deref().unwrap_or("Unknown");
                md_block(&format!("{emoji} **{}** | {} | `{}`", d.name, model, d.dev_id))
            })
            .collect()
    };

    LarkCard {
        header: LarkHeader {
            template: "blue".to_string(),
            title: LarkTitle {
                content: format!("[Bambu] Cloud Devices ({})", devices.len()),
                tag: "plain_text",
            },
        },
        elements,
    }
}

pub fn build_error_card(message: &str) -> LarkCard {
    LarkCard {
        header: LarkHeader {
            template: "red".to_string(),
            title: LarkTitle {
                content: "[Bambu] Error".to_string(),
                tag: "plain_text",
            },
        },
        elements: vec![md_block(message)],
    }
}

pub fn build_success_card(message: &str) -> LarkCard {
    LarkCard {
        header: LarkHeader {
            template: "green".to_string(),
            title: LarkTitle {
                content: "[Bambu] Success".to_string(),
                tag: "plain_text",
            },
        },
        elements: vec![md_block(message)],
    }
}

pub fn build_help_card() -> LarkCard {
    let text = r#"**LAN Commands:**
`/printer add <name> <ip> <access_code> <serial>` - Add LAN printer

**Cloud Commands:**
`/printer cloud-login <account> <password>` - Login (may trigger SMS code)
`/printer cloud-verify <code>` - Verify SMS/email code
`/printer cloud-list` - List cloud devices
`/printer add-cloud <name> <serial>` - Add cloud printer

**General:**
`/printer list` - List all printers
`/printer status <name>` - Get printer status
`/printer camera <name>` - Capture camera snapshot
`/printer remove <name>` - Remove a printer
`/printer pause/resume/stop <name>` - Control print
`/printer history [name] [--days N]` - Print history
`/printer summary [--weekly]` - Print summary"#;

    LarkCard {
        header: LarkHeader {
            template: "blue".to_string(),
            title: LarkTitle {
                content: "[Bambu] Help".to_string(),
                tag: "plain_text",
            },
        },
        elements: vec![md_block(text)],
    }
}

// --- helpers ---

fn alert_label(name: &str, model: &Option<String>) -> String {
    match model {
        Some(m) => format!("{name} ({m})"),
        None => name.to_string(),
    }
}

fn action_btn(text: &str, btn_type: &str, value: serde_json::Value) -> serde_json::Value {
    json!({
        "tag": "button",
        "text": { "tag": "plain_text", "content": text },
        "type": btn_type,
        "value": value
    })
}

fn action_btn_confirm(text: &str, btn_type: &str, value: serde_json::Value, title: &str, body: &str) -> serde_json::Value {
    json!({
        "tag": "button",
        "text": { "tag": "plain_text", "content": text },
        "type": btn_type,
        "value": value,
        "confirm": {
            "title": { "tag": "plain_text", "content": title },
            "text": { "tag": "plain_text", "content": body }
        }
    })
}

fn state_color(state: &crate::printer::models::GcodeState, online: bool) -> String {
    match state {
        crate::printer::models::GcodeState::Running => "blue",
        crate::printer::models::GcodeState::Pause => "yellow",
        crate::printer::models::GcodeState::Failed => "red",
        crate::printer::models::GcodeState::Finish => "green",
        _ => if online { "blue" } else { "red" },
    }.into()
}

fn col_kv(label: &str, value: &str) -> serde_json::Value {
    json!({
        "tag": "column",
        "width": "weighted",
        "weight": 1,
        "vertical_align": "center",
        "elements": [
            { "tag": "div", "text": { "tag": "lark_md", "content": format!("**{label}**\n{value}") } }
        ]
    })
}

fn md_block(content: &str) -> serde_json::Value {
    json!({
        "tag": "div",
        "text": {
            "tag": "lark_md",
            "content": content
        }
    })
}

fn md_field(content: &str) -> serde_json::Value {
    json!({
        "is_short": true,
        "text": {
            "tag": "lark_md",
            "content": content
        }
    })
}

fn fields_block(fields: Vec<serde_json::Value>) -> serde_json::Value {
    json!({
        "tag": "div",
        "fields": fields
    })
}

fn format_duration(minutes: i64) -> String {
    if minutes < 60 {
        format!("{minutes}min")
    } else {
        let h = minutes / 60;
        let m = minutes % 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m}min")
        }
    }
}
