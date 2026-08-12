use netdog::ds_framerate::{panel_url, should_monitor_map};

#[test]
fn panel_url_selects_the_current_ds_and_refreshes_every_ten_seconds() {
    let endpoint = "118.196.38.70:20015".parse().unwrap();

    let url = panel_url(endpoint, None);

    assert!(url.contains("from=now-15m&to=now"));
    assert!(url.contains("/d/"));
    assert!(url.contains("viewPanel=1"));
    assert!(url.contains("refresh=10s"));
    assert!(url.contains("var-udp=118.196.38.70%3A20015"));
    assert!(!url.contains("__gops_token="));
}

#[test]
fn configured_panel_url_is_used_without_storing_a_credential_in_code() {
    let endpoint = "[2001:db8::1]:20015".parse().unwrap();

    let url = panel_url(endpoint, Some("https://metrics.example/panel?tenant=test"));

    assert_eq!(
        url,
        "https://metrics.example/panel?tenant=test&var-udp=%5B2001%3Adb8%3A%3A1%5D%3A20015"
    );
}

#[test]
fn camp_map_does_not_monitor_the_grafana_panel() {
    assert!(!should_monitor_map(Some("CampMap")));
    assert!(!should_monitor_map(Some("campmap")));
    assert!(should_monitor_map(Some("Whitewoods_Day")));
    assert!(should_monitor_map(None));
}
