//! uniffi 导出面（§3.12）。
//!
//! 本模块**只在 `uniffi` feature 打开时编译**（`cargo check -p beam-ffi` 默认不编译），
//! 对外提供 Kotlin 侧可见的类型与方法：
//!
//! | Kotlin 生成物 | Rust 类型 | 说明 |
//! |---|---|---|
//! | `class BeamClient` | [`BeamClient`] | §3.12 点名的五个方法 |
//! | `interface FrameSink` | [`FrameSink`] | 帧 / 事件回调（callback interface） |
//! | `interface DiscoveryListener` | [`DiscoveryListener`] | 发现回调（callback interface） |
//! | `data class Peer` | [`Peer`] | 主机信息 |
//! | `data class StreamCfg` | [`StreamCfg`] | 串流配置 |
//! | `data class BeamClientConfig` | [`BeamClientConfig`] | 客户端配置 |
//! | `data class DiscoveredHost` | [`DiscoveredHost`] | 发现结果 |
//! | `data class SessionStats` | [`SessionStats`] | 统计上报 |
//! | `data class ReconnectingInfo` | [`ReconnectingInfo`] | 重连信息（§4.1） |
//! | `data class SessionSummary` | [`SessionSummary`] | 会话汇总（§3.9） |
//! | `sealed class SessionEvent` | [`SessionEvent`] | 控制面事件 |
//! | `enum SessionState` | [`SessionState`] | 会话状态（§3.9） |
//! | `sealed class InputEvent` | [`InputEvent`] | 输入事件（`Session.sendInput` 载荷） |
//! | `class Session` | [`Session`] | 会话句柄 |
//!
//! `Session` 在 `state` / `stop` 之外还导出 `send_input` / `request_idr` / `update`：
//! 输入事件经 FFI 输入队列进入会话，在 `pump` 时由
//! `Transport::send_input` 真正发往主机（§3.8 / §5 输入单向流）。
//!
//! ## 与 Rust 内部类型的映射
//!
//! 内部类型（`beam_proto::StreamConfig`、`beam_session::SessionEvent` 等）不属于本 crate，
//! 无法直接 `#[derive(uniffi::…)]`（孤儿规则），因此这里定义**镜像类型**并在导出方法里转换：
//!
//! | 导出面类型 | 内部类型 | 转换 |
//! |---|---|---|
//! | [`BeamClientConfig`] | [`crate::client::ClientConfig`] | [`BeamClientConfig::to_core`] |
//! | [`Peer`] | [`crate::client::PeerInfo`] | [`Peer::to_core`] / [`Peer::from_core`] |
//! | [`StreamCfg`] | `beam_proto::StreamConfig` | [`StreamCfg::to_core`] / [`StreamCfg::from_core`] |
//! | [`DiscoveredHost`] | `beam_discovery::DiscoveredHost` | [`DiscoveredHost::from_core`] |
//! | [`ReconnectingInfo`] | `beam_session::ReconnectingInfo` | [`ReconnectingInfo::from_core`] |
//! | [`SessionSummary`] | `beam_session::SessionSummary` | [`SessionSummary::from_core`] |
//! | [`SessionEvent`] | `beam_session::SessionEvent` | [`SessionEvent::from_core`] |
//! | [`SessionState`] | `beam_session::SessionState` | [`SessionState::from_core`] |
//!
//! ## 已知缺口（本批未实现，勿当成已完成）
//!
//! 1. **热路径 JNI DirectByteBuffer 未实现**：帧数据经 uniffi 的 `Vec<u8>` 传递，
//!    每帧一次拷贝（[`FrameSink::on_frame`]）。设计见 crate 级文档「热路径」一节。
//! 2. **身份材料由上层落盘**：[`BeamClientConfig`] 可传入成对的 PEM，
//!    [`BeamClient::identity_pem`] 导出当前身份供 Android KeyStore 加密保存。
//!    信任库可预载，也可在运行期 [`BeamClient::add_trusted_fingerprint`] 写入。
//! 3. **帧数据是编码码流**：解码在 Kotlin 侧做（§3.12「不负责：解码 / 渲染」），
//!    `on_frame` 的 `data` 是 H.264 / HEVC / AV1 码流，`key` 是 IDR 标记。

use std::sync::Arc;

use beam_discovery::DiscoveredHost as CoreDiscoveredHost;
use beam_proto::{
    ButtonAction, CodecKind, InputEvent as CoreInputEvent, KeyAction,
    MouseButton as CoreMouseButton, StatsReport, StreamConfig as CoreStreamConfig,
};
use beam_session::{
    ReconnectingInfo as CoreReconnectingInfo, SessionEvent as CoreSessionEvent,
    SessionState as CoreSessionState, SessionSummary as CoreSessionSummary,
};

use crate::client::{
    BeamClient as CoreClient, ClientConfig as CoreClientConfig,
    DiscoveryListener as CoreDiscoveryListener, FfiSession as CoreFfiSession,
    FrameSink as CoreFrameSink, PeerInfo as CorePeerInfo,
};
use crate::error::{message as error_text, FfiError as CoreFfiError};

/// uniffi 契约版本号（与根清单里的 `uniffi = "0.29"` 对应）。
///
/// 由 `build.rs` 注入，Android 构建脚本可用它校验「生成的 Kotlin 绑定」
/// 与「`libbeam_ffi.so`」来自同一份契约。
pub const UNIFFI_CONTRACT_VERSION: &str = env!("BEAM_FFI_UNIFFI_CONTRACT_VERSION");

/// 导出面错误（Kotlin 侧表现为异常）。
///
/// 与 Rust 内部的 [`crate::error::FfiError`] 一一对应，保留 `E14xxx` 错误码语义（§6）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum BeamError {
    /// `E14001`：配对载荷非法。
    #[error("E14001: 配对二维码内容无效: {reason}")]
    InvalidPayload {
        /// 原因，仅用于日志。
        reason: String,
    },

    /// `E14002`：PIN 配对失败。
    #[error("E14002: PIN 码校验失败")]
    PinFailed,

    /// `E14003`：连接失败。
    #[error("E14003: 连接主机失败: {reason}")]
    ConnectFailed {
        /// 原因，仅用于日志。
        reason: String,
    },

    /// `E14004`：发现服务不可用。
    #[error("E14004: 无法发现局域网主机")]
    DiscoveryFailed,

    /// `E14005`：功能未启用或参数不受支持。
    #[error("E14005: 当前平台不支持该功能")]
    Unsupported,

    /// `E14006`：会话控制失败（会话已关闭 / 控制通道不可用）。
    #[error("E14006: 会话控制失败: {reason}")]
    ControlFailed {
        /// 原因，仅用于日志。
        reason: String,
    },
}

impl From<CoreFfiError> for BeamError {
    fn from(err: CoreFfiError) -> Self {
        match err {
            CoreFfiError::InvalidPayload { reason } => Self::InvalidPayload { reason },
            CoreFfiError::PinFailed => Self::PinFailed,
            CoreFfiError::ConnectFailed { reason } => Self::ConnectFailed { reason },
            CoreFfiError::DiscoveryFailed => Self::DiscoveryFailed,
            CoreFfiError::Unsupported => Self::Unsupported,
        }
    }
}

