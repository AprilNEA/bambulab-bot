#[derive(Debug)]
pub enum PrinterCommand {
    Add {
        name: String,
        ip: String,
        access_code: String,
        serial: String,
    },
    AddCloud {
        name: String,
        serial: String,
    },
    CloudLogin {
        email: String,
        password: String,
    },
    CloudVerify {
        code: String,
    },
    CloudList,
    Remove {
        name: String,
    },
    List,
    Status {
        name: String,
    },
    History {
        name: Option<String>,
        days: i64,
    },
    Pause {
        name: String,
    },
    Resume {
        name: String,
    },
    Stop {
        name: String,
    },
    Camera {
        name: String,
    },
    Summary {
        weekly: bool,
    },
    Help,
}

pub fn parse_command(text: &str) -> Result<PrinterCommand, String> {
    let text = text.trim();

    // Strip @mention prefix (Lark sends "@_user_1 /printer ...")
    let text = if let Some(idx) = text.find("/printer") {
        &text[idx..]
    } else if let Some(idx) = text.find("/p ") {
        &text[idx..]
    } else {
        return Err("Command must start with `/printer` or `/p`".into());
    };

    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(PrinterCommand::Help);
    }

    let sub = parts[1];
    match sub {
        "add" => {
            if parts.len() < 6 {
                return Err("Usage: `/printer add <name> <ip> <access_code> <serial>`".into());
            }
            Ok(PrinterCommand::Add {
                name: parts[2].to_string(),
                ip: parts[3].to_string(),
                access_code: parts[4].to_string(),
                serial: parts[5].to_string(),
            })
        }
        "add-cloud" | "ac" => {
            if parts.len() < 4 {
                return Err("Usage: `/printer add-cloud <name> <serial>`".into());
            }
            Ok(PrinterCommand::AddCloud {
                name: parts[2].to_string(),
                serial: parts[3].to_string(),
            })
        }
        "cloud-login" | "cl" => {
            if parts.len() < 4 {
                return Err("Usage: `/printer cloud-login <email> <password>`".into());
            }
            Ok(PrinterCommand::CloudLogin {
                email: parts[2].to_string(),
                password: parts[3].to_string(),
            })
        }
        "cloud-verify" | "cv" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer cloud-verify <code>`".into());
            }
            Ok(PrinterCommand::CloudVerify {
                code: parts[2].to_string(),
            })
        }
        "cloud-list" | "clist" => Ok(PrinterCommand::CloudList),
        "remove" | "rm" | "delete" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer remove <name>`".into());
            }
            Ok(PrinterCommand::Remove {
                name: parts[2].to_string(),
            })
        }
        "list" | "ls" => Ok(PrinterCommand::List),
        "status" | "st" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer status <name>`".into());
            }
            Ok(PrinterCommand::Status {
                name: parts[2].to_string(),
            })
        }
        "history" | "hist" => {
            let mut name = None;
            let mut days: i64 = 7;
            let mut i = 2;
            while i < parts.len() {
                if parts[i] == "--days" && i + 1 < parts.len() {
                    days = parts[i + 1].parse().unwrap_or(7);
                    i += 2;
                } else if name.is_none() {
                    name = Some(parts[i].to_string());
                    i += 1;
                } else {
                    i += 1;
                }
            }
            Ok(PrinterCommand::History { name, days })
        }
        "pause" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer pause <name>`".into());
            }
            Ok(PrinterCommand::Pause {
                name: parts[2].to_string(),
            })
        }
        "resume" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer resume <name>`".into());
            }
            Ok(PrinterCommand::Resume {
                name: parts[2].to_string(),
            })
        }
        "stop" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer stop <name>`".into());
            }
            Ok(PrinterCommand::Stop {
                name: parts[2].to_string(),
            })
        }
        "camera" | "cam" | "snapshot" => {
            if parts.len() < 3 {
                return Err("Usage: `/printer camera <name>`".into());
            }
            Ok(PrinterCommand::Camera {
                name: parts[2].to_string(),
            })
        }
        "summary" => {
            let weekly = parts.iter().any(|p| *p == "--weekly" || *p == "-w");
            Ok(PrinterCommand::Summary { weekly })
        }
        "help" | "h" => Ok(PrinterCommand::Help),
        other => Err(format!("Unknown subcommand: `{other}`. Use `/printer help` for available commands.")),
    }
}
