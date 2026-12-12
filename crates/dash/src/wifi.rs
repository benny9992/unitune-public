//! Wi-Fi on the dash, through NetworkManager's `nmcli` (Raspberry Pi OS
//! uses NetworkManager). Every command runs on its own thread so the dash
//! never waits on the radio; the Settings screen reads the latest state.
//! On a PC there is no `nmcli`, and the page says Wi-Fi is set on the dash.

use std::process::Command;
use std::sync::{Arc, Mutex};

/// The dash's Wi-Fi interface.
const INTERFACE: &str = "wlan0";

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    /// 0 to 100.
    pub signal: u8,
    pub secure: bool,
    pub in_use: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WifiState {
    /// What is running now ("Scanning", "Connecting to …").
    pub busy: Option<String>,
    pub networks: Vec<Network>,
    /// The network the dash is on.
    pub connected: Option<String>,
    /// Its address there, without the /24.
    pub address: Option<String>,
    /// The result of the last thing tried, or why it failed.
    pub message: Option<String>,
    /// nmcli was found and answered.
    pub ready: bool,
    /// Asked at least once.
    pub asked: bool,
}

#[derive(Clone, Default)]
pub struct Wifi {
    state: Arc<Mutex<WifiState>>,
}

impl Wifi {
    /// Sets the state for a picture of the page.
    #[cfg(test)]
    pub fn pretend(&self, state: WifiState) {
        *self.state.lock().expect("wifi state") = state;
    }

    pub fn state(&self) -> WifiState {
        self.state.lock().expect("wifi state").clone()
    }

    /// Reads the connection and the last list of networks, without a new
    /// scan. The first time the Wi-Fi page opens.
    pub fn refresh(&self) {
        self.run("Checking", |state| {
            read_status(state)?;
            list(state, false)
        });
    }

    /// Turns the radio on and looks for networks.
    pub fn scan(&self) {
        self.run("Looking for networks", |state| {
            let _ = nmcli(&["radio", "wifi", "on"]);
            list(state, true)?;
            read_status(state)
        });
    }

    /// Joins a network; NetworkManager keeps it and joins it again at every
    /// start. An empty password is for an open network.
    pub fn connect(&self, ssid: &str, password: &str) {
        let ssid = ssid.to_owned();
        let password = password.to_owned();
        self.run(&format!("Connecting to {ssid}"), move |state| {
            let _ = nmcli(&["radio", "wifi", "on"]);
            let mut args = vec!["--wait", "30", "device", "wifi", "connect", &ssid];
            if !password.is_empty() {
                args.extend(["password", &password]);
            }
            args.extend(["ifname", INTERFACE]);
            nmcli(&args)?;
            read_status(state)?;
            set(state, |s| s.message = Some(format!("Connected to {ssid}.")));
            Ok(())
        });
    }

    fn run<F>(&self, doing: &str, job: F)
    where
        F: FnOnce(&Arc<Mutex<WifiState>>) -> Result<(), String> + Send + 'static,
    {
        {
            let mut state = self.state.lock().expect("wifi state");
            if state.busy.is_some() {
                return;
            }
            state.busy = Some(format!("{doing} …"));
            state.asked = true;
            state.message = None;
        }
        let state = self.state.clone();
        std::thread::spawn(move || {
            let result = job(&state);
            let mut state = state.lock().expect("wifi state");
            state.busy = None;
            if let Err(error) = result {
                state.message = Some(error);
            }
        });
    }
}

fn set(state: &Arc<Mutex<WifiState>>, change: impl FnOnce(&mut WifiState)) {
    change(&mut state.lock().expect("wifi state"));
}

fn read_status(state: &Arc<Mutex<WifiState>>) -> Result<(), String> {
    let text = nmcli(&[
        "-t",
        "-f",
        "GENERAL.STATE,GENERAL.CONNECTION,IP4.ADDRESS",
        "device",
        "show",
        INTERFACE,
    ])?;
    let (connected, address) = parse_status(&text);
    set(state, |s| {
        s.ready = true;
        s.connected = connected;
        s.address = address;
    });
    Ok(())
}

