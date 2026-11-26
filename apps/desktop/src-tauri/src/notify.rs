//! §3.11 系统通知（CM-19）。
//!
//! 桌面端在后台轮询配对请求和会话事件。系统通知必须：
//! - 受 `notifications_enabled` 控制，关掉就静默；
//! - 同一配对请求 id 只发一次，避免轮询重复轰炸；
//! - 非用户主动断开才提示，并按会话节流；
//! - 发送失败、插件未就绪或无权限只 `tracing::warn!`，绝不 panic，也不打断主业务。

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_notification::{Notification, NotificationExt, PermissionState};

use crate::dto::{DisconnectedInfo, PairDirection, PairRequest};

/// 配对请求通知标题。
pub const PAIR_TITLE: &str = "Beam 配对请求";
/// 非主动断线通知标题。
pub const DISCONNECT_TITLE: &str = "Beam 串流已断开";
/// 用户主动断开（`disconnect` command）。不发系统通知。
pub const USER_DISCONNECT_REASON: &str = "by_user";
/// 同一会话的断线通知最短间隔。一轮失败可能连着报传输失败和关闭。
pub const DISCONNECT_THROTTLE: Duration = Duration::from_secs(30);

/// 一条准备好的系统通知。文案构造与真正发送分开，单测只测前者。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemNotice {
    pub title: String,
    pub body: String,
}

/// 要决定是否发送的事件。
#[derive(Debug, Clone)]
pub enum NoticeIntent {
    /// 新的待确认配对请求（`pair://request`）。
    Pair(PairRequest),
    /// 会话结束（`session://disconnected`）。
    Disconnected(DisconnectedInfo),
    /// 托盘或窗口触发的开播 / 停止。`started == true` 表示开播。
    Hosting { started: bool },
}

/// 去重与节流状态。配对请求按 id 永久去重；断线按会话节流。
#[derive(Debug, Default)]
pub struct NoticeGate {
    once: HashSet<String>,
    recent: HashMap<String, Instant>,
}

impl NoticeGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 进程内同一键只放行一次。
    fn admit_once(&mut self, key: &str) -> bool {
        self.once.insert(key.to_string())
    }

    /// `gap` 内同一键只放行一次。
    fn admit_throttled(&mut self, key: &str, now: Instant, gap: Duration) -> bool {
        if let Some(prev) = self.recent.get(key) {
            if now.saturating_duration_since(*prev) < gap {
                return false;
            }
        }
        self.recent.insert(key.to_string(), now);
        true
    }
}

/// 开关关闭、主动断开或去重命中时返回 `None`。
///
/// 开关关闭**不**占用去重名额：之后重新打开，同一条请求仍可以发。
pub fn plan(
    gate: &mut NoticeGate,
    enabled: bool,
    intent: &NoticeIntent,
    now: Instant,
) -> Option<SystemNotice> {
    if !enabled {
        return None;
    }
    match intent {
        NoticeIntent::Pair(request) => {
            let key = format!("pair:{}", request.id);
            if !gate.admit_once(&key) {
                return None;
            }
            Some(pair_copy(request))
        }
        NoticeIntent::Disconnected(info) => {
            let notice = disconnect_copy(info)?;
            let key = format!("session:{}", info.session_id);
            if !gate.admit_throttled(&key, now, DISCONNECT_THROTTLE) {
                return None;
            }
            Some(notice)
        }
        NoticeIntent::Hosting { started } => Some(hosting_copy(*started)),
    }
}

/// 配对请求文案。正文包含设备名、方向和短指纹。
pub fn pair_copy(request: &PairRequest) -> SystemNotice {
    let name = display_name(&request.name);
    let direction = match request.direction {
        PairDirection::Host => "新设备请求连接",
        PairDirection::Client => "确认信任主机",
    };
    let fingerprint = short_fingerprint(&request.fingerprint);
    SystemNotice {
        title: PAIR_TITLE.to_string(),
        body: format!("{name} · {direction} · 指纹 {fingerprint}"),
    }
}

/// 断线文案。`reason == "by_user"` 返回 `None`。
pub fn disconnect_copy(info: &DisconnectedInfo) -> Option<SystemNotice> {
    if info.reason == USER_DISCONNECT_REASON {
        return None;
    }
    let reason = match info.reason.as_str() {
        "transport_failed" => "网络传输失败".to_string(),
        "session_error" => match info.code.as_deref() {
            Some(code) if !code.is_empty() => format!("会话出错（{code}）"),
            _ => "会话出错".to_string(),
        },
        "closed" => "对端关闭了连接".to_string(),
        other => format!("原因：{other}"),
    };
    Some(SystemNotice {
        title: DISCONNECT_TITLE.to_string(),
        body: format!("{reason}。可稍后重新连接。"),
    })
}