/// 客户端配置（§3.12 `BeamClient::new(config)`）。
///
/// 字段与 Android `core-net` 的 `BeamClientConfig` 对齐（见
/// `android/core-net/README.md` §4「uniffi 导出面约定」）。
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BeamClientConfig {
    /// 客户端显示名（对应内部配置的 `device_name`）。
    pub client_name: String,
    /// 日志级别（空串或 `off` 表示不启用日志）。
    pub log_level: String,
    /// FEC 冗余比例（0.0–1.0）。
    ///
    /// 内部 [`crate::client::ClientConfig`] 暂无该字段，当前不参与会话配置。
    pub fec_ratio: f32,
    /// 抖动缓冲帧数。
    ///
    /// 内部 [`crate::client::ClientConfig`] 暂无该字段，当前不参与会话配置。
    pub jitter_frames: i32,
    /// 连接超时（毫秒）。
    ///
    /// 内部 [`crate::client::ClientConfig`] 暂无该字段，当前不参与会话配置。
    pub connect_timeout_ms: i32,
    /// 重连超时（毫秒）；大于 0 表示启用自动重连。
    ///
    /// 内部 [`crate::client::ClientConfig`] 只有 `auto_reconnect` 开关，
    /// 这里用「超时是否配置」推导该开关。
    pub reconnect_timeout_ms: i32,
    /// 已持久化的证书 PEM。空串表示没有；必须与 [`Self::identity_key_pem`] 成对。
    pub identity_cert_pem: String,
    /// 已持久化的 PKCS#8 私钥 PEM。空串表示没有。
    pub identity_key_pem: String,
    /// 启动时预载入信任库的指纹。空白项由内部配置跳过。
    pub trusted_fingerprints: Vec<String>,
}

impl BeamClientConfig {
    /// 转成内部客户端配置。
    pub fn to_core(&self) -> CoreClientConfig {
        CoreClientConfig {
            device_name: self.client_name.clone(),
            platform: "android".to_string(),
            auto_reconnect: self.reconnect_timeout_ms > 0,
            enable_logging: !self.log_level.is_empty() && self.log_level != "off",
            identity_cert_pem: blank_to_option(&self.identity_cert_pem),
            identity_key_pem: blank_to_option(&self.identity_key_pem),
            trusted_fingerprints: self.trusted_fingerprints.clone(),
        }
    }
}

/// 空白（含纯空白）视为未提供。
fn blank_to_option(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 当前身份的 PEM，供上层加密保存。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IdentityPem {
    /// 证书 PEM。
    pub cert_pem: String,
    /// PKCS#8 私钥 PEM。
    pub key_pem: String,
}

/// 主机信息（§3.12 `peer`）。
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Peer {
    /// 设备 id。
    ///
    /// 内部 [`crate::client::PeerInfo`] 没有设备 id 字段，当前恒为空串。
    pub id: String,
    /// 设备名。
    ///
    /// 内部 [`crate::client::PeerInfo`] 没有设备名字段，当前恒为空串。
    pub name: String,
    /// 主机地址，格式 `host:port`。
    pub address: String,
    /// 主机证书指纹（十六进制）。
    pub fingerprint: String,
    /// 平台标识。
    ///
    /// 内部 [`crate::client::PeerInfo`] 没有平台字段，当前恒为空串。
    pub platform: String,
    /// 是否已在信任库中。
    ///
    /// Rust 侧的 `pair_pin` 目前不查信任库，导出面恒为 `false`。
    pub trusted: bool,
}

impl Peer {
    /// 由内部主机信息构造（地址拼成 `host:port`）。
    pub fn from_core(peer: &CorePeerInfo) -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            address: format!("{}:{}", peer.host, peer.port),
            fingerprint: peer.fingerprint.clone(),
            platform: String::new(),
            trusted: false,
        }
    }

    /// 转成内部主机信息；地址格式非法时返回 [`BeamError::InvalidPayload`]。
    pub fn to_core(&self) -> Result<CorePeerInfo, BeamError> {
        let (host, port) =
            split_address(&self.address).ok_or_else(|| BeamError::InvalidPayload {
                reason: format!("地址格式非法: {}", self.address),
            })?;
        Ok(CorePeerInfo {
            host,
            port,
            fingerprint: self.fingerprint.clone(),
        })
    }
}

/// 串流配置（§3.12 `cfg`）。
///
/// 数值类型刻意用**有符号**整数与 `f32`：Kotlin 侧对应 `Int` / `Float`，
/// 与 Android `core-net` 的 `StreamCfg` 模型逐字段同型（反射装配按参数名 + 类型匹配）。
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct StreamCfg {
    /// 画面宽（像素）。
    pub width: i32,
    /// 画面高（像素）。
    pub height: i32,
    /// 目标帧率。
    pub fps: i32,
    /// 编解码器名：`h264` / `hevc` / `av1`（大小写不敏感）。
    pub codec: String,
    /// 目标码率（kbit/s）。
    pub bitrate_kbps: i32,
    /// FEC 冗余比例（0.0–1.0）。
    ///
    /// `beam_proto::StreamConfig` 暂无该字段，转成内部配置时被丢弃。
    pub fec_ratio: f32,
    /// 是否启用音频。
    pub audio_enabled: bool,
}

impl StreamCfg {
    /// 转成内部串流配置；编解码器名不认识或分辨率越界时返回错误。
    pub fn to_core(&self) -> Result<CoreStreamConfig, BeamError> {
        let width = u16::try_from(self.width)
            .ok()
            .filter(|w| *w > 0)
            .ok_or_else(|| BeamError::InvalidPayload {
                reason: format!("画面宽非法: {}", self.width),
            })?;
        let height = u16::try_from(self.height)
            .ok()
            .filter(|h| *h > 0)
            .ok_or_else(|| BeamError::InvalidPayload {
                reason: format!("画面高非法: {}", self.height),
            })?;
        let fps = u32::try_from(self.fps)
            .ok()
            .filter(|f| *f > 0)
            .ok_or_else(|| BeamError::InvalidPayload {
                reason: format!("帧率非法: {}", self.fps),
            })?;
        Ok(CoreStreamConfig {
            width,
            height,
            fps,
            bitrate_bps: self.bitrate_kbps.max(0) as u32 * 1000,
            codec: parse_codec(&self.codec)?,
            audio_enabled: self.audio_enabled,
            features: 0,
        })
    }

    /// 由内部串流配置构造。
    pub fn from_core(cfg: &CoreStreamConfig) -> Self {
        Self {
            width: cfg.width as i32,
            height: cfg.height as i32,
            fps: cfg.fps as i32,
            codec: cfg.codec.as_str().to_string(),
            bitrate_kbps: (cfg.bitrate_bps / 1000) as i32,
            fec_ratio: 0.0,
            audio_enabled: cfg.audio_enabled,
        }
    }
}

/// 发现到的主机（[`DiscoveryListener::on_host`] 的载荷）。
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DiscoveredHost {
    /// 设备 id。
    pub id: String,
    /// 设备名。
    pub name: String,
    /// 版本串。
    pub version: String,
    /// 指纹前 8 位。
    pub fingerprint: String,
    /// 服务端口。
    pub port: u16,
    /// 地址。
    pub address: String,
    /// mDNS 全名。
    pub fullname: String,
    /// 对端平台（§3.4 mDNS TXT 的 `plat` 字段）。
    ///
    /// 对端没广播这个字段时为「未知平台」，不是空串。
    pub platform: String,
}