fn list(state: &Arc<Mutex<WifiState>>, rescan: bool) -> Result<(), String> {
    let text = nmcli(&[
        "-t",
        "-f",
        "IN-USE,SIGNAL,SECURITY,SSID",
        "device",
        "wifi",
        "list",
        "ifname",
        INTERFACE,
        "--rescan",
        if rescan { "yes" } else { "no" },
    ])?;
    let networks = parse_list(&text);
    set(state, |s| {
        s.ready = true;
        if rescan && networks.is_empty() {
            s.message = Some("No networks found. Is the phone hotspot or router on?".into());
        }
        s.networks = networks;
    });
    Ok(())
}

/// Runs nmcli; its own words when it fails.
fn nmcli(args: &[&str]) -> Result<String, String> {
    let output = Command::new("nmcli").args(args).output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "Wi-Fi is set on the dash itself (nmcli is not on this computer).".to_owned()
        } else {
            format!("nmcli could not run: {error}")
        }
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.trim().trim_start_matches("Error: ");
        Err(if said.is_empty() {
            "Wi-Fi did not answer.".to_owned()
        } else {
            said.to_owned()
        })
    }
}

/// One line of nmcli's terse output, split at `:` (a `\:` is part of the
/// value).
fn fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    fields.last_mut().expect("a field").push(next);
                }
            }
            ':' => fields.push(String::new()),
            c => fields.last_mut().expect("a field").push(c),
        }
    }
    fields
}

/// The networks seen, strongest first, each name once; hidden ones left out.
pub fn parse_list(text: &str) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for line in text.lines() {
        let parts = fields(line);
        let [in_use, signal, security, ssid] = &parts[..] else {
            continue;
        };
        if ssid.is_empty() {
            continue;
        }
        let network = Network {
            ssid: ssid.clone(),
            signal: signal.parse().unwrap_or(0),
            secure: !security.trim().is_empty() && security.trim() != "--",
            in_use: in_use.trim() == "*",
        };
        match networks.iter_mut().find(|known| known.ssid == network.ssid) {
            Some(known) => {
                known.in_use |= network.in_use;
                if network.signal > known.signal {
                    known.signal = network.signal;
                    known.secure = network.secure;
                }
            }
            None => networks.push(network),
        }
    }
    networks.sort_by(|a, b| b.in_use.cmp(&a.in_use).then(b.signal.cmp(&a.signal)));
    networks
}

/// The network the interface is on, and its address.
pub fn parse_status(text: &str) -> (Option<String>, Option<String>) {
    let mut connected = None;
    let mut address = None;
    let mut up = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = fields(value).join(":");
        match key {
            "GENERAL.STATE" => up = value.trim_start().starts_with("100"),
            "GENERAL.CONNECTION" if !value.is_empty() && value != "--" => {
                connected = Some(value);
            }
            key if key.starts_with("IP4.ADDRESS") && address.is_none() => {
                address = Some(value.split('/').next().unwrap_or("").to_owned());
            }
            _ => {}
        }
    }
    if up {
        (connected, address)
    } else {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_read_strongest_first_each_name_once() {
        let text = "\
 :52:WPA2:Shed\n\
*:78:WPA2:Home\\:5G\n\
 :40:WPA2:Shed\n\
 :90:--:Cafe\n\
 :60:WPA2:\n";
        let networks = parse_list(text);
        let names: Vec<_> = networks.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["Home:5G", "Cafe", "Shed"]);
        assert!(networks[0].in_use && networks[0].secure);
        assert!(!networks[1].secure);
        assert_eq!(networks[2].signal, 52);
    }

    #[test]
    fn the_status_gives_the_network_and_address_only_when_connected() {
        let on = "GENERAL.STATE:100 (connected)\nGENERAL.CONNECTION:Home\nIP4.ADDRESS[1]:192.168.1.23/24\n";
        assert_eq!(
            parse_status(on),
            (Some("Home".into()), Some("192.168.1.23".into()))
        );
        let off = "GENERAL.STATE:30 (disconnected)\nGENERAL.CONNECTION:--\n";
        assert_eq!(parse_status(off), (None, None));
    }
}
