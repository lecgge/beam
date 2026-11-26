//! mDNS 广播与浏览（§3.4）。
//!
//! §3.4 边界：只发现不连接；Android 侧可用 NsdManager 兜底（在 Kotlin 层）。

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::channel::mpsc;
use futures::stream::Stream;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::config::DiscoveryConfig;
use crate::error::DiscoveryError;
use crate::records::{host_from_txt, txt, DiscoveredHost, HostInfo, SERVICE_TYPE_FQDN};

/// 广播本机信息。
pub struct Advertiser {
    daemon: Option<ServiceDaemon>,
    fullname: String,
    enabled: bool,
}

impl std::fmt::Debug for Advertiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Advertiser")
            .field("fullname", &self.fullname)
            .finish()
    }
}

impl Advertiser {
    /// 按默认配置开始广播（§3.4 `Advertiser::start(info)`）。
    ///
    /// 等价于 [`Advertiser::start_with_config`] 传入 [`DiscoveryConfig::default`]。
    pub fn start(info: HostInfo) -> Result<Self, DiscoveryError> {
        Self::start_with_config(info, DiscoveryConfig::default())
    }

    /// 按配置开始广播。
    ///
    /// `cfg.enabled == false` 时不创建 `ServiceDaemon`、不注册服务，
    /// 直接返回一个未启用的实例（[`Advertiser::is_enabled`] 为 `false`）。
    pub fn start_with_config(info: HostInfo, cfg: DiscoveryConfig) -> Result<Self, DiscoveryError> {
        if !cfg.enabled {
            return Ok(Self {
                daemon: None,
                fullname: String::new(),
                enabled: false,
            });
        }
        if info.id.is_empty() || info.name.is_empty() {
            return Err(DiscoveryError::InvalidInfo {
                reason: "设备 id / 名称不能为空".to_string(),
            });
        }
        let daemon = ServiceDaemon::new().map_err(|e| DiscoveryError::DaemonStartFailed {
            reason: e.to_string(),
        })?;
        apply_interface_filter(&daemon, &cfg)?;

        let properties: HashMap<String, String> = info.to_txt().into_iter().collect();
        let service = ServiceInfo::new(
            SERVICE_TYPE_FQDN,
            &info.name,
            &format!("{}.local.", info.name),
            std::net::IpAddr::V4(info.address),
            info.port,
            properties,
        )
        .map_err(|e| DiscoveryError::RegisterFailed {
            reason: e.to_string(),
        })?;

        let fullname = service.get_fullname().to_string();
        daemon
            .register(service)
            .map_err(|e| DiscoveryError::RegisterFailed {
                reason: e.to_string(),
            })?;

        Ok(Self {
            daemon: Some(daemon),
            fullname,
            enabled: true,
        })
    }

    /// 是否真正启用了广播。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 本机服务的 mDNS 全名；未启用时为空字符串。
    pub fn fullname(&self) -> &str {
        &self.fullname
    }

    /// 停止广播（未启用时是空操作）。
    pub fn shutdown(&self) {
        if let Some(daemon) = &self.daemon {
            let _ = daemon.unregister(&self.fullname);
        }
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 发现事件（§3.4 `DiscoveryEvent`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryEvent {
    /// 发现一个主机。
    Found(DiscoveredHost),
    /// 主机消失。
    Lost {
        /// mDNS 全名。
        fullname: String,
    },
}

/// 浏览局域网主机（§3.4 `Browser::start()`）。
pub struct Browser {
    daemon: Option<ServiceDaemon>,
    receiver: mpsc::UnboundedReceiver<DiscoveryEvent>,
    enabled: bool,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser").finish()
    }
}

impl Browser {
    /// 按默认配置开始浏览。
    ///
    /// 等价于 [`Browser::start_with_config`] 传入 [`DiscoveryConfig::default`]。
    pub fn start() -> Result<Self, DiscoveryError> {
        Self::start_with_config(DiscoveryConfig::default())
    }

