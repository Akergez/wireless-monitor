//! System capability & preflight diagnostics for Server (niri/biri + luchd + uinput + PipeWire)
//! and Client (luch-recv + GStreamer + Avahi + local monitors + PipeWire).

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckGroup {
    Server,
    Client,
}

#[derive(Clone, Debug)]
pub struct CheckItem {
    pub id: String,
    pub group: CheckGroup,
    pub title: String,
    pub detail: String,
    pub status: CheckStatus,
    pub fix: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LocalMonitor {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub enabled: bool,
    pub audio_sink: bool,
}

impl LocalMonitor {
    pub fn mode_string(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.refresh_hz)
    }

    pub fn receiver_name(&self) -> String {
        let tag = match (self.width, self.height) {
            (2560, 1440) => "2K".to_string(),
            (3840, 2160) => "4K".to_string(),
            (1920, 1080) => "FHD".to_string(),
            _ => format!("{}p", self.height),
        };
        format!("Client-{tag}-{}", self.name)
    }
}

/// Locate a binary in `PATH` or in the sibling `luch-linux/target/release` / `wireless-monitor/bin` directories.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            for rel in [
                format!("luch-linux/target/release/{name}"),
                format!("wireless-monitor/bin/{name}"),
            ] {
                let p = anc.join(rel);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in [
            format!("luch-linux/target/release/{name}"),
            format!("../luch-linux/target/release/{name}"),
            format!("wireless-monitor/bin/{name}"),
            format!("../wireless-monitor/bin/{name}"),
        ] {
            let p = cwd.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn pipewire_module_exists(file: &str) -> bool {
    for dir in [
        "/usr/lib64/pipewire-0.3",
        "/usr/lib/pipewire-0.3",
        "/usr/lib/x86_64-linux-gnu/pipewire-0.3",
        "/usr/lib/aarch64-linux-gnu/pipewire-0.3",
    ] {
        if Path::new(dir).join(file).is_file() {
            return true;
        }
    }
    false
}

/// Detect physical monitors via `niri msg -j outputs` or KDE `kscreen-doctor -j`.
pub fn detect_local_monitors() -> Vec<LocalMonitor> {
    if let Some(mons) = detect_niri_monitors()
        && !mons.is_empty()
    {
        return mons;
    }
    if let Some(mons) = detect_kscreen_monitors()
        && !mons.is_empty()
    {
        return mons;
    }
    // Fallback presets if compositor isn't queryable (e.g. headless test)
    vec![
        LocalMonitor {
            name: "DP-1".into(),
            width: 2560,
            height: 1440,
            refresh_hz: 240,
            enabled: true,
            audio_sink: true,
        },
        LocalMonitor {
            name: "HDMI-A-1".into(),
            width: 1920,
            height: 1080,
            refresh_hz: 75,
            enabled: true,
            audio_sink: false,
        },
    ]
}

fn detect_niri_monitors() -> Option<Vec<LocalMonitor>> {
    let out = Command::new("niri").args(["msg", "-j", "outputs"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let obj = val.as_object()?;
    let mut list = Vec::new();
    for (name, info) in obj {
        if name.starts_with("LUCH-") || name.starts_with("HEADLESS-") {
            continue;
        }
        let current_idx = info["current_mode"].as_u64()? as usize;
        let mode = info["modes"].get(current_idx)?;
        let w = mode["width"].as_u64()? as u32;
        let h = mode["height"].as_u64()? as u32;
        let hz = (mode["refresh_rate"].as_u64().unwrap_or(60000) as f64 / 1000.0).round() as u32;
        list.push(LocalMonitor {
            name: name.clone(),
            width: w,
            height: h,
            refresh_hz: hz.max(30),
            enabled: true,
            audio_sink: false,
        });
    }
    list.sort_by(|a, b| (b.width * b.height).cmp(&(a.width * a.height)));
    if let Some(first) = list.first_mut() {
        first.audio_sink = true;
    }
    Some(list)
}

fn detect_kscreen_monitors() -> Option<Vec<LocalMonitor>> {
    let out = Command::new("kscreen-doctor").arg("-j").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let outputs = val["outputs"].as_array()?;
    let mut list = Vec::new();
    for o in outputs {
        if !o["connected"].as_bool().unwrap_or(false) || !o["enabled"].as_bool().unwrap_or(false) {
            continue;
        }
        let name = o["name"].as_str().unwrap_or("Display").to_string();
        let current_id = o["currentModeId"].as_str().unwrap_or("");
        let mode = o["modes"]
            .as_array()
            .and_then(|arr| arr.iter().find(|m| m["id"].as_str() == Some(current_id)));
        let Some(m) = mode else { continue };
        let w = m["size"]["width"].as_u64().unwrap_or(1920) as u32;
        let h = m["size"]["height"].as_u64().unwrap_or(1080) as u32;
        let hz = m["refreshRate"].as_f64().unwrap_or(60.0).round() as u32;
        list.push(LocalMonitor {
            name,
            width: w,
            height: h,
            refresh_hz: hz.max(30),
            enabled: true,
            audio_sink: false,
        });
    }
    list.sort_by(|a, b| (b.width * b.height).cmp(&(a.width * a.height)));
    if let Some(first) = list.first_mut() {
        first.audio_sink = true;
    }
    Some(list)
}

/// Run all server and client preflight checks.
pub fn run_diagnostics() -> Vec<CheckItem> {
    let mut items = Vec::new();

    // 1. Server: biri / niri virtual output support
    let niri_help = Command::new("niri")
        .args(["msg", "--help"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let niri_ver = Command::new("niri")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "не найден".into());
    if niri_help.contains("create-virtual-output") {
        items.push(CheckItem {
            id: "srv-biri".into(),
            group: CheckGroup::Server,
            title: "Композитор niri / biri".into(),
            detail: format!("{niri_ver} — виртуальные мониторы поддерживаются"),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-biri".into(),
            group: CheckGroup::Server,
            title: "Композитор niri / biri".into(),
            detail: format!("{niri_ver} — нет команды create-virtual-output"),
            status: CheckStatus::Error,
            fix: Some("./build.sh server --install".into()),
        });
    }

    // 2. Server: niri-virtual hook
    if let Some(p) = find_binary("niri-virtual") {
        items.push(CheckItem {
            id: "srv-niri-virtual".into(),
            group: CheckGroup::Server,
            title: "Утилита niri-virtual".into(),
            detail: format!("Найдена: {}", p.display()),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-niri-virtual".into(),
            group: CheckGroup::Server,
            title: "Утилита niri-virtual".into(),
            detail: "Не найдена в PATH — luchd не включит режим virtual".into(),
            status: CheckStatus::Error,
            fix: Some("sudo ln -sf /usr/local/bin/niri /usr/local/bin/niri-virtual".into()),
        });
    }

    // 3. Server: /dev/uinput writable
    let uinput_ok = OpenOptions::new().write(true).open("/dev/uinput").is_ok();
    if uinput_ok {
        items.push(CheckItem {
            id: "srv-uinput".into(),
            group: CheckGroup::Server,
            title: "Клавомышь (/dev/uinput)".into(),
            detail: "/dev/uinput доступен для записи".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-uinput".into(),
            group: CheckGroup::Server,
            title: "Клавомышь (/dev/uinput)".into(),
            detail: "Нет прав на запись в /dev/uinput — ввод с клиента будет отклонён".into(),
            status: CheckStatus::Warn,
            fix: Some(
                "sudo cp wireless-monitor/server/99-luch-uinput.rules /etc/udev/rules.d/ && sudo usermod -aG input $USER && sudo modprobe uinput && sudo udevadm control --reload-rules && sudo udevadm trigger --name-match=uinput"
                    .into(),
            ),
        });
    }

    // 4. Server: luchd binary
    if let Some(p) = find_binary("luchd") {
        items.push(CheckItem {
            id: "srv-luchd".into(),
            group: CheckGroup::Server,
            title: "Демон luchd".into(),
            detail: format!("Найден: {}", p.display()),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-luchd".into(),
            group: CheckGroup::Server,
            title: "Демон luchd".into(),
            detail: "Бинарник luchd не найден".into(),
            status: CheckStatus::Error,
            fix: Some("./build.sh server".into()),
        });
    }

    // 5. Server: PipeWire RTP source (virtual mic)
    if pipewire_module_exists("libpipewire-module-rtp-source.so") {
        items.push(CheckItem {
            id: "srv-pw-mic".into(),
            group: CheckGroup::Server,
            title: "PipeWire RTP микрофон".into(),
            detail: "libpipewire-module-rtp-source.so установлен".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-pw-mic".into(),
            group: CheckGroup::Server,
            title: "PipeWire RTP микрофон".into(),
            detail: "Модуль libpipewire-module-rtp-source.so не найден".into(),
            status: CheckStatus::Warn,
            fix: Some("sudo dnf install -y pipewire".into()),
        });
    }

    // 6. Server: GStreamer video encoders
    let gst_list = Command::new("gst-inspect-1.0")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let has_hw_enc = gst_list.contains("vah264enc")
        || gst_list.contains("vaav1enc")
        || gst_list.contains("nvh264enc");
    let has_sw_enc = gst_list.contains("x264enc") || gst_list.contains("openh264enc");
    if has_hw_enc {
        items.push(CheckItem {
            id: "srv-enc".into(),
            group: CheckGroup::Server,
            title: "Видеокодер (GPU)".into(),
            detail: "Найден аппаратный энкодер VA-API / NVENC".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else if has_sw_enc {
        items.push(CheckItem {
            id: "srv-enc".into(),
            group: CheckGroup::Server,
            title: "Видеокодер (CPU)".into(),
            detail: "Нет VA-API/NVENC — используется CPU (openh264/x264), рекомендуется Макс. FPS ≤ 60".into(),
            status: CheckStatus::Warn,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "srv-enc".into(),
            group: CheckGroup::Server,
            title: "Видеокодер".into(),
            detail: "Не найдены GStreamer энкодеры (openh264enc / x264enc / va)".into(),
            status: CheckStatus::Error,
            fix: Some("sudo dnf install -y gstreamer1-plugins-bad-free gstreamer1-plugins-ugly".into()),
        });
    }

    // 7. Client: luch-recv binary
    if let Some(p) = find_binary("luch-recv") {
        items.push(CheckItem {
            id: "cli-recv".into(),
            group: CheckGroup::Client,
            title: "Приёмник luch-recv".into(),
            detail: format!("Найден: {}", p.display()),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "cli-recv".into(),
            group: CheckGroup::Client,
            title: "Приёмник luch-recv".into(),
            detail: "Бинарник luch-recv не найден".into(),
            status: CheckStatus::Error,
            fix: Some("./build.sh client".into()),
        });
    }

    // 7b. Client: GStreamer video decoders (needed by luch-recv)
    let has_parse = gst_list.contains("h264parse");
    let has_hw_dec = gst_list.contains("vah264dec")
        || gst_list.contains("nvh264dec")
        || gst_list.contains("v4l2h264dec");
    let has_sw_dec = gst_list.contains("avdec_h264")
        || gst_list.contains("openh264dec")
        || gst_list.contains("dav1ddec");
    if has_parse && has_hw_dec {
        items.push(CheckItem {
            id: "cli-dec".into(),
            group: CheckGroup::Client,
            title: "Видеодекодеры GStreamer (GPU)".into(),
            detail: "Найдены h264parse и аппаратный декодер (VA-API / NVDEC)".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else if has_parse && has_sw_dec {
        items.push(CheckItem {
            id: "cli-dec".into(),
            group: CheckGroup::Client,
            title: "Видеодекодеры GStreamer (CPU)".into(),
            detail: "Найдены программные декодеры (openh264/avdec/dav1d)".into(),
            status: CheckStatus::Warn,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "cli-dec".into(),
            group: CheckGroup::Client,
            title: "Видеодекодеры GStreamer".into(),
            detail: "Не найдены плагины декодирования (h264parse / va / nvcodec / libav) — видео не откроется".into(),
            status: CheckStatus::Error,
            fix: Some(
                "Fedora: sudo dnf install -y gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-libav | Arch: sudo pacman -S gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav"
                    .into(),
            ),
        });
    }

    // 8. Client: PipeWire RTP sink (mic sender)
    if pipewire_module_exists("libpipewire-module-rtp-sink.so") {
        items.push(CheckItem {
            id: "cli-pw-mic".into(),
            group: CheckGroup::Client,
            title: "Отправка микрофона (PipeWire RTP)".into(),
            detail: "libpipewire-module-rtp-sink.so установлен".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "cli-pw-mic".into(),
            group: CheckGroup::Client,
            title: "Отправка микрофона (PipeWire RTP)".into(),
            detail: "Модуль libpipewire-module-rtp-sink.so не найден".into(),
            status: CheckStatus::Warn,
            fix: Some("sudo dnf install -y pipewire".into()),
        });
    }

    // 9. Client: Avahi mDNS
    let avahi_ok = Command::new("systemctl")
        .args(["is-active", "--quiet", "avahi-daemon"])
        .status()
        .is_ok_and(|s| s.success());
    if avahi_ok {
        items.push(CheckItem {
            id: "cli-avahi".into(),
            group: CheckGroup::Client,
            title: "Avahi (mDNS автопоиск)".into(),
            detail: "avahi-daemon активен".into(),
            status: CheckStatus::Ok,
            fix: None,
        });
    } else {
        items.push(CheckItem {
            id: "cli-avahi".into(),
            group: CheckGroup::Client,
            title: "Avahi (mDNS автопоиск)".into(),
            detail: "avahi-daemon не активен — клиенты придётся добавлять по IP".into(),
            status: CheckStatus::Warn,
            fix: Some("sudo systemctl enable --now avahi-daemon".into()),
        });
    }

    items
}