impl DiscoveredHost {
    /// 由内部发现记录构造。
    pub fn from_core(host: &CoreDiscoveredHost) -> Self {
        Self {
            id: host.id.clone(),
            name: host.name.clone(),
            version: host.version.clone(),
            fingerprint: host.fingerprint.clone(),
            port: host.port,
            address: host.address.to_string(),
            fullname: host.fullname.clone(),
            platform: host.platform.clone(),
        }
    }
}

/// 会话状态（§3.9 状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionState {
    /// 空闲（初始态）。
    Idle,
    /// 正在发现主机。
    Discovering,
    /// 正在配对。
    Pairing,
    /// 正在连接。
    Connecting,
    /// 正在协商能力。
    Negotiating,
    /// 正在串流。
    Streaming,
    /// 断线重连中。
    Reconnecting,
    /// 已关闭（终态）。
    Closed,
    /// 错误（可转入 `Closed`）。
    Error,
}

impl SessionState {
    /// 由内部会话状态构造。
    pub fn from_core(state: CoreSessionState) -> Self {
        match state {
            CoreSessionState::Idle => Self::Idle,
            CoreSessionState::Discovering => Self::Discovering,
            CoreSessionState::Pairing => Self::Pairing,
            CoreSessionState::Connecting => Self::Connecting,
            CoreSessionState::Negotiating => Self::Negotiating,
            CoreSessionState::Streaming => Self::Streaming,
            CoreSessionState::Reconnecting => Self::Reconnecting,
            CoreSessionState::Closed => Self::Closed,
            CoreSessionState::Error => Self::Error,
        }
    }
}

/// 统计上报（§3.11 `session://stats`）。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SessionStats {
    /// 会话号。
    pub session_id: u64,
    /// 实际接收帧率。
    pub fps: u32,
    /// 实测接收码率（bit/s）。
    pub bitrate_bps: u32,
    /// 丢包率（百万分比）。
    pub loss_ppm: u32,
    /// 往返时延（微秒）。
    pub rtt_us: u32,
    /// 解码耗时（微秒）。
    pub decode_us: u32,
    /// 上屏等待（微秒）。
    pub render_us: u32,
    /// 端到端延迟（微秒）。
    pub e2e_us: u32,
    /// 累计掉帧数。
    pub dropped_frames: u32,
}

impl SessionStats {
    /// 由内部统计上报构造。
    pub fn from_core(stats: &StatsReport) -> Self {
        Self {
            session_id: stats.session_id,
            fps: stats.fps,
            bitrate_bps: stats.bitrate_bps,
            loss_ppm: stats.loss_ppm,
            rtt_us: stats.rtt_us,
            decode_us: stats.decode_us,
            render_us: stats.render_us,
            e2e_us: stats.e2e_us,
            dropped_frames: stats.dropped_frames,
        }
    }
}

/// 重连信息（§4.1「3 s 无帧 → Reconnecting」）。
///
/// 不在重连态时 [`Session::reconnecting`] 返回 `None`；
/// 在重连态时它给出「已经重连了多久」与「是否保留最后一帧」。
///
/// 之所以做成**查询式方法**而不是新增 `SessionEvent` 变体：
/// `SessionEvent` 是**穷尽匹配**（`beam-session` / `beam-ffi` /
/// 桌面端 `service_crates.rs` 各有一处），加变体会同时打破三处。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ReconnectingInfo {
    /// 已经重连了多久（毫秒）。
    pub elapsed_ms: u64,
    /// 是否保留最后一帧画面。
    ///
    /// 恒为 `true`：会话层在重连期间从不要求清屏（§4.1）。
    pub keep_last_frame: bool,
}

impl ReconnectingInfo {
    /// 由内部重连信息构造。
    pub fn from_core(info: &CoreReconnectingInfo) -> Self {
        Self {
            elapsed_ms: info.elapsed_ms,
            keep_last_frame: info.keep_last_frame,
        }
    }
}

/// 会话汇总（§3.9「统计汇总」）。
///
/// 会话结束后依然可以查询：计数器由运行体持有，随句柄一起活到句柄被丢弃。
///
/// 同样做成**查询式方法**（[`Session::summary`]）而不是事件，
/// 理由与 [`ReconnectingInfo`] 相同。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SessionSummary {
    /// 会话号（§5 `Resume{session_id}` 复用同一个值）。
    pub session_id: u64,
    /// 会话时长（毫秒）。
    pub duration_ms: u64,
    /// 已发送（主机）/ 已接收（客户端）的画面帧数。
    pub frames: u64,
    /// 累计丢帧数（§3.2 **E2004**）。
    pub dropped_frames: u64,
    /// 重连次数（进入 `Reconnecting` 的次数）。
    pub reconnects: u32,
    /// 最近一次上报的往返时延（微秒）。
    pub rtt_us: u32,
    /// 最近一次上报的丢包率（百万分比，`0..=1_000_000`）。
    pub loss_ppm: u32,
    /// 最近一次上报的实际帧率。
    pub fps: u32,
    /// 最近一次上报的实际码率（bit/s）。
    pub bitrate_bps: u32,
    /// 会话当前（或结束时的）状态。
    pub state: SessionState,
}

impl SessionSummary {
    /// 由内部会话汇总构造。
    pub fn from_core(summary: &CoreSessionSummary) -> Self {
        Self {
            session_id: summary.session_id,
            duration_ms: summary.duration_ms,
            frames: summary.frames,
            dropped_frames: summary.dropped_frames,
            reconnects: summary.reconnects,
            rtt_us: summary.rtt_us,
            loss_ppm: summary.loss_ppm,
            fps: summary.fps,
            bitrate_bps: summary.bitrate_bps,
            state: SessionState::from_core(summary.state),
        }
    }
}

/// 会话事件（§6 错误传播 / §3.11 事件流）。
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum SessionEvent {
    /// 状态变化。
    StateChanged {
        /// 新状态。
        state: SessionState,
    },
    /// 配对完成。
    Paired {
        /// 对端指纹（十六进制）。
        fingerprint: String,
    },
    /// 能力协商完成。
    Negotiated {
        /// 最终串流配置。
        config: StreamCfg,
    },
    /// 统计上报。
    Stats {
        /// 统计快照。
        stats: SessionStats,
    },
    /// 出错（§6：UI 只根据 code 显示文案）。
    Error {
        /// 错误码（`E` 前缀，如 `E9002`）。
        code: String,
        /// 人类可读文案。
        message: String,
        /// 是否值得重试。
        retryable: bool,
    },
    /// 会话结束。
    Closed,
    /// 丢帧（§3.2 **E2004**）。
    ///
    /// **不是**会话错误：它既不改变会话状态，也不代表会话结束——
    /// 上层只把它当成一条统计 / 提示（§3.11）。
    FramesDropped {
        /// 本次丢弃的帧数。
        count: u32,
        /// 原因码（§3.2 **E2004** = `2004`）。
        code: u16,
    },
}

impl SessionEvent {
    /// 由内部会话事件构造。
    pub fn from_core(event: CoreSessionEvent) -> Self {
        match event {
            CoreSessionEvent::StateChanged { state } => Self::StateChanged {
                state: SessionState::from_core(state),
            },
            CoreSessionEvent::Paired { fingerprint } => Self::Paired { fingerprint },
            CoreSessionEvent::Negotiated { config } => Self::Negotiated {
                config: StreamCfg::from_core(&config),
            },
            CoreSessionEvent::Stats(stats) => Self::Stats {
                stats: SessionStats::from_core(&stats),
            },
            CoreSessionEvent::Error { code, retryable } => Self::Error {
                code: format!("E{code}"),
                message: error_text(code).to_string(),
                retryable,
            },
            CoreSessionEvent::Closed => Self::Closed,
            CoreSessionEvent::FramesDropped { count, code } => Self::FramesDropped { count, code },
        }
    }
}

