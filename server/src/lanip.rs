// Определение IPv4 реальной локальной сети (Ethernet/Wi-Fi), а не VPN-туннеля.
// Порт server.py: опрос физических адаптеров через PowerShell, запасной
// вариант — UDP-подключение к 8.8.8.8.
use std::net::UdpSocket;
use std::os::windows::process::CommandExt;
use std::process::Command;

// не показывать консоль при вызове powershell (CREATE_NO_WINDOW)
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// описания/имена адаптеров, которые не являются реальной локальной сетью
const VIRTUAL_ADAPTER_HINTS: [&str; 22] = [
    "tap", "wan miniport", "loopback", "isatap", "teredo", "pseudo",
    "wireguard", "openvpn", "vpn", "tunnel", "virtual", "hyper-v",
    "vmware", "virtualbox", "bluetooth", "tailscale", "zerotier",
    "anyconnect", "pulse secure", "globalprotect", "forticlient", "zscaler",
];

/// IP, через который система выводит трафик по умолчанию (запасной вариант).
fn default_route_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    s.local_addr().ok().map(|a| a.ip().to_string())
}

fn is_private(ip: &str) -> bool {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    let mut o = [0u32; 4];
    for (i, p) in parts.iter().enumerate() {
        o[i] = match p.parse::<u32>() {
            Ok(v) if v <= 255 => v,
            _ => return false,
        };
    }
    match o[0] {
        10 => true,
        192 if o[1] == 168 => true,
        172 if (16..=31).contains(&o[1]) => true,
        // 127.x — loopback, 169.254.x — link-local: не берём
        _ => false,
    }
}

/// IPv4-адреса физических подключённых адаптеров (Ethernet/Wi-Fi).
fn physical_adapter_ips() -> Vec<String> {
    let ps = "Get-NetAdapter -Physical | Where-Object { $_.Status -eq 'Up' } | ForEach-Object { \
        $n = $_.Name; $d = $_.InterfaceDescription; \
        Get-NetIPAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue | \
        ForEach-Object { \"$n`t$d`t$($_.IPAddress)\" } }";
    let out = match Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut ips: Vec<String> = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 3 {
            continue;
        }
        let name = parts[0].to_lowercase();
        let desc = parts[1].to_lowercase();
        let ip = parts[2].trim();
        if VIRTUAL_ADAPTER_HINTS.iter().any(|h| name.contains(h) || desc.contains(h)) {
            continue;
        }
        if !is_private(ip) {
            continue;
        }
        if !ips.iter().any(|x| x == ip) {
            ips.push(ip.to_string());
        }
    }
    ips
}

/// IPv4 реальной локальной сети; None, если не удалось определить.
pub fn detect() -> Option<String> {
    let fallback = default_route_ip();
    let candidates = physical_adapter_ips();
    let result = match &fallback {
        Some(f) if candidates.iter().any(|c| c == f) => Some(f.clone()),
        _ => {
            if !candidates.is_empty() {
                Some(candidates[0].clone())
            } else {
                fallback
            }
        }
    };
    // отсечь loopback/link-local на всякий случай
    result.filter(|ip| is_private(ip))
}