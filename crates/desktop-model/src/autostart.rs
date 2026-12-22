use zenpie_x::autostart::{self, AutostartConfig};

pub fn is_enabled(cfg: &AutostartConfig) -> Result<bool, String> {
    autostart::is_enabled(cfg).map_err(|e| e.to_string())
}

pub fn enable(cfg: &AutostartConfig) -> Result<(), String> {
    autostart::enable(cfg)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn disable(cfg: &AutostartConfig) -> Result<(), String> {
    autostart::disable(cfg).map_err(|e| e.to_string())
}
