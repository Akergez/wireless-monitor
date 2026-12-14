//! D-Bus client for `luchd` (`dev.luch.Luch1`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use zbus::blocking::Connection;

pub type ReceiverRow = (String, String, String, String, String, u16, bool, bool);

#[zbus::proxy(
    interface = "dev.luch.Luch1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1"
)]
trait Luch1 {
    fn receivers(&self) -> zbus::Result<Vec<ReceiverRow>>;
    fn refresh(&self) -> zbus::Result<()>;
    fn mirror(&self, id: &str, source: &str) -> zbus::Result<()>;
    fn stop_mirror(&self, id: &str) -> zbus::Result<()>;
    fn stats(&self, id: &str) -> zbus::Result<String>;
    fn add_receiver(&self, link: &str) -> zbus::Result<String>;
    fn pair(&self, id: &str, code: &str) -> zbus::Result<String>;
    fn cancel_pair(&self, id: &str) -> zbus::Result<bool>;
    fn forget(&self, id: &str) -> zbus::Result<()>;
}

#[derive(Clone, Debug)]
pub struct ReceiverInfo {
    pub id: String,
    pub name: String,
    pub model: String,
    pub addr: String,
    pub port: u16,
    pub connected: bool,
    pub mirroring: bool,
    pub stats_summary: Option<String>,
    pub virtual_output: String,
}

fn virtual_outputs_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("luch").join("virtual-outputs.json"))
}

pub fn load_virtual_outputs() -> BTreeMap<String, String> {
    virtual_outputs_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn sanitize_virtual_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
            last_dash = false;
        } else if c == '-' || !last_dash {
            if !out.is_empty() && !last_dash {
                out.push('-');
                last_dash = true;
            }
        }
    }
    out.trim_matches('-').to_string()
}

pub fn resolve_virtual_output_name(
    saved: &BTreeMap<String, String>,
    id: &str,
    name: &str,
) -> String {
    if !id.is_empty()
        && let Some(existing) = saved.get(id).filter(|v| !v.trim().is_empty())
    {
        return existing.clone();
    }
    let slug = sanitize_virtual_slug(name);
    if !slug.is_empty() {
        if slug.starts_with("LUCH-") {
            slug
        } else {
            format!("LUCH-{slug}")
        }
    } else {
        let id_tag: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        if id_tag.is_empty() {
            "LUCH-display".to_string()
        } else {
            format!("LUCH-{id_tag}")
        }
    }
}

/// Build a ready-to-paste `~/.config/niri/config.kdl` snippet for all known clients.
/// If outputs are currently active in `niri`, preserves their live `position x=... y=...`.
pub fn build_niri_config_snippet(receivers: &[ReceiverInfo]) -> String {
    let saved = load_virtual_outputs();
    let mut names: Vec<String> = Vec::new();
    for r in receivers {
        if !names.contains(&r.virtual_output) {
            names.push(r.virtual_output.clone());
        }
    }
    for v in saved.values() {
        if !v.trim().is_empty() && !names.contains(v) {
            names.push(v.clone());
        }
    }

    let live_outputs: serde_json::Value = Command::new("niri")
        .args(["msg", "-j", "outputs"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(serde_json::Value::Null);

    let mut out = String::from("// ~/.config/niri/config.kdl — Wireless Monitor\n");
    if names.is_empty() {
        out.push_str("// Подключите хотя бы один клиент, чтобы получить его имя выхода.\n");
        return out;
    }
    for name in &names {
        let logical = &live_outputs[name]["logical"];
        if let (Some(x), Some(y)) = (logical["x"].as_i64(), logical["y"].as_i64()) {
            out.push_str(&format!(
                "output \"{name}\" {{\n    position x={x} y={y}\n}}\n"
            ));
        } else {
            out.push_str(&format!(
                "output \"{name}\" {{\n    // position x=1920 y=0\n}}\n"
            ));
        }
    }
    out
}

fn proxy() -> Result<Luch1ProxyBlocking<'static>, String> {
    let conn = Connection::session().map_err(|e| format!("D-Bus session: {e}"))?;
    Luch1ProxyBlocking::new(&conn).map_err(|e| format!("dev.luch.Luch1: {e}"))
}

pub fn list_receivers() -> Result<Vec<ReceiverInfo>, String> {
    let p = proxy()?;
    let rows = p
        .receivers()
        .map_err(|e| format!("luchd не отвечает: {e}"))?;
    let saved_outputs = load_virtual_outputs();
    let mut out = Vec::with_capacity(rows.len());
    for (id, name, model, addr, _ifname, port, connected, mirroring) in rows {
        let stats_summary = if mirroring {
            p.stats(&id).ok().and_then(|raw| format_stats(&raw))
        } else {
            None
        };
        let virtual_output = resolve_virtual_output_name(&saved_outputs, &id, &name);
        out.push(ReceiverInfo {
            id,
            name,
            model,
            addr,
            port,
            connected,
            mirroring,
            stats_summary,
            virtual_output,
        });
    }
    Ok(out)
}

fn format_stats(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let mut parts = Vec::new();
    if let Some(fps) = v["fps"].as_f64()
        && fps > 0.0
    {
        parts.push(format!("{fps:.0} fps"));
    }
    if let Some(ms) = v["latency_ms"]
        .as_f64()
        .or_else(|| v["encode_ms"].as_f64())
    {
        parts.push(format!("~{ms:.1} ms"));
    }
    if let Some(codec) = v["codec"].as_str() {
        parts.push(codec.trim_start_matches("video/").to_uppercase());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn refresh() -> Result<(), String> {
    proxy()?
        .refresh()
        .map_err(|e| format!("refresh: {e}"))
}

pub fn start_virtual_mirror(id: &str) -> Result<(), String> {
    proxy()?
        .mirror(id, "virtual")
        .map_err(|e| format!("mirror: {e}"))
}

pub fn stop_mirror(id: &str) -> Result<(), String> {
    proxy()?
        .stop_mirror(id)
        .map_err(|e| format!("stop_mirror: {e}"))
}

pub fn add_receiver(addr: &str) -> Result<String, String> {
    proxy()?
        .add_receiver(addr)
        .map_err(|e| format!("add_receiver: {e}"))
}

pub fn pair(id: &str, code: &str) -> Result<String, String> {
    proxy()?
        .pair(id, code)
        .map_err(|e| format!("pair: {e}"))
}

pub fn cancel_pair(id: &str) {
    if let Ok(p) = proxy() {
        let _ = p.cancel_pair(id);
    }
}

pub fn forget(id: &str) -> Result<(), String> {
    proxy()?
        .forget(id)
        .map_err(|e| format!("forget: {e}"))
}
