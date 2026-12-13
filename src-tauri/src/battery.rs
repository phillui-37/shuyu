use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatteryStatus {
    pub level_percent: Option<u8>,
    pub charging: Option<bool>,
}

#[allow(dead_code)]
pub fn parse_macos_pmset_output(output: &str) -> BatteryStatus {
    let mut level_percent: Option<u8> = None;
    let mut charging: Option<bool> = None;

    for line in output.lines() {
        let trimmed = line.trim();
        let Some(pct_idx) = trimmed.find('%') else {
            continue;
        };
        let prefix = &trimmed[..pct_idx];
        let digits: String = prefix
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(parsed) = digits.parse::<u8>() {
            if parsed <= 100 {
                level_percent = Some(parsed);
            }
        }

        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("; charging") || lower.contains("; finishing charge") || lower.contains("; charged") {
            charging = Some(true);
        } else if lower.contains("; discharging") || lower.contains("; not charging") {
            charging = Some(false);
        }
        if level_percent.is_some() {
            break;
        }
    }

    BatteryStatus {
        level_percent,
        charging,
    }
}

#[allow(dead_code)]
pub fn parse_linux_sysfs_values(capacity: Option<&str>, status: Option<&str>) -> BatteryStatus {
    let level_percent = capacity
        .and_then(|raw| raw.trim().parse::<u8>().ok())
        .filter(|pct| *pct <= 100);
    let charging = status.and_then(|raw| match raw.trim().to_ascii_lowercase().as_str() {
        "charging" | "full" => Some(true),
        "discharging" | "not charging" => Some(false),
        _ => None,
    });
    BatteryStatus {
        level_percent,
        charging,
    }
}

#[cfg(target_os = "windows")]
pub async fn read_desktop_battery_status() -> BatteryStatus {
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    let mut status = SystemPowerStatus {
        ac_line_status: 255,
        battery_flag: 255,
        battery_life_percent: 255,
        system_status_flag: 0,
        battery_life_time: u32::MAX,
        battery_full_life_time: u32::MAX,
    };

    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return BatteryStatus::default();
    }

    // 128 = no system battery, 255 = unknown
    if (status.battery_flag & 128) != 0 || status.battery_life_percent > 100 {
        return BatteryStatus::default();
    }

    let charging = if (status.battery_flag & 8) != 0 {
        Some(true)
    } else if status.ac_line_status == 1 {
        Some(true)
    } else if status.ac_line_status == 0 {
        Some(false)
    } else {
        None
    };

    BatteryStatus {
        level_percent: Some(status.battery_life_percent),
        charging,
    }
}

#[cfg(target_os = "macos")]
pub async fn read_desktop_battery_status() -> BatteryStatus {
    tokio::task::spawn_blocking(|| {
        let output = std::process::Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Some(parse_macos_pmset_output(&text))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub async fn read_desktop_battery_status() -> BatteryStatus {
    tokio::task::spawn_blocking(|| {
        let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
        let mut candidates: Vec<std::path::PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                std::fs::read_to_string(path.join("type"))
                    .map(|kind| kind.trim().eq_ignore_ascii_case("Battery"))
                    .unwrap_or(false)
            })
            .collect();
        candidates.sort();
        for dir in candidates {
            let cap = std::fs::read_to_string(dir.join("capacity")).ok();
            let status = std::fs::read_to_string(dir.join("status")).ok();
            let parsed = parse_linux_sysfs_values(cap.as_deref(), status.as_deref());
            if parsed.level_percent.is_some() {
                return Some(parsed);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux", target_os = "android")))]
pub async fn read_desktop_battery_status() -> BatteryStatus {
    BatteryStatus::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macos_pmset_discharging_and_charging() {
        let discharging = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t84%; discharging; 5:12 remaining present: true\n";
        assert_eq!(
            parse_macos_pmset_output(discharging),
            BatteryStatus {
                level_percent: Some(84),
                charging: Some(false),
            }
        );

        let charging = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1234)\t62%; charging; 0:45 remaining present: true\n";
        assert_eq!(
            parse_macos_pmset_output(charging),
            BatteryStatus {
                level_percent: Some(62),
                charging: Some(true),
            }
        );

        let charged = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1234)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(
            parse_macos_pmset_output(charged),
            BatteryStatus {
                level_percent: Some(100),
                charging: Some(true),
            }
        );
    }

    #[test]
    fn parses_macos_pmset_no_battery_desktop_as_none() {
        let desktop = "Now drawing from 'AC Power'\n";
        assert_eq!(parse_macos_pmset_output(desktop), BatteryStatus::default());
        assert_eq!(parse_macos_pmset_output("corrupted 999% output"), BatteryStatus::default());
    }

    #[test]
    fn parses_linux_sysfs_values_safely() {
        assert_eq!(
            parse_linux_sysfs_values(Some("73\n"), Some("Discharging\n")),
            BatteryStatus {
                level_percent: Some(73),
                charging: Some(false),
            }
        );
        assert_eq!(
            parse_linux_sysfs_values(Some("100"), Some("Full")),
            BatteryStatus {
                level_percent: Some(100),
                charging: Some(true),
            }
        );
        assert_eq!(
            parse_linux_sysfs_values(Some("150"), Some("Unknown")),
            BatteryStatus::default()
        );
        assert_eq!(parse_linux_sysfs_values(None, None), BatteryStatus::default());
    }
}
