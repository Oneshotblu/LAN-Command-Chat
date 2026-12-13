//! Network check: finds the common reasons PCs can't see or reach each other and
//! explains them in plain language, with a one-click fix where possible.
//!
//! Looks at: whether the message port could be opened, whether discovery runs,
//! whether this PC is on a network at all, Windows Firewall rules for this program
//! (including the "Block" rules Windows creates when its prompt is dismissed), and
//! whether the network is marked Public.

use std::net::Ipv4Addr;
use std::path::Path;

use crate::platform::hidden_command;

/// How serious a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Ok,
    Info,
    Warning,
    Problem,
}

/// One-click remedies the UI can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    /// Add a Windows Firewall rule for this program (asks for administrator permission).
    AllowInFirewall,
    /// Open Windows network settings (to switch the network to Private).
    OpenNetworkSettings,
    /// Open our Settings (to change the port).
    ChangePort,
    /// Ask the network again who's there.
    SearchAgain,
    /// Add a PC by its IP address.
    AddByAddress,
}

impl Fix {
    pub fn label(&self) -> &'static str {
        match self {
            Fix::AllowInFirewall => "Allow through firewall",
            Fix::OpenNetworkSettings => "Open Wi-Fi / network settings",
            Fix::ChangePort => "Change port",
            Fix::SearchAgain => "Search again",
            Fix::AddByAddress => "Add PC by address",
        }
    }
}

/// One line of the network check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub fix: Option<Fix>,
}

/// What Windows Firewall says about this program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirewallInfo {
    /// The query could run (PowerShell available).
    pub queried: bool,
    /// Firewall profiles that are switched on (Domain, Private, Public).
    pub enabled_profiles: Vec<String>,
    /// Profiles of inbound allow rules for this program ("Any", "Private", "Domain, Private"...).
    pub allow_profiles: Vec<String>,
    /// Number of enabled inbound block rules for this program.
    pub block_rules: usize,
    /// Categories of the current networks (Public, Private, DomainAuthenticated).
    pub network_categories: Vec<String>,
}

/// The app's own view of the network.
#[derive(Debug, Clone, Default)]
pub struct NetState {
    pub port: u16,
    pub listening: bool,
    pub listen_error: Option<String>,
    pub port_in_use: bool,
    pub discovery_ok: bool,
    pub discovery_error: Option<String>,
    pub local_ips: Vec<Ipv4Addr>,
    pub peers_online: usize,
    pub seconds_running: u64,
    /// Phone app: only Wi-Fi counts as "the local network".
    pub wifi_only: bool,
}

