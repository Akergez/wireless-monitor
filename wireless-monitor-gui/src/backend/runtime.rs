//! Process lifecycle management for `luchd`, `luch-recv`, and PipeWire RTP microphone streams.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::backend::diagnostics::{LocalMonitor, find_binary};

#[derive(Default)]
pub struct Runtime {
    pub luchd: Option<Child>,
    pub server_mic: Option<Child>,
    pub client_receivers: Vec<(String, Child)>,
    pub client_mic: Option<Child>,
    pub pairing_code: Arc<Mutex<Option<String>>>,
    pub client_status_line: Arc<Mutex<Option<String>>>,
}

impl Runtime {
    pub fn state_dir() -> PathBuf {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("wireless-monitor-gui");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn config_base() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = base.join("wireless-monitor");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    pub fn ensure_luchd(&mut self, max_fps: u32) -> Result<(), String> {
        // If luchd is already reachable on D-Bus, reuse it.
        if crate::backend::luch::list_receivers().is_ok() {
            return Ok(());
        }
        let bin = find_binary("luchd").ok_or("luchd не найден — соберите через ./build.sh server")?;
        let log_path = Self::state_dir().join("luchd.log");
        let log_file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();
        let mut cmd = Command::new(&bin);
        cmd.env("LUCH_MAX_FPS", max_fps.to_string());
        if let Some(f) = log_file {
            if let Ok(f2) = f.try_clone() {
                cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2));
            } else {
                cmd.stdout(Stdio::null()).stderr(Stdio::from(f));
            }
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        // Ensure niri-virtual shim is in PATH if present next to workspace.
        if let Some(nv) = find_binary("niri-virtual")
            && let Some(dir) = nv.parent()
        {
            let cur = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![dir.to_path_buf()];
            paths.extend(std::env::split_paths(&cur));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("Не удалось запустить luchd: {e}"))?;
        self.luchd = Some(child);
        Ok(())
    }

