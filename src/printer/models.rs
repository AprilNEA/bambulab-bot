use chrono::{DateTime, Utc};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct PrinterConfig {
    pub id: i64,
    pub name: String,
    pub serial: String,
    pub mode: ConnectionMode,
    pub model: Option<String>,
    pub lan_ip: Option<String>,
    pub lan_access_code: Option<String>,
}

impl PrinterConfig {
    /// "猫猫大人 (P1S)" or "猫猫大人" if model unknown
    pub fn label(&self) -> String {
        match &self.model {
            Some(m) => format!("{} ({})", self.name, m),
            None => self.name.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ConnectionMode {
    Lan {
        ip: String,
        access_code: String,
    },
    Cloud {
        region: String,
    },
}

#[derive(Debug, Clone)]
pub struct PrinterStatus {
    pub online: bool,
    pub gcode_state: GcodeState,
    pub progress_pct: Option<i64>,
    pub remaining_minutes: Option<i64>,
    pub layer_current: Option<i64>,
    pub layer_total: Option<i64>,
    pub nozzle_temp: Option<f64>,
    pub nozzle_target: Option<i64>,
    pub bed_temp: Option<f64>,
    pub bed_target: Option<i64>,
    pub chamber_temp: Option<i64>,
    pub subtask_name: Option<String>,
    pub gcode_file: Option<String>,
    pub wifi_signal: Option<String>,
    pub spd_lvl: Option<i64>,
    pub last_update: Instant,
}

impl Default for PrinterStatus {
    fn default() -> Self {
        Self {
            online: false,
            gcode_state: GcodeState::Idle,
            progress_pct: None,
            remaining_minutes: None,
            layer_current: None,
            layer_total: None,
            nozzle_temp: None,
            nozzle_target: None,
            bed_temp: None,
            bed_target: None,
            chamber_temp: None,
            subtask_name: None,
            gcode_file: None,
            wifi_signal: None,
            spd_lvl: None,
            last_update: Instant::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GcodeState {
    Idle,
    Prepare,
    Running,
    Pause,
    Finish,
    Failed,
    Unknown(String),
}

impl GcodeState {
    pub fn from_str(s: &str) -> Self {
        match s {
            "IDLE" => Self::Idle,
            "PREPARE" => Self::Prepare,
            "RUNNING" => Self::Running,
            "PAUSE" => Self::Pause,
            "FINISH" => Self::Finish,
            "FAILED" => Self::Failed,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Idle => "Idle",
            Self::Prepare => "Preparing",
            Self::Running => "Printing",
            Self::Pause => "Paused",
            Self::Finish => "Finished",
            Self::Failed => "Failed",
            Self::Unknown(_) => "Unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PrintRecord {
    pub id: String,
    pub printer_id: i64,
    pub printer_name: String,
    pub file_name: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub result: PrintResult,
    pub total_layers: Option<i64>,
    pub duration_minutes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintResult {
    Completed,
    Failed,
    Cancelled,
}

impl PrintResult {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Cancelled,
        }
    }
}