/// 输入事件（§3.8；Kotlin `Session.sendInput` 的载荷）。
///
/// ## 形状契约
///
/// 变体名与字段和 Android `:core-net` 的 `InputEvent.kt` /
/// `NativeBeamBridge.buildInputEvent` 一一对应（uniffi 生成 Kotlin 的
/// `sealed class InputEvent` 与嵌套 data class）。`timestampUs` 等 Kotlin
/// 模型字段在这里保留同名（snake_case 字段生成 camelCase accessor），
/// 由 [`InputEvent::to_core_events`] 转成 `beam_proto::InputEvent`。
///
/// 协议层没有时间戳、触点 id、压力与重复标志，转换时按注释忽略。
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum InputEvent {
    /// 键盘按键。
    Key {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 可读的 HID 用法名（`KeyA` / `ArrowUp` / `Enter` …）。
        ///
        /// 取值见 `android/core-input/.../AndroidKeys.kt`；转换时映射成
        /// USB HID 用法 ID，映射不上的按决策 S6 丢弃。
        code: String,
        /// 是否按下（`true` = `KeyAction::Down`）。
        pressed: bool,
        /// 是否是自动重复；协议层没有该标志，转换时忽略。
        repeat: bool,
    },
    /// 指针移动。
    ///
    /// 协议层 `MouseMove{x,y}` 是**归一化绝对坐标**（`0..=65535`）；
    /// Kotlin 模型的 `dx` / `dy` 与 [`InputEvent::Touch`] 的归一化坐标同口径。
    MouseMove {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 归一化横坐标（0.0–1.0）。
        dx: f32,
        /// 归一化纵坐标（0.0–1.0）。
        dy: f32,
    },
    /// 鼠标按键。
    MouseButton {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 按键编号：Android `MotionEvent.BUTTON_*`
        /// （1 主键 / 2 右键 / 4 中键 / 8 侧键 1 / 16 侧键 2）。
        button: i32,
        /// 是否按下（`true` = `ButtonAction::Press`）。
        pressed: bool,
    },
    /// 滚轮。
    MouseWheel {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 水平滚动量（刻度，1.0 = 一格）；协议侧用 Q16.16。
        delta_x: f32,
        /// 垂直滚动量（刻度，1.0 = 一格）；协议侧用 Q16.16。
        delta_y: f32,
    },
    /// 触摸（Android 端的主输入通道）。
    ///
    /// 协议层没有 Touch 变体：`DOWN` 映射成「移动到归一化坐标 + 左键按下」，
    /// `MOVE` 映射成移动，`UP` / `CANCEL` 释放左键（抬手前先移动到位）。
    /// 多指触控的 `pointer_id` 在协议层没有表达，转换时忽略。
    Touch {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 触点 id；协议层没有该字段，转换时忽略。
        pointer_id: i32,
        /// 触控动作名：`DOWN` / `MOVE` / `UP` / `CANCEL`。
        action: String,
        /// 相对视图的 X（像素）；协议层用归一化坐标，转换时忽略。
        x: f32,
        /// 相对视图的 Y（像素）；协议层用归一化坐标，转换时忽略。
        y: f32,
        /// 归一化横坐标（0.0–1.0）。
        normalized_x: f32,
        /// 归一化纵坐标（0.0–1.0）。
        normalized_y: f32,
        /// 压力（0.0–1.0）；协议层没有该字段，转换时忽略。
        pressure: f32,
    },
    /// 手柄按键。
    GamepadButton {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 按键名（`A` / `B` / `X` / `Y` / `DPAD_UP` … / `START` / `BACK`）。
        button: String,
        /// 是否按下（`true` = `ButtonAction::Press`）。
        pressed: bool,
    },
    /// 手柄摇杆 / 扳机。
    GamepadAxis {
        /// 事件时间戳（单调时钟微秒）；协议层没有该字段，转换时忽略。
        timestamp_us: i64,
        /// 轴名（`LEFT_X` / `LEFT_Y` / `RIGHT_X` / `RIGHT_Y` /
        /// `TRIGGER_LEFT` / `TRIGGER_RIGHT`）。
        axis: String,
        /// 轴值（-1.0–1.0，向上/向右为正）；协议侧用 Q15。
        value: f32,
    },
}

impl InputEvent {
    /// 转成协议层事件（`beam_proto::InputEvent`）。
    ///
    /// 一个 Kotlin 事件可能展开成多条协议事件（触摸 `DOWN` / `UP`）。
    /// **不会 panic**：无法映射的键码 / 动作按决策 S6 丢弃并返回空列表。
    pub fn to_core_events(&self) -> Vec<CoreInputEvent> {
        match self {
            Self::Key { code, pressed, .. } => {
                let Some(hid) = hid_usage(code) else {
                    // 决策 S6：Android 的浏览器/系统键在 HID Keyboard page 没有
                    // usage，不扩协议、不 panic，真实地丢弃这一个键。
                    tracing::debug!(key = code.as_str(), "按键没有对应的 HID 用法,丢弃");
                    return Vec::new();
                };
                vec![CoreInputEvent::Key {
                    code: hid,
                    action: key_action(*pressed),
                }]
            }
            Self::MouseMove { dx, dy, .. } => vec![CoreInputEvent::MouseMove {
                x: normalized_to_q16(*dx),
                y: normalized_to_q16(*dy),
            }],
            Self::MouseButton {
                button, pressed, ..
            } => {
                let Some(button) = mouse_button(*button) else {
                    tracing::debug!(button, "未知的鼠标按键编号,丢弃");
                    return Vec::new();
                };
                vec![CoreInputEvent::MouseButton {
                    button,
                    action: button_action(*pressed),
                }]
            }
            Self::MouseWheel {
                delta_x, delta_y, ..
            } => {
                let dx = notches_to_q16(*delta_x);
                let dy = notches_to_q16(*delta_y);
                if dx == 0 && dy == 0 {
                    Vec::new()
                } else {
                    vec![CoreInputEvent::Scroll { dx, dy }]
                }
            }
            Self::Touch {
                action,
                normalized_x,
                normalized_y,
                ..
            } => {
                let x = normalized_to_q16(*normalized_x);
                let y = normalized_to_q16(*normalized_y);
                match action.as_str() {
                    "DOWN" => vec![
                        CoreInputEvent::MouseMove { x, y },
                        CoreInputEvent::MouseButton {
                            button: CoreMouseButton::Left,
                            action: ButtonAction::Press,
                        },
                    ],
                    "MOVE" => vec![CoreInputEvent::MouseMove { x, y }],
                    "UP" => vec![
                        CoreInputEvent::MouseMove { x, y },
                        CoreInputEvent::MouseButton {
                            button: CoreMouseButton::Left,
                            action: ButtonAction::Release,
                        },
                    ],
                    "CANCEL" => vec![CoreInputEvent::MouseButton {
                        button: CoreMouseButton::Left,
                        action: ButtonAction::Release,
                    }],
                    other => {
                        tracing::debug!(action = other, "未知的触控动作,丢弃");
                        Vec::new()
                    }
                }
            }
            Self::GamepadButton {
                button, pressed, ..
            } => {
                let Some(button) = gamepad_button(button) else {
                    tracing::debug!(button = button.as_str(), "未知的手柄按键,丢弃");
                    return Vec::new();
                };
                vec![CoreInputEvent::GamepadButton {
                    slot: 0,
                    button,
                    action: button_action(*pressed),
                }]
            }
            Self::GamepadAxis { axis, value, .. } => {
                let Some(axis) = gamepad_axis(axis) else {
                    tracing::debug!(axis = axis.as_str(), "未知的手柄轴,丢弃");
                    return Vec::new();
                };
                vec![CoreInputEvent::GamepadAxis {
                    slot: 0,
                    axis,
                    value: axis_to_q15(*value),
                }]
            }
        }
    }
}

