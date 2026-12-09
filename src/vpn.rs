use netdev::{
    interface::{state::OperState, types::InterfaceType},
    Interface,
};
use std::net::{Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone)]
pub struct VpnInterfaceCandidate {
    pub name: String,
    pub friendly_name: String,
    pub description: String,
    pub if_type: InterfaceType,
    pub oper_state: OperState,
    pub is_up: bool,
    pub is_loopback: bool,
    pub is_tun_flags: bool,
    pub is_default: bool,
    pub has_routable_ipv4: bool,
    pub has_routable_ipv6: bool,
    pub has_global_ipv6: bool,
}

impl VpnInterfaceCandidate {
    fn from_netdev(iface: &Interface) -> Self {
        Self {
            name: iface.name.to_ascii_lowercase(),
            friendly_name: iface
                .friendly_name
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase(),
            description: iface
                .description
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase(),
            if_type: iface.if_type,
            oper_state: iface.oper_state,
            is_up: iface.is_up(),
            is_loopback: iface.is_loopback(),
            is_tun_flags: iface.is_tun(),
            is_default: iface.default,
            has_routable_ipv4: iface
                .ipv4
                .iter()
                .any(|net| is_routable_ipv4(net.addr())),
            has_routable_ipv6: iface
                .ipv6
                .iter()
                .any(|net| is_routable_ipv6(net.addr())),
            has_global_ipv6: iface
                .ipv6
                .iter()
                .any(|net| is_global_ipv6(net.addr())),
        }
    }
}

fn is_routable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_loopback() && !ip.is_link_local()
}

fn is_routable_ipv6(ip: Ipv6Addr) -> bool {
    let seg0 = ip.segments()[0];
    let is_link_local = (seg0 & 0xffc0) == 0xfe80;
    !ip.is_unspecified() && !ip.is_loopback() && !is_link_local
}

fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xe000) == 0x2000
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn has_prefix_token(text: &str, prefixes: &[&str]) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| prefixes.iter().any(|prefix| tok.starts_with(prefix)))
}

fn is_excluded_virtual_adapter(combined_lower: &str) -> bool {
    contains_any(
        combined_lower,
        &[
            "docker",
            "veth",
            "virbr",
            "lxcbr",
            "vboxnet",
            "virtualbox",
            "vmware",
            "vmnet",
            "hyper-v",
            "vethernet",
            "wsl",
            "teredo",
            "6to4",
            "isatap",
            "ip-https",
            "bluetooth",
            "npcap",
            "loopback",
        ],
    )
}

pub fn is_vpn_candidate(c: &VpnInterfaceCandidate) -> bool {
    if !c.is_up
        || c.is_loopback
        || matches!(
            c.oper_state,
            OperState::NotPresent | OperState::Down | OperState::LowerLayerDown
        )
    {
        return false;
    }
    let has_any_routable_ipv6 = c.has_routable_ipv6 || c.has_global_ipv6;
    if !(c.has_routable_ipv4 || has_any_routable_ipv6) {
        return false;
    }
    let name_lower = c.name.to_ascii_lowercase();
    let combined = format!(
        "{name_lower} {} {}",
        c.friendly_name.to_ascii_lowercase(),
        c.description.to_ascii_lowercase()
    );
    if name_lower == "lo" || name_lower.starts_with("lo") || combined.contains("loopback") {
        return false;
    }

    // Explicit VPN client / tunnel driver names take precedence over virtual switch wrappers
    // (e.g. "vEthernet (ProtonVPN)"), while non-VPN VM/Docker bridges stay excluded below.
    if contains_any(
        &combined,
        &[
            "proton",
            "wireguard",
            "wintun",
            "openvpn",
            "tap-windows",
            "nordlynx",
            "nordvpn",
            "mullvad",
            "tailscale",
            "surfshark",
            "expressvpn",
            "windscribe",
            "cyberghost",
            "softether",
            "anyconnect",
            "globalprotect",
            "fortinet",
            "juniper",
        ],
    ) {
        return true;
    }

    if is_excluded_virtual_adapter(&combined) {
        return false;
    }

    // Kernel tunnel / PPP interfaces when actively configured (avoids idle macOS link-local utun).
    let is_named_tunnel = has_prefix_token(&name_lower, &["tun", "tap", "wg", "ppp", "ipsec", "utun"]);
    let is_tunnel_type = matches!(
        c.if_type,
        InterfaceType::Tunnel | InterfaceType::ProprietaryVirtual | InterfaceType::Ppp
    );
    if c.is_default && (is_tunnel_type || c.is_tun_flags || is_named_tunnel) {
        return true;
    }
    if has_prefix_token(&name_lower, &["wg", "tun", "tap", "ppp", "ipsec"]) {
        return true;
    }
    if name_lower.starts_with("utun") {
        // Apple services often keep link-local or ULA utun adapters around; accept active IPv4
        // or global unicast IPv6 (e.g. IPv6-only split-tunnel VPN).
        return c.has_routable_ipv4 || c.has_global_ipv6;
    }
    matches!(c.if_type, InterfaceType::Tunnel) || c.is_tun_flags
}