/// Ask Windows Firewall about this program. Takes a second or two; run it off the UI thread.
pub fn query_firewall(exe: &Path) -> FirewallInfo {
    let exe = exe.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='SilentlyContinue';\
         $p='{exe}';\
         $r=@(Get-NetFirewallApplicationFilter -Program $p | Get-NetFirewallRule | Where-Object {{ $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' }});\
         'ALLOW=' + (($r | Where-Object {{ $_.Action -eq 'Allow' }} | ForEach-Object {{ $_.Profile.ToString() }}) -join ';');\
         'BLOCK=' + @($r | Where-Object {{ $_.Action -eq 'Block' }}).Count;\
         'NET=' + ((Get-NetConnectionProfile | ForEach-Object {{ $_.NetworkCategory.ToString() }}) -join ';');\
         'FWON=' + ((Get-NetFirewallProfile | Where-Object {{ $_.Enabled -eq 'True' }} | ForEach-Object {{ $_.Name }}) -join ';')"
    );
    let out = hidden_command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .output();
    let Ok(out) = out else { return FirewallInfo::default() };
    parse_firewall_output(&String::from_utf8_lossy(&out.stdout))
}

/// Parse the `KEY=value` lines printed by the query script.
pub fn parse_firewall_output(s: &str) -> FirewallInfo {
    let mut fw = FirewallInfo::default();
    let split = |v: &str| -> Vec<String> {
        v.split(';').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
    };
    for line in s.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("ALLOW=") {
            fw.allow_profiles = split(v);
            fw.queried = true;
        } else if let Some(v) = line.strip_prefix("BLOCK=") {
            fw.block_rules = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("NET=") {
            fw.network_categories = split(v);
        } else if let Some(v) = line.strip_prefix("FWON=") {
            fw.enabled_profiles = split(v);
        }
    }
    fw
}

impl FirewallInfo {
    /// Does an allow rule cover a network of this category?
    pub fn allows_category(&self, category: &str) -> bool {
        let wanted = match category {
            "DomainAuthenticated" => "Domain",
            other => other,
        };
        self.allow_profiles.iter().any(|p| p.contains("Any") || p.contains(wanted))
    }

    fn firewall_on_for(&self, category: &str) -> bool {
        let wanted = match category {
            "DomainAuthenticated" => "Domain",
            other => other,
        };
        self.enabled_profiles.iter().any(|p| p == wanted)
    }
}

/// Turn what we know into plain-language findings, most serious first.
pub fn diagnose(state: &NetState, fw: Option<&FirewallInfo>) -> Vec<Check> {
    let mut v = Vec::new();

    if state.wifi_only && state.local_ips.is_empty() {
        v.push(Check {
            severity: Severity::Problem,
            title: "Not connected to Wi-Fi".into(),
            detail: "LAN Command Chat works only on local Wi-Fi, never over mobile data. Connect to the same Wi-Fi as the computers you want to reach.".into(),
            fix: Some(Fix::OpenNetworkSettings),
        });
        return v;
    }

    if state.local_ips.is_empty() {
        v.push(Check {
            severity: Severity::Problem,
            title: "This PC isn't connected to a network".into(),
            detail: "Connect to the same Wi-Fi or wired network as the other computers. LAN Command Chat only works inside your local network.".into(),
            fix: None,
        });
    } else {
        let ips: Vec<String> = state.local_ips.iter().map(|i| i.to_string()).collect();
        v.push(Check {
            severity: Severity::Ok,
            title: if state.wifi_only { "Connected to Wi-Fi".into() } else { "Connected to the local network".into() },
            detail: if state.wifi_only {
                format!("This phone's Wi-Fi address: {}. Mobile data is never used.", ips.join(", "))
            } else {
                format!("This PC's address: {}", ips.join(", "))
            },
            fix: None,
        });
    }

    if state.listening {
        v.push(Check {
            severity: Severity::Ok,
            title: "Ready to receive messages".into(),
            detail: format!("Listening on port {}.", state.port),
            fix: None,
        });
    } else if state.port_in_use {
        v.push(Check {
            severity: Severity::Problem,
            title: format!("Port {} is already in use", state.port),
            detail: "Another program — or another copy of LAN Command Chat — is using this port, so this PC can't receive messages. Close the other copy, or pick a different port in Settings. Each PC can use its own port; others find it automatically.".into(),
            fix: Some(Fix::ChangePort),
        });
    } else if let Some(e) = &state.listen_error {
        v.push(Check {
            severity: Severity::Problem,
            title: "Can't receive messages".into(),
            detail: format!("Windows didn't let LAN Command Chat open port {}: {e}. Try another port in Settings.", state.port),
            fix: Some(Fix::ChangePort),
        });
    }

    if !state.discovery_ok {
        v.push(Check {
            severity: Severity::Warning,
            title: "Automatic discovery is off".into(),
            detail: format!(
                "Couldn't start looking for other PCs{}. Usually another copy of LAN Command Chat is already open. You can still add a PC by its address.",
                state.discovery_error.as_ref().map(|e| format!(" ({e})")).unwrap_or_default()
            ),
            fix: Some(Fix::AddByAddress),
        });
    }

    if let Some(fw) = fw.filter(|f| f.queried) {
        let categories = if fw.network_categories.is_empty() { vec!["Private".to_string()] } else { fw.network_categories.clone() };
        if fw.block_rules > 0 {
            v.push(Check {
                severity: Severity::Problem,
                title: "Windows Firewall is blocking LAN Command Chat".into(),
                detail: "Other PCs can't reach this one. This usually happens when the Windows Security prompt was closed with \"Cancel\". Click the button and approve the Windows prompt to fix it.".into(),
                fix: Some(Fix::AllowInFirewall),
            });
        } else {
            let blocked_on: Vec<&String> = categories
                .iter()
                .filter(|c| fw.firewall_on_for(c) && !fw.allows_category(c))
                .collect();
            if blocked_on.is_empty() {
                v.push(Check {
                    severity: Severity::Ok,
                    title: "Windows Firewall allows LAN Command Chat".into(),
                    detail: "Other PCs on this network can send messages to this one.".into(),
                    fix: None,
                });
            } else if blocked_on.iter().any(|c| c.as_str() == "Public") {
                v.push(Check {
                    severity: Severity::Warning,
                    title: "This network is set to \"Public\"".into(),
                    detail: "Windows hides this PC from others on Public networks, so messages may not arrive. If this is your home or office network, switch it to \"Private\" in network settings — or allow LAN Command Chat through the firewall.".into(),
                    fix: Some(Fix::AllowInFirewall),
                });
            } else {
                v.push(Check {
                    severity: Severity::Warning,
                    title: "Windows Firewall may block incoming messages".into(),
                    detail: "There's no firewall permission for LAN Command Chat yet. Click the button and approve the Windows prompt so other PCs can reach this one.".into(),
                    fix: Some(Fix::AllowInFirewall),
                });
            }
            if categories.iter().any(|c| c == "Public") && blocked_on.is_empty() {
                v.push(Check {
                    severity: Severity::Info,
                    title: "This network is set to \"Public\"".into(),
                    detail: "LAN Command Chat is allowed, but if other PCs still can't see this one, set the network to \"Private\" in Windows settings.".into(),
                    fix: Some(Fix::OpenNetworkSettings),
                });
            }
        }
    }

    if state.peers_online == 0 && state.seconds_running >= 10 && !state.local_ips.is_empty() {
        v.push(Check {
            severity: Severity::Info,
            title: "No other PCs found yet".into(),
            detail: "Open LAN Command Chat on the other computer and make sure both are on the same network. Some Wi-Fi networks (guest networks, hotels) keep devices apart — then add the PC by its address, or use a wired/home network.".into(),
            fix: Some(Fix::SearchAgain),
        });
    }

    v.sort_by(|a, b| b.severity.cmp(&a.severity));
    v
}

/// Program and arguments that (with administrator permission) replace any block
/// rules for this program with one allow rule limited to the local subnet.
pub fn allow_firewall_command(exe: &Path) -> (String, String) {
    let exe = exe.display().to_string();
    let name = crate::APP_NAME;
    let args = format!(
        "/c \"netsh advfirewall firewall delete rule name=all program=\"{exe}\" & netsh advfirewall firewall add rule name=\"{name}\" dir=in action=allow program=\"{exe}\" enable=yes profile=any remoteip=localsubnet\""
    );
    ("cmd.exe".into(), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> NetState {
        NetState {
            port: 47821,
            listening: true,
            discovery_ok: true,
            local_ips: vec![Ipv4Addr::new(192, 168, 1, 20)],
            peers_online: 1,
            seconds_running: 30,
            ..Default::default()
        }
    }

    #[test]
    fn block_rule_is_a_problem_with_fix() {
        let fw = parse_firewall_output("ALLOW=\nBLOCK=2\nNET=Private\nFWON=Domain;Private;Public\n");
        let checks = diagnose(&state(), Some(&fw));
        assert_eq!(checks[0].severity, Severity::Problem);
        assert_eq!(checks[0].fix, Some(Fix::AllowInFirewall));
    }

    #[test]
    fn public_network_without_rule_warns() {
        let fw = parse_firewall_output("ALLOW=Private\nBLOCK=0\nNET=Public\nFWON=Domain;Private;Public\n");
        let checks = diagnose(&state(), Some(&fw));
        assert!(checks.iter().any(|c| c.title.contains("Public") && c.severity == Severity::Warning));
    }

    #[test]
    fn allowed_everywhere_is_ok() {
        let fw = parse_firewall_output("ALLOW=Any\nBLOCK=0\nNET=Private\nFWON=Domain;Private;Public\n");
        let checks = diagnose(&state(), Some(&fw));
        assert!(checks.iter().all(|c| c.severity == Severity::Ok));
    }

    #[test]
    fn phone_without_wifi_says_connect_to_wifi() {
        let s = NetState { wifi_only: true, port: 47821, ..Default::default() };
        let checks = diagnose(&s, None);
        assert_eq!(checks.len(), 1);
        assert!(checks[0].title.contains("Wi-Fi"));
        assert_eq!(checks[0].fix, Some(Fix::OpenNetworkSettings));
    }

    #[test]
    fn port_in_use_suggests_change() {
        let mut s = state();
        s.listening = false;
        s.port_in_use = true;
        let checks = diagnose(&s, None);
        assert_eq!(checks[0].fix, Some(Fix::ChangePort));
    }
}
