//! 发现层配置（§3.4 `enabled` / `iface_allowlist`）。
//!
//! 上层配置层（beam-config / 桌面端设置）把用户选择透传到本模块，
//! 发现层只负责解释「是否启用」与「只在哪些网卡上广播 / 浏览」。

use std::net::IpAddr;

use mdns_sd::IfKind;

use crate::error::DiscoveryError;

/// 发现层配置（§3.4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryConfig {
    /// 是否启用 mDNS。`false` 时广播 / 浏览都不产生任何副作用。
    pub enabled: bool,
    /// 接口白名单（网卡名或 IP 字符串）。
    ///
    /// 空列表表示使用 `mdns-sd` 的默认接口集合；非空时先禁用全部接口，
    /// 再逐个启用白名单中的接口。
    pub iface_allowlist: Vec<String>,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            iface_allowlist: Vec::new(),
        }
    }
}

impl DiscoveryConfig {
    /// 把接口白名单解析成 `mdns-sd` 的接口选择器。
    ///
    /// - 能解析为 IP 的项按地址匹配；
    /// - 其余非空项按网卡名匹配（支持 Windows 的中文网卡名）；
    /// - 空白项视为配置错误（`E4004`），避免静默忽略用户的笔误。
    ///
    /// 不存在的网卡名由 `mdns-sd` 按其约定处理（不匹配任何接口），
    /// 这里不臆造「接口存在性」判断 —— 接口可能在本机热插拔。
    pub(crate) fn iface_kinds(&self) -> Result<Vec<IfKind>, DiscoveryError> {
        self.iface_allowlist
            .iter()
            .map(|raw| {
                let item = raw.trim();
                if item.is_empty() {
                    return Err(DiscoveryError::InvalidInfo {
                        reason: "接口白名单包含空项".to_string(),
                    });
                }
                Ok(match item.parse::<IpAddr>() {
                    Ok(ip) => IfKind::Addr(ip),
                    Err(_) => IfKind::Name(item.to_string()),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn default_config_enables_mdns_on_all_interfaces() {
        let cfg = DiscoveryConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.iface_allowlist.is_empty());
    }

    #[test]
    fn allowlist_parses_ips_and_interface_names() {
        let cfg = DiscoveryConfig {
            enabled: true,
            iface_allowlist: vec![
                "192.168.1.10".to_string(),
                "::1".to_string(),
                " 以太网 2 ".to_string(),
                "wlan0".to_string(),
            ],
        };
        let kinds = cfg.iface_kinds().expect("合法白名单应当能解析");
        assert_eq!(kinds.len(), 4);

        match &kinds[0] {
            IfKind::Addr(IpAddr::V4(ip)) => assert_eq!(*ip, Ipv4Addr::new(192, 168, 1, 10)),
            other => panic!("IPv4 字符串应解析为 IfKind::Addr，实际 {other:?}"),
        }
        match &kinds[1] {
            IfKind::Addr(IpAddr::V6(ip)) => assert_eq!(*ip, Ipv6Addr::LOCALHOST),
            other => panic!("IPv6 字符串应解析为 IfKind::Addr，实际 {other:?}"),
        }
        match &kinds[2] {
            IfKind::Name(name) => assert_eq!(name, "以太网 2", "网卡名应去掉首尾空白"),
            other => panic!("非 IP 项应解析为 IfKind::Name，实际 {other:?}"),
        }
        match &kinds[3] {
            IfKind::Name(name) => assert_eq!(name, "wlan0"),
            other => panic!("非 IP 项应解析为 IfKind::Name，实际 {other:?}"),
        }
    }

    #[test]
    fn blank_allowlist_entry_is_rejected() {
        let cfg = DiscoveryConfig {
            enabled: true,
            iface_allowlist: vec!["  ".to_string()],
        };
        let err = cfg.iface_kinds().expect_err("空项必须报配置错误");
        assert_eq!(err.code(), 4004);
    }
}