    /// 按配置开始浏览。
    ///
    /// `cfg.enabled == false` 时不创建 `ServiceDaemon`、不发起浏览；
    /// 返回的 [`Browser`] 是一个立即结束的空流（无错误、无副作用）。
    pub fn start_with_config(cfg: DiscoveryConfig) -> Result<Self, DiscoveryError> {
        if !cfg.enabled {
            // 发送端立刻丢弃 ⇒ 接收端第一次 poll 就返回 `Ready(None)`。
            let (tx, rx) = mpsc::unbounded();
            drop(tx);
            return Ok(Self {
                daemon: None,
                receiver: rx,
                enabled: false,
            });
        }
        let daemon = ServiceDaemon::new().map_err(|e| DiscoveryError::DaemonStartFailed {
            reason: e.to_string(),
        })?;
        apply_interface_filter(&daemon, &cfg)?;
        let raw = daemon
            .browse(SERVICE_TYPE_FQDN)
            .map_err(|e| DiscoveryError::BrowseFailed {
                reason: e.to_string(),
            })?;
        let (tx, rx) = mpsc::unbounded();
        let daemon_for_task = daemon.clone();
        std::thread::Builder::new()
            .name("beam-mdns".to_string())
            .spawn(move || {
                for event in raw {
                    let Some(ev) = convert_event(&event) else {
                        continue;
                    };
                    if tx.unbounded_send(ev).is_err() {
                        break;
                    }
                }
                drop(daemon_for_task);
            })
            .map_err(|e| DiscoveryError::BrowseFailed {
                reason: format!("启动浏览线程失败: {e}"),
            })?;

        Ok(Self {
            daemon: Some(daemon),
            receiver: rx,
            enabled: true,
        })
    }

    /// 是否真正启用了浏览。
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// 停止浏览（未启用时是空操作）。
    pub fn shutdown(&self) {
        if let Some(daemon) = &self.daemon {
            let _ = daemon.shutdown();
        }
    }
}

impl Stream for Browser {
    type Item = DiscoveryEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.receiver).poll_next(cx)
    }
}

/// 应用接口白名单：先禁用全部接口，再逐个启用白名单项。
///
/// `mdns-sd` 在接口名不存在时不会返回错误（只是匹配不到任何接口），
/// 因此这里只对命令发送失败与空项报错；接口热插拔由 daemon 自行处理。
fn apply_interface_filter(
    daemon: &ServiceDaemon,
    cfg: &DiscoveryConfig,
) -> Result<(), DiscoveryError> {
    if cfg.iface_allowlist.is_empty() {
        return Ok(());
    }
    let kinds = cfg.iface_kinds()?;
    daemon
        .disable_interface(IfKind::All)
        .map_err(|e| DiscoveryError::DaemonStartFailed {
            reason: format!("禁用默认 mDNS 接口失败: {e}"),
        })?;
    daemon
        .enable_interface(kinds)
        .map_err(|e| DiscoveryError::DaemonStartFailed {
            reason: format!("启用 mDNS 接口白名单失败: {e}"),
        })?;
    Ok(())
}

fn convert_event(event: &ServiceEvent) -> Option<DiscoveryEvent> {
    match event {
        ServiceEvent::ServiceResolved(info) => {
            let address = info.get_addresses_v4().into_iter().next()?;
            let port = info.get_port();
            let properties: Vec<(String, String)> = info
                .get_properties()
                .iter()
                .map(|p| {
                    (
                        p.key().to_string(),
                        p.val()
                            .map(|v| String::from_utf8_lossy(v).to_string())
                            .unwrap_or_default(),
                    )
                })
                .collect();
            let fullname = info.get_fullname().to_string();
            Some(DiscoveryEvent::Found(host_from_txt(
                &fullname,
                address,
                port,
                &properties,
            )))
        }
        ServiceEvent::ServiceRemoved(_, fullname) => Some(DiscoveryEvent::Lost {
            fullname: fullname.clone(),
        }),
        _ => None,
    }
}