/// 按下 / 抬起 → [`KeyAction`]。
fn key_action(pressed: bool) -> KeyAction {
    if pressed {
        KeyAction::Down
    } else {
        KeyAction::Up
    }
}

/// 按下 / 抬起 → [`ButtonAction`]。
fn button_action(pressed: bool) -> ButtonAction {
    if pressed {
        ButtonAction::Press
    } else {
        ButtonAction::Release
    }
}

/// 归一化坐标（0.0–1.0）→ 协议侧的 `0..=65535`。
///
/// `NaN` 按 0 处理（Rust 的浮点转整数不会 panic，这里把语义写明）。
fn normalized_to_q16(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 65535.0).round() as i32
}

/// 滚轮刻度 → Q16.16（整数部分 = 刻度，决策 S7）。
fn notches_to_q16(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    // 先夹到一个不可能溢出的刻度范围，再转 Q16.16。
    let notches = value.clamp(-32_767.0, 32_767.0);
    (notches * 65_536.0) as i32
}

/// 摇杆 / 扳机（-1.0–1.0）→ Q15（`-32768..=32767`）。
fn axis_to_q15(value: f32) -> i16 {
    if value.is_nan() {
        return 0;
    }
    let scaled = (value.clamp(-1.0, 1.0) * 32_768.0).round();
    scaled.clamp(-32_768.0, 32_767.0) as i16
}

/// Android `MotionEvent.BUTTON_*` 编号 → 协议层鼠标按键。
fn mouse_button(button: i32) -> Option<CoreMouseButton> {
    match button {
        // MotionEvent.BUTTON_PRIMARY
        1 => Some(CoreMouseButton::Left),
        // MotionEvent.BUTTON_SECONDARY
        2 => Some(CoreMouseButton::Right),
        // MotionEvent.BUTTON_TERTIARY
        4 => Some(CoreMouseButton::Middle),
        // MotionEvent.BUTTON_BACK
        8 => Some(CoreMouseButton::X1),
        // MotionEvent.BUTTON_FORWARD
        16 => Some(CoreMouseButton::X2),
        _ => None,
    }
}

/// 手柄按键名 → 协议层按键编号。
///
/// 编号按 Android `:core-net` 的 `GamepadButton` 枚举顺序固定
/// （Xbox 布局：`A`=0 … `BACK`=13），是两侧共用的线上口径。
fn gamepad_button(button: &str) -> Option<u8> {
    match button {
        "A" => Some(0),
        "B" => Some(1),
        "X" => Some(2),
        "Y" => Some(3),
        "DPAD_UP" => Some(4),
        "DPAD_DOWN" => Some(5),
        "DPAD_LEFT" => Some(6),
        "DPAD_RIGHT" => Some(7),
        "LEFT_SHOULDER" => Some(8),
        "RIGHT_SHOULDER" => Some(9),
        "LEFT_STICK" => Some(10),
        "RIGHT_STICK" => Some(11),
        "START" => Some(12),
        "BACK" => Some(13),
        _ => None,
    }
}

/// 手柄轴名 → 协议层轴编号（XInput 顺序：左 X/Y、右 X/Y、左/右扳机）。
fn gamepad_axis(axis: &str) -> Option<u8> {
    match axis {
        "LEFT_X" => Some(0),
        "LEFT_Y" => Some(1),
        "RIGHT_X" => Some(2),
        "RIGHT_Y" => Some(3),
        "TRIGGER_LEFT" => Some(4),
        "TRIGGER_RIGHT" => Some(5),
        _ => None,
    }
}

/// 可读的 HID 用法名 → USB HID Keyboard/Keypad usage ID。
///
/// 只覆盖 `android/core-input/.../AndroidKeys.kt` 会产出的名字；
/// 没有对应 usage 的名字（`BrowserBack` / `BrowserHome` / `ContextMenu`）
/// 返回 `None`，由调用方按决策 S6 丢弃。
fn hid_usage(code: &str) -> Option<u16> {
    match code {
        "ArrowUp" => Some(0x52),
        "ArrowDown" => Some(0x51),
        "ArrowLeft" => Some(0x4F),
        "ArrowRight" => Some(0x4E),
        "Enter" => Some(0x28),
        "Escape" => Some(0x29),
        "Backspace" => Some(0x2A),
        "Delete" => Some(0x4B),
        "Tab" => Some(0x2B),
        "Space" => Some(0x2C),
        "KeyA" => Some(0x04),
        "KeyB" => Some(0x05),
        "KeyC" => Some(0x06),
        "KeyD" => Some(0x07),
        "KeyE" => Some(0x08),
        "KeyF" => Some(0x09),
        "KeyG" => Some(0x0A),
        "KeyH" => Some(0x0B),
        "KeyI" => Some(0x0C),
        "KeyJ" => Some(0x0D),
        "KeyK" => Some(0x0E),
        "KeyL" => Some(0x0F),
        "KeyM" => Some(0x10),
        "KeyN" => Some(0x11),
        "KeyO" => Some(0x12),
        "KeyP" => Some(0x13),
        "KeyQ" => Some(0x14),
        "KeyR" => Some(0x15),
        "KeyS" => Some(0x16),
        "KeyT" => Some(0x17),
        "KeyU" => Some(0x18),
        "KeyV" => Some(0x19),
        "KeyW" => Some(0x1A),
        "KeyX" => Some(0x1B),
        "KeyY" => Some(0x1C),
        "KeyZ" => Some(0x1D),
        "Digit1" => Some(0x1E),
        "Digit2" => Some(0x1F),
        "Digit3" => Some(0x20),
        "Digit4" => Some(0x21),
        "Digit5" => Some(0x22),
        "Digit6" => Some(0x23),
        "Digit7" => Some(0x24),
        "Digit8" => Some(0x25),
        "Digit9" => Some(0x26),
        "Digit0" => Some(0x27),
        "F1" => Some(0x3A),
        "F2" => Some(0x3B),
        "F3" => Some(0x3C),
        "F4" => Some(0x3D),
        "F5" => Some(0x3E),
        "F6" => Some(0x3F),
        "F7" => Some(0x40),
        "F8" => Some(0x41),
        "F9" => Some(0x42),
        "F10" => Some(0x43),
        "F11" => Some(0x44),
        "F12" => Some(0x45),
        _ => None,
    }
}

/// 帧 / 事件回调（§3.12 `callback interface FrameSink`）。
///
/// **帧数据是编码码流**（H.264 / HEVC / AV1）：解码在 Kotlin 侧做
/// （§3.12「不负责：解码 / 渲染」），`key` 是 IDR 标记（§4.1 首帧必须是 IDR）。
///
/// **当前是拷贝路径**：`data` 由 uniffi 的 `Vec<u8>` 传递，每帧一次拷贝；
/// 热路径的 JNI DirectByteBuffer 直传尚未实现（见 crate 级文档「热路径」一节）。
#[uniffi::export(callback_interface)]
pub trait FrameSink: Send {
    /// 收到一帧画面。
    ///
    /// 调用方必须尽快返回，不要在回调里做重活。
    fn on_frame(&self, data: Vec<u8>, pts_us: u64, capture_ts_us: u64, key: bool);