    pub fn stop_luchd(&mut self) {
        if let Some(mut c) = self.luchd.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = Command::new("pkill").args(["-x", "luchd"]).status();
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    pub fn start_server_mic(&mut self, port: u16) -> Result<(), String> {
        if self.server_mic.is_some() {
            return Ok(());
        }
        let conf = Self::state_dir().join("mic-rx.conf");
        let content = format!(
            r#"context.properties = {{ log.level = 1 }}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt args = {{ nice.level = -11 }} flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-rtp-source
        args = {{
            source.ip = "0.0.0.0"
            source.port = {port}
            sess.latency.msec = 15
            sess.ignore-ssrc = true
            audio.format = "S16BE"
            audio.rate = 48000
            audio.channels = 1
            audio.position = [ MONO ]
            stream.props = {{
                node.name = "wireless-monitor-mic"
                node.description = "Wireless Monitor Microphone"
                media.class = "Audio/Source"
                node.virtual = true
            }}
        }}
    }}
]
"#
        );
        fs::write(&conf, content).map_err(|e| format!("write mic-rx.conf: {e}"))?;
        let child = Command::new("pipewire")
            .args(["-c", &conf.to_string_lossy()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("pipewire mic-rx: {e}"))?;
        self.server_mic = Some(child);
        Ok(())
    }

    pub fn stop_server_mic(&mut self) {
        if let Some(mut c) = self.server_mic.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn start_client(
        &mut self,
        monitors: &[LocalMonitor],
        server_ip: &str,
        send_mic: bool,
        prefer_pcm: bool,
        mic_port: u16,
    ) -> Result<usize, String> {
        self.stop_client();
        // Ensure no stale luch-recv from an earlier run holds port 47800.
        let _ = Command::new("pkill").args(["-x", "luch-recv"]).status();
        std::thread::sleep(std::time::Duration::from_millis(150));

        let bin = find_binary("luch-recv")
            .ok_or("luch-recv не найден — соберите через ./build.sh client")?;

        let enabled: Vec<&LocalMonitor> = monitors.iter().filter(|m| m.enabled).collect();
        if enabled.is_empty() {
            return Err("Выберите хотя бы один монитор".into());
        }

        for (idx, mon) in enabled.iter().enumerate() {
            if idx > 0 {
                // Stagger startup so monitor 1 binds 47800/47802 first and GStreamer scans cleanly.
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            let cfg_dir = Self::config_base().join(format!("mon-{}", mon.name));
            let _ = fs::create_dir_all(&cfg_dir);
            let mut cmd = Command::new(&bin);
            cmd.env("XDG_CONFIG_HOME", &cfg_dir)
                .env("GST_REGISTRY_FORK", "no")
                .args([
                    "--allow",
                    "--name",
                    &mon.receiver_name(),
                    "--display",
                    &mon.mode_string(),
                    "--output",
                    &mon.name,
                    "--window",
                    "native",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            if prefer_pcm {
                cmd.arg("--prefer-pcm");
            }
            if !mon.audio_sink {
                cmd.env("LUCH_RECV_AUDIO_SINK", "fakesink");
            }
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("luch-recv ({}): {e}", mon.name))?;
            if let Some(stderr) = child.stderr.take() {
                let slot = self.pairing_code.clone();
                let status_slot = self.client_status_line.clone();
                let log_file_path = Self::state_dir().join(format!("mon-{}.log", mon.name));
                std::thread::spawn(move || {
                    use std::io::Write as _;
                    let mut logf = fs::File::create(&log_file_path).ok();
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        if let Some(f) = logf.as_mut() {
                            let _ = writeln!(f, "{line}");
                        }
                        if line.contains("decodes ")
                            && let Ok(mut g) = status_slot.lock()
                        {
                            *g = Some(line.clone());
                        }
                        if let Some(code) = extract_pairing_code(&line)
                            && let Ok(mut g) = slot.lock()
                        {
                            *g = Some(code);
                        }
                    }
                });
            }
            self.client_receivers.push((mon.name.clone(), child));
        }

        if send_mic && !server_ip.trim().is_empty() {
            let conf = Self::state_dir().join("mic-tx.conf");
            let content = format!(
                r#"context.properties = {{ log.level = 1 }}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt args = {{ nice.level = -11 }} flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-rtp-sink
        args = {{
            destination.ip = "{}"
            destination.port = {mic_port}
            net.mtu = 1280
            sess.min-ptime = 5
            sess.max-ptime = 10
            audio.format = "S16BE"
            audio.rate = 48000
            audio.channels = 1
            audio.position = [ MONO ]
            stream.props = {{
                node.name = "wireless-monitor-mic-tx"
                node.description = "Wireless Monitor Mic Sender"
                media.class = "Stream/Input/Audio"
                stream.capture.sink = false
            }}
        }}
    }}
]
"#,
                server_ip.trim()
            );
            fs::write(&conf, content).map_err(|e| format!("write mic-tx.conf: {e}"))?;
            let child = Command::new("pipewire")
                .args(["-c", &conf.to_string_lossy()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("pipewire mic-tx: {e}"))?;
            self.client_mic = Some(child);
        }

        Ok(enabled.len())
    }

    pub fn stop_client(&mut self) {
        for (_, mut c) in self.client_receivers.drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = self.client_mic.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Ok(mut g) = self.pairing_code.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.client_status_line.lock() {
            *g = None;
        }
    }

    pub fn client_running(&mut self) -> bool {
        self.client_receivers
            .retain_mut(|(_, c)| c.try_wait().ok().flatten().is_none());
        !self.client_receivers.is_empty()
    }

    pub fn server_mic_running(&mut self) -> bool {
        if let Some(c) = &mut self.server_mic
            && c.try_wait().ok().flatten().is_some()
        {
            self.server_mic = None;
        }
        self.server_mic.is_some()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop_client();
        self.stop_server_mic();
        if let Some(mut c) = self.luchd.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Look for a 6-digit pairing code in luch-recv logs (e.g. `code: 482 915` or `482915`).
fn extract_pairing_code(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    if !lower.contains("code") && !lower.contains("код") && !lower.contains("pair") {
        return None;
    }
    let digits: String = line.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 6 {
        let last6 = &digits[digits.len() - 6..];
        return Some(format!("{} {}", &last6[..3], &last6[3..]));
    }
    None
}