/// 便于测试的纯函数：判断一组 TXT 字段是否完整。
pub fn is_complete_txt(properties: &[(String, String)]) -> bool {
    let has = |k: &str| properties.iter().any(|(key, _)| key == k);
    has(txt::ID) && has(txt::NAME) && has(txt::VERSION) && has(txt::FINGERPRINT)
}

/// 便于测试的纯函数：从地址与端口构造广播地址。
pub fn local_address(address: Ipv4Addr, port: u16) -> (Ipv4Addr, u16) {
    (address, port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    fn sample_info() -> HostInfo {
        HostInfo {
            platform: "windows".to_string(),
            id: "beam-host".to_string(),
            name: "beam-test".to_string(),
            version: "0.1.0".to_string(),
            fingerprint: "0123456789abcdef".to_string(),
            port: 4827,
            address: Ipv4Addr::LOCALHOST,
        }
    }

    #[test]
    fn default_config_is_enabled_without_iface_filter() {
        let cfg = DiscoveryConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.iface_allowlist.is_empty());
    }

    #[test]
    fn disabled_advertiser_is_a_noop() {
        let cfg = DiscoveryConfig {
            enabled: false,
            iface_allowlist: Vec::new(),
        };
        // 即使广播信息非法，禁用时也不应报错、不应创建 daemon。
        let mut info = sample_info();
        info.id.clear();
        let advertiser = Advertiser::start_with_config(info, cfg).expect("禁用时不应产生错误");
        assert!(!advertiser.is_enabled());
        assert_eq!(advertiser.fullname(), "");
        advertiser.shutdown();
    }

    #[test]
    fn disabled_browser_stream_ends_immediately() {
        let cfg = DiscoveryConfig {
            enabled: false,
            iface_allowlist: Vec::new(),
        };
        let mut browser = Browser::start_with_config(cfg).expect("禁用时不应产生错误");
        assert!(!browser.is_enabled());
        assert!(
            futures::executor::block_on(browser.next()).is_none(),
            "禁用时浏览流应立即正常结束"
        );
        browser.shutdown();
    }

    #[test]
    fn interface_allowlist_is_applied_to_the_daemon() {
        let cfg = DiscoveryConfig {
            enabled: true,
            iface_allowlist: vec!["127.0.0.1".to_string()],
        };
        // 部分沙箱环境无法创建 mDNS daemon；能创建时验证过滤命令可发送。
        if let Ok(daemon) = ServiceDaemon::new() {
            apply_interface_filter(&daemon, &cfg).expect("合法白名单应能应用");
            let _ = daemon.shutdown();
        }
    }

    #[test]
    fn advertiser_rejects_empty_id() {
        let info = HostInfo {
            platform: "windows".to_string(),
            id: String::new(),
            name: "n".into(),
            version: "v".into(),
            fingerprint: "01234567".into(),
            port: 4827,
            address: Ipv4Addr::LOCALHOST,
        };
        let err = Advertiser::start(info).expect_err("空 id 必须失败");
        assert_eq!(err.code(), 4004);
    }

    #[test]
    fn txt_completeness_check() {
        let props = vec![
            (txt::ID.to_string(), "a".to_string()),
            (txt::NAME.to_string(), "b".to_string()),
            (txt::VERSION.to_string(), "c".to_string()),
            (txt::FINGERPRINT.to_string(), "d".to_string()),
        ];
        assert!(is_complete_txt(&props));
        assert!(!is_complete_txt(&props[..2]));
    }

    #[test]
    fn browser_can_be_created_and_stopped() {
        // 组播在部分环境被阻断，这里只验证能启动并干净停止。
        if let Ok(browser) = Browser::start() {
            browser.shutdown();
        }
    }
}