    /// 收到会话事件。
    fn on_event(&self, event: SessionEvent);
}

/// 发现回调（§3.12 `browse(listener)`）。
#[uniffi::export(callback_interface)]
pub trait DiscoveryListener: Send {
    /// 发现一个主机。
    fn on_host(&self, host: DiscoveredHost);

    /// 主机消失（mDNS 全名）。
    fn on_host_lost(&self, fullname: String);
}

/// Beam 客户端（§3.12 导出面）。
#[derive(uniffi::Object)]
pub struct BeamClient {
    core: CoreClient,
}

#[uniffi::export]
impl BeamClient {
    /// 创建客户端（§3.12 `BeamClient::new(config)`）。
    #[uniffi::constructor]
    pub fn new(config: BeamClientConfig) -> Result<Self, BeamError> {
        let core = CoreClient::new(config.to_core()).map_err(BeamError::from)?;
        Ok(Self { core })
    }

    /// 开始浏览局域网主机（§3.12 `browse(listener)`）。
    ///
    /// 浏览循环在后台线程里跑，事件通过 `listener` 回调给 Kotlin 侧。
    pub fn browse(&self, listener: Box<dyn DiscoveryListener>) -> Result<(), BeamError> {
        let adapter = Box::new(DiscoveryListenerAdapter { inner: listener });
        self.core.browse(adapter).map_err(BeamError::from)
    }

    /// 扫码配对（§3.12 `pair_qr(payload)`）。
    ///
    /// 载荷格式见 §3.3：`beam://pair?h=ip:port&fp=..&t=token`。
    pub fn pair_qr(&self, payload: String) -> Result<Peer, BeamError> {
        let peer = self.core.pair_qr(&payload).map_err(BeamError::from)?;
        Ok(Peer::from_core(&peer))
    }

    /// PIN 配对（§3.12 `pair_pin(peer,pin)`）。
    ///
    /// 只做本地校验（PIN 格式 + 指纹格式）；真正的 SPAKE2 交换由会话层完成。
    pub fn pair_pin(&self, peer: Peer, pin: String) -> Result<(), BeamError> {
        let peer = peer.to_core()?;
        self.core.pair_pin(&peer, &pin).map_err(BeamError::from)
    }

    /// 连接主机（§3.12 `connect(peer,cfg,sink: FrameSink)`）。
    ///
    /// 这一步**真的建立会话**：真实 QUIC 连接 → 会话传输 → 客户端会话，
    /// `cfg` 作为串流配置进入会话，帧与事件在专用线程上回调 [`FrameSink`]。
    /// 失败时返回 [`BeamError::ConnectFailed`]（`E14003`）。
    pub fn connect(
        &self,
        peer: Peer,
        cfg: StreamCfg,
        sink: Box<dyn FrameSink>,
    ) -> Result<Arc<Session>, BeamError> {
        let peer = peer.to_core()?;
        let cfg = cfg.to_core()?;
        let adapter = Box::new(FrameSinkAdapter { inner: sink });
        let handle = self
            .core
            .connect(peer, cfg, adapter)
            .map_err(BeamError::from)?;
        Ok(Arc::new(Session { core: handle }))
    }

    /// 导出当前身份的 PEM（证书 + PKCS#8 私钥）。
    pub fn identity_pem(&self) -> IdentityPem {
        let (cert_pem, key_pem) = self.core.identity_pem();
        IdentityPem { cert_pem, key_pem }
    }

    /// 把指纹写入信任库。非法指纹返回 [`BeamError::InvalidPayload`]。
    pub fn add_trusted_fingerprint(
        &self,
        fp: String,
        name: String,
        platform: String,
    ) -> Result<(), BeamError> {
        self.core
            .add_trusted_fingerprint(&fp, &name, &platform)
            .map_err(BeamError::from)
    }

    /// 从信任库移除指纹。本来就不存在时返回 `false`。
    pub fn remove_trusted_fingerprint(&self, fp: String) -> bool {
        self.core.remove_trusted_fingerprint(&fp)
    }
}

/// Opus 解码器（A-06）。
///
/// `opus-decode` feature 关闭时 [`OpusDecoder::decode_frame`] 返回
/// [`BeamError::Unsupported`]（`E14005`），不伪造静音。
#[derive(uniffi::Object)]
pub struct OpusDecoder {
    core: crate::client::OpusDecoder,
}

#[uniffi::export]
impl OpusDecoder {
    /// 按采样率与声道数创建。负数或 0 返回 [`BeamError::InvalidPayload`]。
    #[uniffi::constructor]
    pub fn new(sample_rate: i32, channels: i32) -> Result<Self, BeamError> {
        if sample_rate <= 0 || channels <= 0 || channels > i32::from(u16::MAX) {
            return Err(BeamError::InvalidPayload {
                reason: "采样率与声道数必须大于 0".to_string(),
            });
        }
        let core = crate::client::OpusDecoder::new(sample_rate as u32, channels as u16)
            .map_err(BeamError::from)?;
        Ok(Self { core })
    }

    /// 解码一帧 Opus，返回交错的 PCM16。
    ///
    /// `packet` 按值接收是 uniffi 的约定（Kotlin `List<Short>` 的入参是拥有所有权的缓冲）。
    #[allow(clippy::needless_pass_by_value)]
    pub fn decode_frame(&self, packet: Vec<u8>) -> Result<Vec<i16>, BeamError> {
        self.core.decode_frame(&packet).map_err(BeamError::from)
    }
}

/// 会话句柄（§3.9）。
#[derive(uniffi::Object)]
pub struct Session {
    core: CoreFfiSession,
}

#[uniffi::export]
impl Session {
    /// 当前会话状态。
    pub fn state(&self) -> SessionState {
        SessionState::from_core(self.core.state())
    }

    /// 提交一个输入事件（§3.8 / §3.12 `Session.sendInput`）。
    ///
    /// 事件先进入 FFI 输入队列，会话在 `pump` 时经
    /// `Transport::send_input` 真正发给主机。
    ///
    /// 无法映射的键码 / 动作按决策 S6 **如实丢弃**（不 panic、不报错）：
    /// 一个键映射不上不该打断整条输入流。
    pub fn send_input(&self, event: InputEvent) -> Result<(), BeamError> {
        for core_event in event.to_core_events() {
            self.core.send_input(core_event);
        }
        Ok(())
    }

    /// 请求主机补发一个 IDR 关键帧（§4.1「重连后主机发 IDR」）。
    ///
    /// 会话已结束时请求没有意义：错误只记日志，不向 Kotlin 抛异常。
    pub fn request_idr(&self) {
        if let Err(err) = self.core.request_idr() {
            tracing::debug!(reason = %err, "请求 IDR 失败");
        }
    }