/// 开播 / 停止的文案。托盘和窗口共用这一份，方便单测锁住文案。
pub fn hosting_copy(started: bool) -> SystemNotice {
    if started {
        SystemNotice {
            title: "Beam 已开播".to_string(),
            body: "主机正在等待客户端接入。".to_string(),
        }
    } else {
        SystemNotice {
            title: "Beam 已停止串流".to_string(),
            body: "主机已停止开播。".to_string(),
        }
    }
}

/// 把证书指纹收成通知里放得下的短形式。
pub fn short_fingerprint(fingerprint: &str) -> String {
    let trimmed = fingerprint.trim();
    if trimmed.is_empty() {
        return "未知".to_string();
    }
    // 桩数据和已经缩短的展示串（含省略号）原样保留。
    if trimmed.contains('…') || trimmed.contains("...") {
        return trimmed.to_string();
    }
    let hex: String = trimmed
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    if hex.len() <= 8 {
        return trimmed.to_string();
    }
    let prefix = &hex[..8];
    format!(
        "{}:{}:{}:{}…",
        &prefix[0..2],
        &prefix[2..4],
        &prefix[4..6],
        &prefix[6..8]
    )
}

fn display_name(name: &str) -> &str {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "未知设备"
    } else {
        trimmed
    }
}

fn shared_gate() -> &'static Mutex<NoticeGate> {
    static GATE: OnceLock<Mutex<NoticeGate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(NoticeGate::new()))
}

/// 按开关和去重决定是否发送，然后调用系统通知。
///
/// 失败路径只记日志。调用方在事件循环里直接用，不必处理结果。
pub fn dispatch<R: Runtime>(app: &AppHandle<R>, enabled: bool, intent: NoticeIntent) {
    let notice = {
        let mut gate = shared_gate().lock().unwrap_or_else(|err| err.into_inner());
        plan(&mut gate, enabled, &intent, Instant::now())
    };
    if let Some(notice) = notice {
        show_notice(app, &notice);
    }
}

/// 发送一条系统通知。插件未就绪、无权限或平台失败都降级为警告。
pub fn show_notice<R: Runtime>(app: &AppHandle<R>, notice: &SystemNotice) {
    let app = app.clone();
    let notice = notice.clone();
    let result = catch_unwind(AssertUnwindSafe(move || show_notice_inner(&app, &notice)));
    if result.is_err() {
        tracing::warn!("系统通知发送异常,已跳过");
    }
}

