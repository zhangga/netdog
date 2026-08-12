use std::{env, net::SocketAddr};

const DEFAULT_PANEL_URL: &str = concat!(
    "https://eagle-internal.dailygn.com/d/",
    "fbb514f2-463e-4fd4-a901-58d66ab2a7f5/pst-ds",
    "?orgId=1&from=now-15m&to=now&theme=light&no-sidemenu=1",
    "&id=573&language=zh-CN&var-appid=677975&viewPanel=1&refresh=10s"
);

pub const PANEL_URL_ENV: &str = "NETDOG_DS_FRAMERATE_URL";
pub const CAMP_MAP_NAME: &str = "CampMap";

pub fn should_monitor_map(map_name: Option<&str>) -> bool {
    !map_name.is_some_and(|name| name.eq_ignore_ascii_case(CAMP_MAP_NAME))
}

pub fn configured_panel_url() -> Option<String> {
    env::var(PANEL_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

pub fn panel_url(endpoint: SocketAddr, configured_url: Option<&str>) -> String {
    let base = configured_url.unwrap_or(DEFAULT_PANEL_URL);
    let separator = if base.contains('?') { '&' } else { '?' };
    format!(
        "{base}{separator}var-udp={}",
        percent_encode(&endpoint.to_string())
    )
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(&mut encoded, "%{byte:02X}").expect("writing to a String cannot fail");
        }
    }
    encoded
}