    /// 更新串流配置（§3.9 `update`）。
    ///
    /// 配置经控制通道下发为 `ControlMsg::StreamConfig`，真的在主机侧生效。
    /// 配置非法时返回 [`BeamError::InvalidPayload`]，会话已关闭时返回
    /// [`BeamError::ControlFailed`]。
    pub fn update(&self, cfg: StreamCfg) -> Result<(), BeamError> {
        let core_cfg = cfg.to_core()?;
        self.core
            .update(core_cfg)
            .map_err(|err| BeamError::ControlFailed {
                reason: err.to_string(),
            })
    }

    /// 当前的重连信息；**不在**重连态时返回 `None`（§4.1）。
    ///
    /// 上层据此显示「重连中」并**保留最后一帧**
    /// （`keep_last_frame = true`）。
    ///
    /// 这是**查询式**接口而不是 `SessionEvent` 变体 ——
    /// `SessionEvent` 在 `beam-session` / `beam-ffi` / 桌面端各有一处
    /// **穷尽匹配**，加变体会同时打破三处；查询式接口不改变既有语义。
    pub fn reconnecting(&self) -> Option<ReconnectingInfo> {
        self.core
            .reconnecting()
            .map(|info| ReconnectingInfo::from_core(&info))
    }

    /// 会话汇总（§3.9）：帧数 / 丢帧 / RTT / 丢包率 / 帧率 / 码率 / 重连次数。
    ///
    /// 会话结束后依然可以查询（计数器随句柄存活）。
    pub fn summary(&self) -> SessionSummary {
        SessionSummary::from_core(&self.core.summary())
    }

    /// 主动结束会话（§3.9 `stop()`）。
    pub fn stop(&self) {
        self.core.stop();
    }
}

/// 把导出面的发现回调适配到内部 [`CoreDiscoveryListener`]。
struct DiscoveryListenerAdapter {
    inner: Box<dyn DiscoveryListener>,
}

impl CoreDiscoveryListener for DiscoveryListenerAdapter {
    fn on_host_found(&mut self, host: &CoreDiscoveredHost) {
        self.inner.on_host(DiscoveredHost::from_core(host));
    }

    fn on_host_lost(&mut self, fullname: &str) {
        self.inner.on_host_lost(fullname.to_string());
    }
}

/// 把导出面的帧回调适配到内部 [`CoreFrameSink`]。
///
/// **拷贝路径**：`&[u8]` → `Vec<u8>` 复制一份再交给 Kotlin。
struct FrameSinkAdapter {
    inner: Box<dyn FrameSink>,
}

impl CoreFrameSink for FrameSinkAdapter {
    fn on_frame(&mut self, data: &[u8], pts_us: u64, capture_ts_us: u64, key: bool) {
        self.inner
            .on_frame(data.to_vec(), pts_us, capture_ts_us, key);
    }

    fn on_event(&mut self, event: CoreSessionEvent) {
        self.inner.on_event(SessionEvent::from_core(event));
    }
}

/// 拆分 `host:port`；格式非法返回 `None`。
fn split_address(address: &str) -> Option<(String, u16)> {
    let (host, port) = address.rsplit_once(':')?;
    let port = port.parse::<u16>().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port))
}