pub fn detect_active_vpn(candidates: &[VpnInterfaceCandidate]) -> bool {
    candidates.iter().any(is_vpn_candidate)
}

/// Checks live OS network interfaces to determine whether a VPN tunnel appears active.
pub fn is_vpn_active() -> bool {
    let candidates: Vec<_> = netdev::get_interfaces()
        .iter()
        .map(VpnInterfaceCandidate::from_netdev)
        .collect();
    detect_active_vpn(&candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_candidate() -> VpnInterfaceCandidate {
        VpnInterfaceCandidate {
            name: String::new(),
            friendly_name: String::new(),
            description: String::new(),
            if_type: InterfaceType::Ethernet,
            oper_state: OperState::Up,
            is_up: true,
            is_loopback: false,
            is_tun_flags: false,
            is_default: false,
            has_routable_ipv4: false,
            has_routable_ipv6: false,
            has_global_ipv6: false,
        }
    }

    #[test]
    fn detects_proton_wireguard_and_openvpn_adapters() {
        let proton_win = VpnInterfaceCandidate {
            name: "{GUID}".into(),
            friendly_name: "ProtonVPN".into(),
            description: "ProtonVPN Tunnel".into(),
            if_type: InterfaceType::ProprietaryVirtual,
            is_default: true,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        assert!(detect_active_vpn(&[proton_win.clone()]));

        // Even with split tunneling (not default route), an up Proton adapter with IP is detected.
        let mut proton_split = proton_win;
        proton_split.is_default = false;
        assert!(detect_active_vpn(&[proton_split]));

        let linux_wg = VpnInterfaceCandidate {
            name: "proton0".into(),
            if_type: InterfaceType::Tunnel,
            oper_state: OperState::Unknown,
            is_tun_flags: true,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        assert!(detect_active_vpn(&[linux_wg]));

        let mac_utun_vpn = VpnInterfaceCandidate {
            name: "utun4".into(),
            if_type: InterfaceType::Tunnel,
            is_tun_flags: true,
            is_default: true,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        assert!(detect_active_vpn(&[mac_utun_vpn]));
    }

    #[test]
    fn ignores_disconnected_vm_docker_and_idle_system_tunnels() {
        let down_proton = VpnInterfaceCandidate {
            friendly_name: "ProtonVPN".into(),
            description: "ProtonVPN Tunnel".into(),
            if_type: InterfaceType::ProprietaryVirtual,
            oper_state: OperState::Down,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        let docker = VpnInterfaceCandidate {
            name: "docker0".into(),
            if_type: InterfaceType::Bridge,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        let hyperv = VpnInterfaceCandidate {
            friendly_name: "vEthernet (WSL)".into(),
            description: "Hyper-V Virtual Ethernet Adapter".into(),
            if_type: InterfaceType::Ethernet,
            has_routable_ipv4: true,
            ..base_candidate()
        };
        let teredo = VpnInterfaceCandidate {
            friendly_name: "Teredo Tunneling Pseudo-Interface".into(),
            description: "Microsoft Teredo Tunneling Adapter".into(),
            if_type: InterfaceType::Tunnel,
            has_routable_ipv6: true,
            ..base_candidate()
        };
        let apple_idle_utun = VpnInterfaceCandidate {
            name: "utun1".into(),
            if_type: InterfaceType::Tunnel,
            is_tun_flags: true,
            has_routable_ipv4: false,
            has_routable_ipv6: false,
            ..base_candidate()
        };
        assert!(!detect_active_vpn(&[
            down_proton,
            docker,
            hyperv,
            teredo,
            apple_idle_utun,
        ]));

        // Explicit VPN wrapped in vEthernet and IPv6-only macOS split-tunnel utun are detected.
        let vethernet_proton = VpnInterfaceCandidate {
            friendly_name: "vEthernet (ProtonVPN)".into(),
            description: "Hyper-V Virtual Ethernet Adapter".into(),
            has_routable_ipv4: true,
            ..base_candidate()
        };
        let ipv6_split_utun = VpnInterfaceCandidate {
            name: "utun5".into(),
            if_type: InterfaceType::Tunnel,
            is_tun_flags: true,
            has_global_ipv6: true,
            has_routable_ipv6: true,
            ..base_candidate()
        };
        assert!(detect_active_vpn(&[vethernet_proton]));
        assert!(detect_active_vpn(&[ipv6_split_utun]));
    }

    #[test]
    fn live_interface_probe_and_netdev_conversion_run_cleanly() {
        let iface = netdev::Interface::dummy();
        let candidate = VpnInterfaceCandidate::from_netdev(&iface);
        assert!(!is_vpn_candidate(&candidate));
        let _ = is_vpn_active();
    }
}