fn show_notice_inner<R: Runtime>(app: &AppHandle<R>, notice: &SystemNotice) {
    // `NotificationExt::notification()` 在插件没装时会 panic。先 try_state，
    // 确认插件在，再丢掉这次借用，避免和下面的 `state()` 叠在一起。
    let permitted = match app.try_state::<Notification<R>>() {
        Some(api) => match api.permission_state() {
            Ok(PermissionState::Granted) => true,
            Ok(state) => {
                tracing::warn!(state = ?state, "系统通知无权限,已跳过");
                false
            }
            Err(err) => {
                tracing::warn!(error = %err, "系统通知权限查询失败,已跳过");
                false
            }
        },
        None => {
            tracing::warn!(title = %notice.title, "系统通知插件未就绪,已跳过");
            false
        }
    };
    if !permitted {
        return;
    }
    let send = app
        .notification()
        .builder()
        .title(notice.title.clone())
        .body(notice.body.clone())
        .show();
    if let Err(err) = send {
        tracing::warn!(error = %err, title = %notice.title, "系统通知发送失败");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::PairDirection;

    fn pair(id: &str, direction: PairDirection, fingerprint: &str) -> PairRequest {
        PairRequest {
            id: id.to_string(),
            name: "客厅电视".to_string(),
            platform: "Android TV 12".to_string(),
            address: "192.168.1.20".to_string(),
            fingerprint: fingerprint.to_string(),
            requested_at_ms: 1,
            direction,
        }
    }

    fn disc(session_id: &str, reason: &str, code: Option<&str>) -> DisconnectedInfo {
        DisconnectedInfo {
            session_id: session_id.to_string(),
            reason: reason.to_string(),
            code: code.map(str::to_string),
        }
    }

    #[test]
    fn pair_request_is_deduped_by_id() {
        let mut gate = NoticeGate::new();
        let now = Instant::now();
        let request = pair(
            "pair-1",
            PairDirection::Host,
            "9f2a1c4ddeadbeef0011223344556677",
        );
        let first =
            plan(&mut gate, true, &NoticeIntent::Pair(request.clone()), now).expect("第一次应发送");
        assert_eq!(first.title, PAIR_TITLE);
        assert!(first.body.contains("客厅电视"));
        assert!(first.body.contains("新设备请求连接"));
        assert!(first.body.contains("9F:2A:1C:4D…"));

        let second = plan(&mut gate, true, &NoticeIntent::Pair(request), now);
        assert!(second.is_none(), "同一配对请求 id 不应再发");

        let other = plan(
            &mut gate,
            true,
            &NoticeIntent::Pair(pair("pair-2", PairDirection::Client, "9F:2A:1C:4D:…:C1")),
            now,
        )
        .expect("另一条请求应发送");
        assert!(other.body.contains("确认信任主机"));
        assert!(other.body.contains("9F:2A:1C:4D:…:C1"));
    }

    #[test]
    fn disabled_switch_blocks_without_consuming_the_id() {
        let mut gate = NoticeGate::new();
        let now = Instant::now();
        let request = pair("pair-9", PairDirection::Host, "AABBCCDD");
        assert!(plan(&mut gate, false, &NoticeIntent::Pair(request.clone()), now).is_none());
        assert!(plan(
            &mut gate,
            false,
            &NoticeIntent::Disconnected(disc("s", "closed", None)),
            now,
        )
        .is_none());
        assert!(plan(
            &mut gate,
            false,
            &NoticeIntent::Hosting { started: true },
            now
        )
        .is_none());

        let sent =
            plan(&mut gate, true, &NoticeIntent::Pair(request), now).expect("重新打开后应补发");
        assert!(sent.body.contains("新设备请求连接"));
        assert!(sent.body.contains("AABBCCDD"));
    }

    #[test]
    fn disconnect_copy_depends_on_reason_and_user_disconnect_is_silent() {
        let mut gate = NoticeGate::new();
        let now = Instant::now();

        assert!(disconnect_copy(&disc("s", "by_user", None)).is_none());
        assert!(plan(
            &mut gate,
            true,
            &NoticeIntent::Disconnected(disc("s", "by_user", None)),
            now,
        )
        .is_none());

        let transport = plan(
            &mut gate,
            true,
            &NoticeIntent::Disconnected(disc("s-transport", "transport_failed", None)),
            now,
        )
        .expect("传输失败应通知");
        assert_eq!(transport.title, DISCONNECT_TITLE);
        assert!(transport.body.contains("网络传输失败"));

        let errored = disconnect_copy(&disc("s-error", "session_error", Some("E9003")))
            .expect("会话出错应有文案");
        assert!(errored.body.contains("会话出错（E9003）"));

        let closed = disconnect_copy(&disc("s-closed", "closed", None)).expect("关闭应有文案");
        assert!(closed.body.contains("对端关闭了连接"));

        let custom =
            disconnect_copy(&disc("s-other", "ice_failed", None)).expect("未知原因应带原文");
        assert!(custom.body.contains("原因：ice_failed"));

        // 主动断开没有占用节流名额，随后的真实断开仍然发送。
        let after_user = plan(
            &mut gate,
            true,
            &NoticeIntent::Disconnected(disc("s", "closed", None)),
            now,
        )
        .expect("主动断开之后的真实断开应通知");
        assert!(after_user.body.contains("对端关闭了连接"));

        let burst = plan(
            &mut gate,
            true,
            &NoticeIntent::Disconnected(disc("s", "transport_failed", None)),
            now + Duration::from_secs(1),
        );
        assert!(burst.is_none(), "同一会话在节流窗口内不重复通知");
    }

    #[test]
    fn hosting_copy_is_stable() {
        let mut gate = NoticeGate::new();
        let now = Instant::now();
        let started = plan(
            &mut gate,
            true,
            &NoticeIntent::Hosting { started: true },
            now,
        )
        .expect("开播应有文案");
        assert_eq!(started.title, "Beam 已开播");
        assert!(started.body.contains("等待客户端接入"));

        let stopped = hosting_copy(false);
        assert_eq!(stopped.title, "Beam 已停止串流");
        assert!(stopped.body.contains("停止开播"));

        // 开播 / 停止是用户动作，每次都发，不去重。
        assert!(plan(
            &mut gate,
            true,
            &NoticeIntent::Hosting { started: true },
            now
        )
        .is_some());
    }

    #[test]
    fn settings_missing_notifications_flag_defaults_true() {
        let raw = r#"{
            "resolution":"1080p",
            "fps":60,
            "bitrateMbps":20,
            "hdr":false,
            "matchClientResolution":true,
            "encoder":"auto",
            "codec":"hevc",
            "preset":"low_latency_p1",
            "captureBackend":"auto",
            "slices":1,
            "sfe":false,
            "fecRatio":0.2,
            "port":47990,
            "allowTailscale":false,
            "discoveryEnabled":true,
            "bitrateMinMbps":5,
            "bitrateMaxMbps":50,
            "audioMode":"host+stream",
            "audioBitrateKbps":128,
            "language":"zh-CN",
            "theme":"dark",
            "showStatsOverlay":true,
            "minimizeToTray":true,
            "launchOnStartup":false,
            "shareInput":false
        }"#;
        let settings: crate::dto::Settings =
            serde_json::from_str(raw).expect("旧设置 JSON 应能解析");
        assert!(settings.notifications_enabled);
    }
}