/// 解析编解码器名（大小写不敏感）。
fn parse_codec(raw: &str) -> Result<CodecKind, BeamError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "h264" | "avc" => Ok(CodecKind::H264),
        "hevc" | "h265" => Ok(CodecKind::Hevc),
        "av1" => Ok(CodecKind::Av1),
        _ => Err(BeamError::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_round_trip() {
        let peer = Peer {
            id: String::new(),
            name: String::new(),
            address: "192.168.1.10:4827".to_string(),
            fingerprint: "ab".to_string(),
            platform: String::new(),
            trusted: false,
        };
        let core = peer.to_core().expect("地址应当能解析");
        assert_eq!(core.host, "192.168.1.10");
        assert_eq!(core.port, 4827);
        assert_eq!(core.fingerprint, "ab");
    }

    #[test]
    fn bad_address_is_rejected() {
        let peer = Peer {
            id: String::new(),
            name: String::new(),
            address: "不是地址".to_string(),
            fingerprint: String::new(),
            platform: String::new(),
            trusted: false,
        };
        let err = peer.to_core().expect_err("非法地址必须失败");
        assert!(matches!(err, BeamError::InvalidPayload { .. }));
    }

    #[test]
    fn peer_from_core_keeps_address() {
        let core = CorePeerInfo {
            host: "10.0.0.2".to_string(),
            port: 1234,
            fingerprint: "ff".to_string(),
        };
        let peer = Peer::from_core(&core);
        assert_eq!(peer.address, "10.0.0.2:1234");
        assert_eq!(peer.fingerprint, "ff");
    }

    #[test]
    fn stream_cfg_round_trip() {
        let cfg = StreamCfg {
            width: 1920,
            height: 1080,
            fps: 60,
            codec: "H264".to_string(),
            bitrate_kbps: 20_000,
            fec_ratio: 0.0,
            audio_enabled: true,
        };
        let core = cfg.to_core().expect("应当能转换");
        assert_eq!(core.width, 1920);
        assert_eq!(core.bitrate_bps, 20_000_000);
        assert_eq!(core.codec, CodecKind::H264);
        assert!(core.audio_enabled);
    }

    #[test]
    fn unknown_codec_is_unsupported() {
        let cfg = StreamCfg {
            width: 1920,
            height: 1080,
            fps: 60,
            codec: "vp9".to_string(),
            bitrate_kbps: 20_000,
            fec_ratio: 0.0,
            audio_enabled: false,
        };
        let err = cfg.to_core().expect_err("未知编解码器必须失败");
        assert!(matches!(err, BeamError::Unsupported));
    }

    #[test]
    fn invalid_resolution_is_rejected() {
        let cfg = StreamCfg {
            width: 0,
            height: 1080,
            fps: 60,
            codec: "h264".to_string(),
            bitrate_kbps: 20_000,
            fec_ratio: 0.0,
            audio_enabled: false,
        };
        let err = cfg.to_core().expect_err("非法分辨率必须失败");
        assert!(matches!(err, BeamError::InvalidPayload { .. }));
    }

    #[test]
    fn event_error_carries_code_and_text() {
        let event = SessionEvent::from_core(CoreSessionEvent::Error {
            code: 14001,
            retryable: true,
        });
        match event {
            SessionEvent::Error {
                code,
                message,
                retryable,
            } => {
                assert_eq!(code, "E14001");
                assert!(!message.is_empty());
                assert!(retryable);
            }
            other => panic!("期望 Error 事件，实际 {other:?}"),
        }
    }

    #[test]
    fn state_mapping_is_total() {
        assert_eq!(
            SessionState::from_core(CoreSessionState::Streaming),
            SessionState::Streaming
        );
        assert_eq!(
            SessionState::from_core(CoreSessionState::Error),
            SessionState::Error
        );
    }

    /// S1：发现记录的**平台**必须原样带到导出面。
    ///
    /// 少了这一步，Android 侧拿到的发现结果就没有平台，
    /// 信任库里的 `platform` 又会退回「未知平台」。
    #[test]
    fn discovered_host_carries_platform() {
        let core = CoreDiscoveredHost {
            id: "host-1".into(),
            name: "客厅主机".into(),
            version: "0.1.0".into(),
            fingerprint: "ab12cd34".into(),
            port: 4827,
            address: std::net::Ipv4Addr::new(192, 168, 1, 10),
            fullname: "host-1._beam._udp.local.".into(),
            platform: "windows".into(),
        };
        let host = DiscoveredHost::from_core(&core);
        assert_eq!(host.platform, "windows");
        assert_eq!(host.address, "192.168.1.10");
        assert_eq!(host.port, 4827);
    }

    /// `ffi::InputEvent::Key` → USB HID 用法 ID。
    #[test]
    fn input_key_maps_to_hid_usage() {
        let down = InputEvent::Key {
            timestamp_us: 1,
            code: "KeyA".to_string(),
            pressed: true,
            repeat: false,
        };
        assert_eq!(
            down.to_core_events(),
            vec![CoreInputEvent::Key {
                code: 0x04,
                action: KeyAction::Down,
            }]
        );

        let up = InputEvent::Key {
            timestamp_us: 2,
            code: "ArrowUp".to_string(),
            pressed: false,
            repeat: false,
        };
        assert_eq!(
            up.to_core_events(),
            vec![CoreInputEvent::Key {
                code: 0x52,
                action: KeyAction::Up,
            }]
        );

        let digit = InputEvent::Key {
            timestamp_us: 3,
            code: "Digit0".to_string(),
            pressed: true,
            repeat: false,
        };
        assert_eq!(
            digit.to_core_events(),
            vec![CoreInputEvent::Key {
                code: 0x27,
                action: KeyAction::Down,
            }]
        );
    }

    /// 决策 S6：没有 HID usage 的键**如实丢弃**，不 panic、不中断整条流。
    #[test]
    fn unmappable_key_is_dropped() {
        for code in ["BrowserBack", "BrowserHome", "ContextMenu", "KeyÖ"] {
            let event = InputEvent::Key {
                timestamp_us: 1,
                code: code.to_string(),
                pressed: true,
                repeat: false,
            };
            assert!(
                event.to_core_events().is_empty(),
                "{code} 没有 HID 用法，必须丢弃"
            );
        }
    }

    /// `ffi::InputEvent::{MouseMove, MouseButton, MouseWheel}` 的字段映射。
    #[test]
    fn input_mouse_events_map_to_protocol() {
        let mov = InputEvent::MouseMove {
            timestamp_us: 1,
            dx: 0.5,
            dy: 0.0,
        };
        assert_eq!(
            mov.to_core_events(),
            vec![CoreInputEvent::MouseMove { x: 32_768, y: 0 }]
        );

        let press = InputEvent::MouseButton {
            timestamp_us: 2,
            button: 1,
            pressed: true,
        };
        assert_eq!(
            press.to_core_events(),
            vec![CoreInputEvent::MouseButton {
                button: CoreMouseButton::Left,
                action: ButtonAction::Press,
            }]
        );

        let middle = InputEvent::MouseButton {
            timestamp_us: 3,
            button: 4,
            pressed: false,
        };
        assert_eq!(
            middle.to_core_events(),
            vec![CoreInputEvent::MouseButton {
                button: CoreMouseButton::Middle,
                action: ButtonAction::Release,
            }]
        );

        let wheel = InputEvent::MouseWheel {
            timestamp_us: 4,
            delta_x: 0.0,
            delta_y: 1.0,
        };
        assert_eq!(
            wheel.to_core_events(),
            vec![CoreInputEvent::Scroll { dx: 0, dy: 65_536 }]
        );
    }

    /// 触摸没有协议变体：按下 / 抬起展开成「移动 + 左键动作」。
    #[test]
    fn input_touch_maps_to_move_and_button() {
        let base = |action: &str| InputEvent::Touch {
            timestamp_us: 1,
            pointer_id: 0,
            action: action.to_string(),
            x: 10.0,
            y: 20.0,
            normalized_x: 0.25,
            normalized_y: 1.0,
            pressure: 1.0,
        };

        assert_eq!(
            base("DOWN").to_core_events(),
            vec![
                CoreInputEvent::MouseMove {
                    x: 16_384,
                    y: 65_535
                },
                CoreInputEvent::MouseButton {
                    button: CoreMouseButton::Left,
                    action: ButtonAction::Press,
                },
            ]
        );
        assert_eq!(
            base("MOVE").to_core_events(),
            vec![CoreInputEvent::MouseMove {
                x: 16_384,
                y: 65_535
            }]
        );
        assert_eq!(
            base("UP").to_core_events(),
            vec![
                CoreInputEvent::MouseMove {
                    x: 16_384,
                    y: 65_535
                },
                CoreInputEvent::MouseButton {
                    button: CoreMouseButton::Left,
                    action: ButtonAction::Release,
                },
            ]
        );
        assert_eq!(
            base("CANCEL").to_core_events(),
            vec![CoreInputEvent::MouseButton {
                button: CoreMouseButton::Left,
                action: ButtonAction::Release,
            }]
        );
        assert!(base("PINCH").to_core_events().is_empty());
    }

    /// 手柄按键 / 轴映射到固定编号（slot 0），轴值量化成 Q15。
    #[test]
    fn input_gamepad_maps_to_slot_zero() {
        let button = InputEvent::GamepadButton {
            timestamp_us: 1,
            button: "A".to_string(),
            pressed: true,
        };
        assert_eq!(
            button.to_core_events(),
            vec![CoreInputEvent::GamepadButton {
                slot: 0,
                button: 0,
                action: ButtonAction::Press,
            }]
        );

        let axis = InputEvent::GamepadAxis {
            timestamp_us: 2,
            axis: "LEFT_Y".to_string(),
            value: -1.0,
        };
        assert_eq!(
            axis.to_core_events(),
            vec![CoreInputEvent::GamepadAxis {
                slot: 0,
                axis: 1,
                value: -32_768,
            }]
        );

        let unknown = InputEvent::GamepadAxis {
            timestamp_us: 3,
            axis: "NOPE".to_string(),
            value: 0.0,
        };
        assert!(unknown.to_core_events().is_empty());
    }

    fn empty_config() -> BeamClientConfig {
        BeamClientConfig {
            client_name: "phone".to_string(),
            log_level: String::new(),
            fec_ratio: 0.0,
            jitter_frames: 0,
            connect_timeout_ms: 0,
            reconnect_timeout_ms: 0,
            identity_cert_pem: String::new(),
            identity_key_pem: String::new(),
            trusted_fingerprints: Vec::new(),
        }
    }

    #[test]
    fn client_config_carries_identity_fields() {
        let mut cfg = empty_config();
        cfg.identity_cert_pem = "CERT".to_string();
        cfg.identity_key_pem = " KEY ".to_string();
        cfg.trusted_fingerprints = vec!["ab".to_string()];
        let core = cfg.to_core();
        assert_eq!(core.identity_cert_pem.as_deref(), Some("CERT"));
        assert_eq!(core.identity_key_pem.as_deref(), Some("KEY"));
        assert_eq!(core.trusted_fingerprints, vec!["ab".to_string()]);
    }

    #[test]
    fn blank_identity_pem_is_none() {
        let mut cfg = empty_config();
        cfg.identity_cert_pem = "  ".to_string();
        cfg.identity_key_pem = String::new();
        let core = cfg.to_core();
        assert!(core.identity_cert_pem.is_none());
        assert!(core.identity_key_pem.is_none());
    }

    #[cfg(not(feature = "opus-decode"))]
    #[test]
    fn opus_decoder_export_is_unsupported() {
        let decoder = OpusDecoder::new(48_000, 2).expect("关闭 feature 时仍应能构造");
        let err = decoder
            .decode_frame(vec![1, 2, 3])
            .expect_err("未启用解码必须失败");
        assert!(matches!(err, BeamError::Unsupported));
    }
}
