//! Finds the address that Tailscale gives this computer.

use std::net::Ipv4Addr;
use verso_core::background_command;

/// Where the program is if it cannot be found by its name.
const PROGRAMS: [&str; 3] = [
    "tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    r"C:\Program Files\Tailscale\tailscale.exe",
];

/// Why there is no address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreachable {
    NotInstalled,
    NotConnected,
}

pub fn address() -> Result<Ipv4Addr, Unreachable> {
    for program in PROGRAMS {
        let Ok(output) = background_command(program).args(["ip", "-4"]).output() else {
            continue;
        };
        return parse(&String::from_utf8_lossy(&output.stdout)).ok_or(Unreachable::NotConnected);
    }
    Err(Unreachable::NotInstalled)
}

fn parse(text: &str) -> Option<Ipv4Addr> {
    let address: Ipv4Addr = text.lines().next()?.trim().parse().ok()?;
    // All of them are in 100.64.0.0/10. Any other could be reached by strangers.
    let [first, second, ..] = address.octets();
    (first == 100 && second & 0xc0 == 64).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_of_tailscale_are_taken() {
        assert_eq!(parse("100.101.2.3\n"), Some(Ipv4Addr::new(100, 101, 2, 3)));
        for other in ["", "192.168.0.2", "100.200.1.1", "0.0.0.0", "failed"] {
            assert_eq!(parse(other), None, "{other}");
        }
    }
}
