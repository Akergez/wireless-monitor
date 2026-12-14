//! D-Bus client for `luchd` (`dev.luch.Luch1`).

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
    let mut out = Vec::with_capacity(rows.len());
    for (id, name, model, addr, _ifname, port, connected, mirroring) in rows {
        let stats_summary = if mirroring {
            p.stats(&id).ok().and_then(|raw| format_stats(&raw))
        } else {
            None
        };
        out.push(ReceiverInfo {
            id,
            name,
            model,
            addr,
            port,
            connected,
            mirroring,
            stats_summary,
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
