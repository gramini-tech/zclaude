//! `cdeck setup wsl usb`: which USB ports of the machine are the distribution's.
//!
//! By port and not by device: a board that is flashed comes back under another name at the same port.

use serde_json::Value;

use super::look::said;
use super::{Kept, Windows};
use crate::model::cli::{self, CliError, Outcome};
use crate::model::paths::Home;
use crate::service::manager::Run;

/// As root: what is plugged in belongs to the person, as on a desktop, so a session opens it
/// without a group or a password.
fn rules(user: &str) -> String {
    format!(
        r#"
cat > /etc/udev/rules.d/70-cdeck-usb.rules <<'RULES' || exit 1
SUBSYSTEM=="usb", ENV{{DEVTYPE}}=="usb_device", OWNER="{user}", MODE="0660"
SUBSYSTEM=="tty", KERNEL=="ttyUSB*|ttyACM*", OWNER="{user}"
SUBSYSTEM=="hidraw", OWNER="{user}"
RULES
udevadm control --reload && udevadm trigger
"#
    )
}

#[derive(Debug, PartialEq, Eq)]
pub struct Device {
    pub port: String,
    pub name: String,
    /// An administrator has let it be given away.
    pub is_shared: bool,
    pub is_attached: bool,
}

/// `usbipd state`: what is plugged in, as JSON. A device that is only remembered has no port.
pub fn devices(text: &str) -> Vec<Device> {
    let state: Value =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or(Value::Null);
    let has = |device: &Value, key: &str| device.get(key).is_some_and(|v| !v.is_null());
    state
        .get("Devices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|device| {
            Some(Device {
                port: device.get("BusId")?.as_str()?.to_owned(),
                name: device
                    .get("Description")
                    .and_then(Value::as_str)
                    .unwrap_or("unnamed")
                    .to_owned(),
                is_shared: has(device, "PersistedGuid"),
                is_attached: has(device, "ClientIPAddress"),
            })
        })
        .collect()
}

pub fn command(
    home: &Home,
    run: &dyn Run,
    port: Option<&str>,
    remove: bool,
    again: &dyn Fn() -> Result<(), CliError>,
) -> Outcome {
    let Some(mut kept) = Kept::read(home) else {
        return Err(CliError::usage("No distribution is set up yet.").with_hint("cdeck setup wsl"));
    };
    let state = run.run("usbipd", &["state"], None);
    if !state.ok {
        return Err(CliError::usage("usbipd, which hands USB devices to Linux, does not answer.").with_hint(
            "`winget install --interactive --exact dorssel.usbipd-win` installs it; then open a new terminal.",
        ));
    }
    let devices = devices(&state.stdout);
    let Some(port) = port else {
        list(&kept, &devices);
        return Ok(cli::exit::OK);
    };
    if remove {
        if !kept.usb.iter().any(|p| p == port) {
            return Err(CliError::usage(format!(
                "Port {port} is not {}'s.",
                kept.distribution
            )));
        }
        kept.usb.retain(|p| p != port);
        kept.write(home)?;
        again()?;
        let _ = run.run("usbipd", &["detach", "--busid", port], None);
        cli::success(&format!("Port {port} is Windows' again."));
        return Ok(cli::exit::OK);
    }
    let Some(device) = devices.iter().find(|d| d.port == port) else {
        return Err(
            CliError::usage(format!("Nothing is plugged in at port {port}."))
                .with_hint("`cdeck setup wsl usb` lists what is."),
        );
    };
    if !device.is_shared {
        return Err(CliError::usage(format!("Windows does not share {} yet.", device.name)).with_hint(format!(
            "Once, in a PowerShell opened as administrator: `usbipd bind --busid {port}`. Then run this again."
        )));
    }
    let side = Windows {
        run,
        folder: std::path::Path::new(""),
        tell: &cli::info,
    };
    let user = side.facts(&kept.distribution)?.user;
    let ruled = side.script(&kept.distribution, true, &rules(&user));
    if !ruled.ok {
        return Err(CliError::usage(format!(
            "Devices could not be made {user}'s in {}.",
            kept.distribution
        ))
        .with_hint(said(&ruled)));
    }
    if !kept.usb.iter().any(|p| p == port) {
        kept.usb.push(port.to_owned());
        kept.write(home)?;
    }
    again()?;
    cli::success(&format!(
        "{} is {}'s, as is whatever is plugged into port {port} later. Windows does not see it meanwhile.",
        device.name, kept.distribution
    ));
    Ok(cli::exit::OK)
}

fn list(kept: &Kept, devices: &[Device]) {
    for device in devices {
        let is_ours = kept.usb.contains(&device.port);
        let state = match (is_ours, device.is_attached) {
            (true, true) => "in use there",
            (true, false) => "being attached",
            (false, _) => "Windows'",
        };
        cli::out(&format!("{:<7}{state:<16}{}", device.port, device.name));
    }
    for port in kept
        .usb
        .iter()
        .filter(|p| !devices.iter().any(|d| &d.port == *p))
    {
        cli::out(&format!("{port:<7}{:<16}nothing plugged in", "kept"));
    }
    cli::info(&format!(
        "`cdeck setup wsl usb <port>` gives one to {}; --remove takes it back.",
        kept.distribution
    ));
}
