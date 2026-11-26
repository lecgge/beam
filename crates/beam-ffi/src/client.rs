//! FFI 导出面（§3.12）。
//!
//! 这一层只做「类型 ↔ Kotlin」的映射与回调桥接，不含业务逻辑。
//!
//! ## `connect` 真的起会话（§3.12）
//!
//! ```text
//! PeerInfo ─▶ 指纹固定（§3.3）
//!          ─▶ beam_net::NetEndpoint::connect   真实 QUIC + TLS1.3
//!          ─▶ beam_session::NetTransport        控制双向流 + 输入单向流 + 画面 datagram
//!          ─▶ beam_session::ClientSession       状态机 + 能力协商（cfg 真的参与）
//!          ─▶ 专用线程                          推进会话 + 回调 FrameSink（帧 / 事件）
//! ```
//!
//! ## 线程模型（§3.12「Rust tokio 运行时在 so 内」「帧回调在专用线程」）
//!
//! - [`BeamClient`] 持有一个**常驻 tokio 运行时**（多线程），QUIC 的收发由它的工作线程驱动；
//! - 帧与事件都在**同一个专用线程**（`beam-ffi-session`）上回调 `FrameSink`，
//!   调用方必须尽快返回，不要在回调里做重活。
//!
//! ## 身份与信任库
//!
//! - 本机 TLS 身份：成对传入 `identity_cert_pem` + `identity_key_pem` 时，
//!   经 [`Identity::load_or_create`] 还原；两者都空则现场生成。
//!   [`BeamClient::identity_pem`] 导出 PEM，由上层（Android KeyStore）加密落盘。
//! - 信任库：[`ClientConfig::trusted_fingerprints`] 在启动时预载，
//!   [`BeamClient::add_trusted_fingerprint`] 的写入对后续连接立即生效。
//!
//! 私钥 PEM 不写入日志。

// crate 级 lint 在 `uniffi` feature 打开时放宽为 `allow`（uniffi scaffolding 含 unsafe impl），
// 这里用模块级 `deny` 把业务代码重新收紧。
#![deny(unsafe_code)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use beam_discovery::{DiscoveredHost, DiscoveryEvent};
use beam_net::{NetConfig, NetEndpoint, TlsIdentity};
use beam_pair::{
    Fingerprint, Identity, KeyStore, PairPayload, PeerVerifier, TrustStore, TrustedPeer,
};
use beam_proto::{InputEvent, StreamConfig};
use beam_session::{InputSource, PeerAddr, SessionEvent, SessionHandle};

use crate::error::FfiError;

/// §5 的 TLS server name。
///
/// 所有 Beam 身份的证书 SAN 都是 `beam.local`（`beam_pair::Identity` 生成时写死），
/// 因此不能把 mDNS 里的展示名当 server name 用。
pub const TLS_SERVER_NAME: &str = "beam.local";

/// 会话推进线程的节拍（毫秒）。
///
/// 会话状态机是**同步**的（`apply` / `pump`），必须有人不停地推它；
/// 这个节拍只影响「取事件 / 收帧」的延迟，不影响吞吐
/// （每次 `pump` 都会把已到达的帧一次性取完）。
const PUMP_INTERVAL: Duration = Duration::from_millis(4);

/// FFI 输入队列的容量上限。
///
/// 输入是实时数据：积压时丢**最旧**的一条（与 `beam-client` 的采集队列同策略）。
const INPUT_QUEUE_CAPACITY: usize = 1024;

/// 跨 FFI 的输入事件队列（Kotlin → 会话 `pump`）。
///
/// ## 线程模型（§3.12）
///
/// Kotlin 侧 `Session.sendInput` 可在任意线程调用，经 [`FfiInputQueue::submit`]
/// 入队；会话推进线程在每次 `pump` 里通过 [`InputSource::poll_event`] 取走，
/// 再写进 §5 的输入单向流（[`beam_session::Transport::send_input`]）。
///
/// 队列**有界**：积压到 [`INPUT_QUEUE_CAPACITY`] 时丢最旧的一条——
/// 对实时输入来说，旧事件的时效性比新事件差。
#[derive(Debug, Clone, Default)]
pub struct FfiInputQueue {
    /// 队列状态；`Arc` 让提交端（FFI）与读取端（会话）共享同一个队列。
    state: Arc<Mutex<InputQueueState>>,
}

/// [`FfiInputQueue`] 的内部状态。
#[derive(Debug, Default)]
struct InputQueueState {
    /// 待发送事件（FIFO）。
    pending: VecDeque<InputEvent>,
    /// 因队列满而丢弃的累计事件数。
    dropped: u64,
}

impl FfiInputQueue {
    /// 创建一个空队列。
    pub fn new() -> Self {
        Self::default()
    }

    /// 提交一个输入事件（任意线程可调用）。
    ///
    /// 队列满时丢**最旧**的事件并累加 [`FfiInputQueue::dropped`]。
    pub fn submit(&self, event: InputEvent) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.pending.len() >= INPUT_QUEUE_CAPACITY {
            state.pending.pop_front();
            state.dropped = state.dropped.saturating_add(1);
        }
        state.pending.push_back(event);
    }

    /// 当前排队、尚未被会话取走的事件数。
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .len()
    }

    /// 队列是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 因队列满而丢弃的累计事件数。
    pub fn dropped(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .dropped
    }
}

impl InputSource for FfiInputQueue {
    fn poll_event(&self) -> Option<InputEvent> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .pop_front()
    }
}

/// FFI 侧的会话句柄：会话句柄 + 输入队列提交端。
///
/// [`BeamClient::connect`] 返回它而不是裸的 [`SessionHandle`]：
/// Kotlin 通过 [`FfiSession::send_input`] 把输入事件交给会话，
/// 会话在 `pump` 时经 [`beam_session::Transport::send_input`] 真正发出。
#[derive(Debug, Clone)]
pub struct FfiSession {
    /// 会话句柄（状态 / 事件 / 控制）。
    handle: SessionHandle,
    /// 输入队列的提交端（与会话共享同一个 `Arc`）。
    input: FfiInputQueue,
}

impl FfiSession {
    /// 组装一个 FFI 会话句柄。
    pub(crate) fn new(handle: SessionHandle, input: FfiInputQueue) -> Self {
        Self { handle, input }
    }

    /// 提交一个输入事件（任意线程可调用）。
    ///
    /// 事件先进入 [`FfiInputQueue`]；会话在 `Streaming` 态的 `pump` 里取走并发送。
    /// 不在串流态时事件会留在队列里（队列满则丢最旧）。
    pub fn send_input(&self, event: InputEvent) {
        self.input.submit(event);
    }

    /// 请求对端补发 IDR（§4.1「重连后主机发 IDR」）。
    pub fn request_idr(&self) -> Result<(), beam_session::SessionError> {
        self.handle.request_idr()
    }

    /// 更新串流配置（§3.9 `update`）：真的下发 `ControlMsg::StreamConfig`。
    pub fn update(&self, config: StreamConfig) -> Result<(), beam_session::SessionError> {
        self.handle.update(config)
    }

    /// 底层的会话句柄。
    pub fn handle(&self) -> &SessionHandle {
        &self.handle
    }
}

impl std::ops::Deref for FfiSession {
    type Target = SessionHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

/// 客户端配置（§3.12 `BeamClient::new(config)`）。
///
/// `Debug` 会涂掉证书和私钥，避免 PEM 进日志（§3.15）。
#[derive(Clone, Default)]
pub struct ClientConfig {
    /// 设备名（展示用）。
    pub device_name: String,
    /// 平台标识（`android` / `windows`）。
    pub platform: String,
    /// 是否自动重连。
    pub auto_reconnect: bool,
    /// 是否启用日志。
    pub enable_logging: bool,
    /// 已持久化的证书 PEM。必须与 [`Self::identity_key_pem`] 成对出现；都空则现场生成。
    pub identity_cert_pem: Option<String>,
    /// 已持久化的 PKCS#8 私钥 PEM。
    pub identity_key_pem: Option<String>,
    /// 启动时预载入信任库的指纹（64 位十六进制）。空白项跳过，非法项让 `new` 失败。
    pub trusted_fingerprints: Vec<String>,
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("device_name", &self.device_name)
            .field("platform", &self.platform)
            .field("auto_reconnect", &self.auto_reconnect)
            .field("enable_logging", &self.enable_logging)
            .field(
                "identity_cert_pem",
                &self.identity_cert_pem.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "identity_key_pem",
                &self.identity_key_pem.as_ref().map(|_| "<redacted>"),
            )
            .field("trusted_fingerprints", &self.trusted_fingerprints.len())
            .finish()
    }
}

/// 配对后的主机信息（跨 FFI 传递）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// 主机地址。
    pub host: String,
    /// 主机端口。
    pub port: u16,
    /// 主机证书指纹（十六进制）。
    pub fingerprint: String,
}

impl PeerInfo {
    /// 转成会话层使用的地址。
    pub fn to_peer_addr(&self) -> PeerAddr {
        PeerAddr {
            host: self.host.clone(),
            port: self.port,
            fingerprint: Some(self.fingerprint.clone()),
        }
    }

    /// 从会话层地址构造。
    pub fn from_peer_addr(p: &PeerAddr) -> Self {
        Self {
            host: p.host.clone(),
            port: p.port,
            fingerprint: p.fingerprint.clone().unwrap_or_default(),
        }
    }
}

/// 发现事件回调（§3.12 `browse(listener)`）。
pub trait DiscoveryListener: Send {
    /// 发现一个主机。
    fn on_host_found(&mut self, host: &DiscoveredHost);
    /// 主机消失。
    fn on_host_lost(&mut self, fullname: &str);
}

/// 帧 / 事件回调（§3.12 `callback interface FrameSink`）。
///
/// 帧回调在专用线程上触发（§3.12「帧回调在专用线程 → `queue()`」），
/// 调用方必须尽快返回，不要在回调里做重活。
pub trait FrameSink: Send {
    /// 收到一帧画面。
    ///
    /// `data` 是**编码后的码流**（H.264 / HEVC / AV1）：解码在 Kotlin 侧做
    /// （§3.12「不负责：解码 / 渲染」），`key` 是 IDR 标记（§4.1 首帧必须是 IDR）。
    ///
    /// `data` 在热路径上应当是 JNI DirectByteBuffer 指向的 Rust 侧内存，
    /// 详见 [`crate`] 的模块文档；调用方消费完后需要归还缓冲。
    fn on_frame(&mut self, data: &[u8], pts_us: u64, capture_ts_us: u64, key: bool);

    /// 收到会话事件。
    fn on_event(&mut self, event: SessionEvent);
}

/// 事件桥接：把会话事件转成 `FrameSink` 回调。
#[derive(Debug)]
pub struct EventBridge<S> {
    sink: S,
}

impl<S> EventBridge<S>
where
    S: FrameSink,
{
    /// 组装桥接。
    pub fn new(sink: S) -> Self {
        Self { sink }
    }

    /// 转发一帧。
    pub fn forward_frame(&mut self, data: &[u8], pts_us: u64, capture_ts_us: u64, key: bool) {
        self.sink.on_frame(data, pts_us, capture_ts_us, key);
    }

    /// 转发一个事件。
    pub fn forward_event(&mut self, event: SessionEvent) {
        self.sink.on_event(event);
    }
}

/// 客户端的对端证书校验器（§3.3「客户端只信已配对主机的指纹」）。
///
/// 可信来源有两处，而且信任库与 [`BeamClient`] 共享同一把锁：
///
/// 1. **信任库**（[`TrustStore`]）：配对后 [`BeamClient::add_trusted_fingerprint`] 写入，
///    后续握手立刻可见；
/// 2. **本次连接固定的指纹**：来自扫码配对载荷（[`PeerInfo::fingerprint`]）。
#[derive(Debug)]
struct ClientPeerVerifier {
    trust: Arc<Mutex<TrustStore>>,
    pinned: Option<Fingerprint>,
}

impl PeerVerifier for ClientPeerVerifier {
    fn verify(&self, fp: &Fingerprint) -> bool {
        let trusted = self
            .trust
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_trusted(fp);
        trusted || self.pinned.as_ref() == Some(fp)
    }
}

/// 把会话帧转成 `FrameSink` 回调。
///
/// 帧数据是**编码后的码流**：解码在 Kotlin 侧做（§3.12），
/// `key` 是 IDR 标记（§4.1「首帧 IDR」）。
struct SinkConsumer {
    sink: Arc<Mutex<Box<dyn FrameSink>>>,
}

impl beam_session::FrameConsumer for SinkConsumer {
    fn consume(
        &mut self,
        frame: beam_proto::EncodedFrame,
    ) -> Result<(), beam_session::SessionError> {
        let payload = frame.to_payload();
        let mut guard = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        guard.on_frame(&payload, frame.pts_us, frame.capture_ts_us, frame.is_key);
        Ok(())
    }
}

/// **可重建**的会话传输工厂（§4.1「新连接/迁移」）。
///
/// ## 为什么不再「连接在工厂之外先建好」
///
/// 旧的做法只能交出**同一条**连接 ⇒ 断线后的重连根本换不了连接
/// （§4.1 的「新连接/迁移」在 Android 侧同样是残废的）。
/// 现在工厂自己知道**怎么建**：地址、网络参数、校验器、运行时句柄。
///
/// `start_connect()` 只**发起**建链（异步），会话层在 `pump` 里取结果。
struct ClientTransportFactory {
    /// 已解析的对端地址。
    addr: std::net::SocketAddr,
    /// 网络参数（§3.2）。
    net_cfg: NetConfig,
    /// 对端证书校验器（§3.3）。
    verifier: Arc<dyn PeerVerifier>,
    /// 建链用的运行时（§3.12「Rust tokio 运行时在 so 内」）。
    handle: tokio::runtime::Handle,
    /// 帧通道统计句柄（跨重连复用）。
    stats: beam_session::FrameStatsHandle,
}

impl beam_session::TransportFactory for ClientTransportFactory {
    fn start_connect(&mut self) -> Box<dyn beam_session::PendingTransport> {
        let addr = self.addr;
        let net_cfg = self.net_cfg.clone();
        let verifier = self.verifier.clone();
        let handle = self.handle.clone();
        let stats = self.stats.clone();
        beam_session::spawn_transport(&handle, async move {
            let conn = NetEndpoint::connect(addr, net_cfg, verifier)
                .await
                .map_err(|e| beam_session::SessionError::TransportFailed {
                    reason: format!("QUIC 握手失败 {}: {}", e.code_str(), e.text()),
                })?;
            let transport = beam_session::NetTransport::connect_with_stats(conn, stats).await?;
            Ok(Box::new(transport) as Box<dyn beam_session::Transport>)
        })
    }
}

/// Beam 客户端（§3.12 导出面）。
pub struct BeamClient {
    config: ClientConfig,
    /// 信任库。与连接校验器共享，配对写入对后续握手立即生效。
    trust: Arc<Mutex<TrustStore>>,
    /// 本机 TLS 身份（§3.3）。有成对 PEM 时还原，否则现场生成。
    identity: Identity,
    /// 当前身份的 PEM（证书, PKCS#8 私钥）。供上层加密落盘，不进日志。
    identity_material: (String, String),
    /// 常驻 tokio 运行时（§3.12「Rust tokio 运行时在 so 内」）。
    runtime: tokio::runtime::Runtime,
}

impl std::fmt::Debug for BeamClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BeamClient")
            .field("config", &self.config)
            .field("fingerprint", &self.identity.fingerprint().to_hex())
            .finish()
    }
}

impl BeamClient {
    /// 创建客户端（§3.12 `BeamClient::new(config)`）。
    ///
    /// 证书与私钥必须成对出现。只给其中一个返回 [`FfiError::ConnectFailed`]，
    /// 不会静默换成新身份。信任库里的非法指纹返回 [`FfiError::InvalidPayload`]。
    pub fn new(config: ClientConfig) -> Result<Self, FfiError> {
        let (identity, identity_material) = load_identity(&config)?;
        let trust = Arc::new(Mutex::new(preload_trust(&config)?));
        // §3.12「Rust tokio 运行时在 so 内」：常驻运行时随客户端一起活着，
        // QUIC 的收发由它的工作线程驱动。
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| FfiError::ConnectFailed {
                reason: format!("启动 tokio 运行时失败: {e}"),
            })?;
        Ok(Self {
            config,
            trust,
            identity,
            identity_material,
            runtime,
        })
    }

    /// 客户端配置。
    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// 信任库快照。
    ///
    /// 返回克隆，避免把内部锁暴露出去。运行期写入用
    /// [`BeamClient::add_trusted_fingerprint`] / [`BeamClient::remove_trusted_fingerprint`]。
    pub fn trust_store(&self) -> TrustStore {
        self.trust
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 本机 TLS 身份（§3.3）。
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// 导出当前身份的 PEM（证书, PKCS#8 私钥），供 Android KeyStore 加密保存。
    ///
    /// 私钥只出现在返回值里，本方法不写日志。
    pub fn identity_pem(&self) -> (String, String) {
        self.identity_material.clone()
    }

    /// 把指纹写入信任库。不是 64 位十六进制时返回 [`FfiError::InvalidPayload`]。
    ///
    /// 写入对已经交给传输层的校验器立即可见。
    pub fn add_trusted_fingerprint(
        &self,
        fp: &str,
        name: &str,
        platform: &str,
    ) -> Result<(), FfiError> {
        let parsed = parse_trust_fingerprint(fp)?;
        self.trust
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .upsert(TrustedPeer::new(parsed, name, platform, unix_secs()));
        Ok(())
    }

    /// 从信任库移除指纹。指纹非法或本来就不存在时返回 `false`。
    pub fn remove_trusted_fingerprint(&self, fp: &str) -> bool {
        let Ok(parsed) = Fingerprint::from_hex(fp.trim()) else {
            return false;
        };
        self.trust
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&parsed)
    }

    /// 开始浏览局域网主机（§3.12 `browse(listener)`）。
    ///
    /// 浏览循环在后台线程里跑，事件通过 `listener` 回调给 Kotlin 侧。
    pub fn browse(&self, listener: Box<dyn DiscoveryListener>) -> Result<(), FfiError> {
        let mut browser =
            beam_discovery::Browser::start().map_err(|_| FfiError::DiscoveryFailed)?;
        std::thread::Builder::new()
            .name("beam-ffi-browse".to_string())
            .spawn(move || {
                use futures::StreamExt;
                let mut listener = listener;
                while let Some(event) = futures::executor::block_on(browser.next()) {
                    match event {
                        DiscoveryEvent::Found(host) => listener.on_host_found(&host),
                        DiscoveryEvent::Lost { fullname } => listener.on_host_lost(&fullname),
                    }
                }
            })
            .map_err(|_| FfiError::DiscoveryFailed)?;
        Ok(())
    }

    /// 扫码配对（§3.12 `pair_qr(payload)`）。
    ///
    /// 载荷格式见 §3.3：`beam://pair?h=ip:port&fp=..&t=token`。
    pub fn pair_qr(&self, payload: &str) -> Result<PeerInfo, FfiError> {
        let parsed = PairPayload::from_uri(payload).map_err(|e| FfiError::InvalidPayload {
            reason: e.to_string(),
        })?;
        Ok(PeerInfo {
            host: parsed.host,
            port: parsed.port,
            fingerprint: parsed.fingerprint.to_hex(),
        })
    }

    /// PIN 配对（§3.12 `pair_pin(peer, pin)`）。
    ///
    /// 这里只做本地校验（PIN 格式 + 指纹格式）；真正的 SPAKE2 交换由会话层
    /// 经 net 传递消息完成（§3.3「PIN 交换消息由 session 经 net 传递」）。
    pub fn pair_pin(&self, peer: &PeerInfo, pin: &str) -> Result<(), FfiError> {
        let policy = beam_pair::PairingPolicy::default();
        beam_pair::validate_pin(pin, &policy).map_err(|_| FfiError::PinFailed)?;
        if !peer.fingerprint.is_empty() {
            Fingerprint::from_hex(&peer.fingerprint).map_err(|e| FfiError::InvalidPayload {
                reason: e.to_string(),
            })?;
        }
        Ok(())
    }

    /// 连接主机（§3.12 `connect(peer, cfg, sink)`）。
    ///
    /// 这一步**真的建立会话**：
    ///
    /// 1. **固定主机身份**（§3.3 指纹固定）：本次连接只接受信任库里的指纹，
    ///    或配对载荷里给出的那一个指纹；
    /// 2. **建链**：用本机 TLS 身份发起真实 QUIC 连接（`beam_net::NetEndpoint::connect`）；
    /// 3. **传输**：把连接包成会话传输（`beam_session::NetTransport`：
    ///    控制双向流 + 输入单向流 + 画面 datagram）；
    /// 4. **会话**：`beam_session::ClientSession::connect_with`，`cfg` 作为串流配置
    ///    **真的**参与会话（能力协商由它推导）；
    /// 5. **回调**：专用线程推进会话，把帧与事件回调给 `sink`。
    pub fn connect(
        &self,
        peer: PeerInfo,
        cfg: StreamConfig,
        sink: Box<dyn FrameSink>,
    ) -> Result<FfiSession, FfiError> {
        let pinned = pinned_fingerprint(&peer.fingerprint)?;
        let verifier: Arc<dyn PeerVerifier> = Arc::new(ClientPeerVerifier {
            trust: Arc::clone(&self.trust),
            pinned,
        });
        // 地址解析是异步的（可能是主机名）：这里只把它解析出来，
        // 真正的建链交给工厂在后台**异步**完成（§4.1）。
        let addr = self.runtime.block_on(resolve_addr(&peer.host, peer.port))?;
        let factory = ClientTransportFactory {
            addr,
            net_cfg: self.net_config(),
            verifier,
            handle: self.runtime.handle().clone(),
            stats: beam_session::FrameStatsHandle::default(),
        };
        self.connect_with_transport(peer, cfg, sink, Box::new(factory))
    }

    /// 组装会话并注入传输（内部入口）。
    ///
    /// 与 [`BeamClient::connect`] 的唯一区别是**传输由调用方注入**：
    /// 单测用假传输就能证明「cfg 真的生效」「sink 真的被回调」，
    /// 不需要真机 / 真主机。
    fn connect_with_transport(
        &self,
        peer: PeerInfo,
        cfg: StreamConfig,
        sink: Box<dyn FrameSink>,
        factory: Box<dyn beam_session::TransportFactory>,
    ) -> Result<FfiSession, FfiError> {
        // sink 有两个使用方：会话帧（消费者）与会话事件（后台线程）。
        // 用一把锁共享同一个 sink，保证帧与事件不会并发进入回调。
        let sink = Arc::new(Mutex::new(sink));
        let consumer = Box::new(SinkConsumer {
            sink: Arc::clone(&sink),
        });
        let session_cfg = beam_session::ClientSessionConfig {
            // §3.9：串流配置**真的**进入会话配置（能力协商由它推导）。
            stream: cfg,
            ..beam_session::ClientSessionConfig::default()
        };
        // §3.8：Android 输入由 `core-input` 采集后经 uniffi 的
        // `Session::send_input` 提交到这条队列；会话 `pump` 时再写进输入单向流。
        let input = FfiInputQueue::new();
        let deps = beam_session::ClientDeps {
            consumer: Some(consumer),
            transport: Some(factory),
            input: Some(Arc::new(input.clone())),
        };
        let handle =
            beam_session::ClientSession::connect_with(peer.to_peer_addr(), session_cfg, deps);
        if handle.state() == beam_session::SessionState::Idle {
            // 传输工厂失败：会话没有推进（§3.9「没有传输就无从连接」）。
            return Err(FfiError::ConnectFailed {
                reason: "传输建立失败".to_string(),
            });
        }
        spawn_session_worker(handle.clone(), Arc::clone(&sink))?;
        Ok(FfiSession::new(handle, input))
    }

    /// 组装网络参数（§3.2）。
    ///
    /// TLS 身份来自本机 [`Identity`]（§3.3）；server name 固定为 `beam.local`
    /// （所有 Beam 身份的证书 SAN 都是它）。
    fn net_config(&self) -> NetConfig {
        NetConfig {
            server_name: TLS_SERVER_NAME.to_string(),
            // §3.2：两端都要有 TLS 身份，否则 E2007。
            identity: Some(TlsIdentity {
                cert_chain: self.identity.certificate_chain(),
                key: self.identity.private_key(),
            }),
            ..NetConfig::default()
        }
    }
}

/// 取出本次连接要固定的主机指纹（§3.3「证书指纹固定」）。
///
/// 指纹来自扫码配对载荷（[`PeerInfo::fingerprint`]）。
/// 为空表示「上层还没给出指纹」——此时只信任信任库里的主机。
/// 指纹格式非法则直接失败：宁可连不上，也不要在身份不明时握手。
fn pinned_fingerprint(raw: &str) -> Result<Option<Fingerprint>, FfiError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    Fingerprint::from_hex(raw)
        .map(Some)
        .map_err(|e| FfiError::ConnectFailed {
            reason: format!("主机指纹非法: {e}"),
        })
}

/// 解析主机地址（域名与 IP 都要支持）。
async fn resolve_addr(host: &str, port: u16) -> Result<SocketAddr, FfiError> {
    let mut addrs =
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| FfiError::ConnectFailed {
                reason: format!("解析主机地址 {host}:{port} 失败: {e}"),
            })?;
    addrs.next().ok_or_else(|| FfiError::ConnectFailed {
        reason: format!("主机地址 {host}:{port} 没有可用地址"),
    })
}

/// 会话后台线程：推进状态机，并把帧与事件回调给 `sink`。
///
/// §3.12「帧回调在专用线程」：帧与事件都在**这一个**专用线程上回调，
/// 调用方（Kotlin）不得在回调里做重活。
///
/// 线程的退出条件：
///
/// - 会话被结束（`stop()` / 对端 `Bye` → `Closed`）；
/// - 会话出错（`Error`）；
/// - **调用方已经放开了会话句柄**（此时会话与回调对象都该被释放）。
fn spawn_session_worker(
    handle: SessionHandle,
    sink: Arc<Mutex<Box<dyn FrameSink>>>,
) -> Result<(), FfiError> {
    use futures::{FutureExt, StreamExt};
    std::thread::Builder::new()
        .name("beam-ffi-session".to_string())
        .spawn(move || {
            let mut events = handle.events();
            while !handle.is_stopped()
                && handle.state() != beam_session::SessionState::Closed
                && handle.state() != beam_session::SessionState::Error
                && !handle.is_last_handle()
            {
                // 推进一步：收控制消息 / 取帧。
                let _ = handle.pump();
                // 非阻塞取事件：有就转发，没有就等下一轮。
                while let Some(Some(event)) = events.next().now_or_never() {
                    if let Ok(mut guard) = sink.lock() {
                        guard.on_event(event);
                    }
                }
                std::thread::sleep(PUMP_INTERVAL);
            }
        })
        .map(|_| ())
        .map_err(|e| FfiError::ConnectFailed {
            reason: format!("启动会话线程失败: {e}"),
        })
}

/// Opus 帧解码器（A-06）。
///
/// `opus-decode` feature 打开时复用 [`beam_audio::OpusDecoderImpl`]；
/// 关闭时 [`OpusDecoder::decode_frame`] 返回 [`FfiError::Unsupported`]（`E14005`），
/// 不伪造静音。
pub struct OpusDecoder {
    sample_rate: u32,
    channels: u16,
    #[cfg(feature = "opus-decode")]
    inner: Mutex<beam_audio::OpusDecoderImpl>,
}

impl std::fmt::Debug for OpusDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpusDecoder")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .finish()
    }
}

impl OpusDecoder {
    /// 按采样率与声道数创建解码器。任一为 0 时返回 [`FfiError::InvalidPayload`]。
    ///
    /// feature 关闭时构造仍然成功，解码才返回 [`FfiError::Unsupported`]。
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self, FfiError> {
        if sample_rate == 0 || channels == 0 {
            return Err(FfiError::InvalidPayload {
                reason: "采样率与声道数必须大于 0".to_string(),
            });
        }
        #[cfg(feature = "opus-decode")]
        {
            let cfg = beam_audio::AudioConfig {
                sample_rate,
                channels,
                ..beam_audio::AudioConfig::default()
            };
            let inner = beam_audio::OpusDecoderImpl::new(cfg).map_err(map_audio_error)?;
            Ok(Self {
                sample_rate,
                channels,
                inner: Mutex::new(inner),
            })
        }
        #[cfg(not(feature = "opus-decode"))]
        {
            Ok(Self {
                sample_rate,
                channels,
            })
        }
    }

    /// 解码一帧 Opus，返回交错的 PCM16。
    pub fn decode_frame(&self, packet: &[u8]) -> Result<Vec<i16>, FfiError> {
        #[cfg(feature = "opus-decode")]
        {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let frame =
                beam_audio::OpusDecoder::decode(&mut *guard, packet).map_err(map_audio_error)?;
            Ok(pcm_bytes_to_i16(&frame.samples))
        }
        #[cfg(not(feature = "opus-decode"))]
        {
            let _ = packet;
            Err(FfiError::Unsupported)
        }
    }
}

/// 把小端交错的 PCM 字节还原成 `i16`。
#[cfg(feature = "opus-decode")]
fn pcm_bytes_to_i16(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect()
}

/// `opus-decode` 打开时，把音频层错误映射到 FFI 错误码。
#[cfg(feature = "opus-decode")]
fn map_audio_error(err: beam_audio::AudioError) -> FfiError {
    match err {
        beam_audio::AudioError::BackendDisabled => FfiError::Unsupported,
        other => FfiError::ConnectFailed {
            reason: format!("{} {}", other.code_str(), other.text()),
        },
    }
}

/// 成对还原身份；都空则现场生成。只给一半则失败，不换新身份。
fn load_identity(config: &ClientConfig) -> Result<(Identity, (String, String)), FfiError> {
    match (
        nonempty(config.identity_cert_pem.as_deref()),
        nonempty(config.identity_key_pem.as_deref()),
    ) {
        (None, None) => generate_identity(),
        (Some(cert_pem), Some(key_pem)) => restore_identity(cert_pem, key_pem),
        _ => Err(FfiError::ConnectFailed {
            reason: "身份证书与私钥必须成对提供".to_string(),
        }),
    }
}

/// 去掉空白后为空则视为未提供。
fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

/// 现场生成身份，并从 `BEAMID01` blob 导出规范 PEM。
fn generate_identity() -> Result<(Identity, (String, String)), FfiError> {
    let store = SnapshotKeyStore::new(None);
    let identity = Identity::load_or_create(&store).map_err(|e| FfiError::ConnectFailed {
        reason: format!("生成本机 TLS 身份失败: {e}"),
    })?;
    let blob = store.snapshot().ok_or_else(|| FfiError::ConnectFailed {
        reason: "生成本机 TLS 身份后没有拿到材料".to_string(),
    })?;
    Ok((identity, pem_from_blob(&blob)?))
}

/// 用 PEM 还原身份。材料无效时拒绝静默生成新身份。
fn restore_identity(
    cert_pem: &str,
    key_pem: &str,
) -> Result<(Identity, (String, String)), FfiError> {
    let cert_der = decode_pem(cert_pem, "CERTIFICATE")?;
    let key_der = decode_pem(key_pem, "PRIVATE KEY")?;
    if cert_der.is_empty() || key_der.is_empty() {
        return Err(FfiError::ConnectFailed {
            reason: "身份证书或私钥为空".to_string(),
        });
    }
    let blob = identity_blob(&cert_der, &key_der)?;
    let store = SnapshotKeyStore::new(Some(blob.clone()));
    let identity = Identity::load_or_create(&store).map_err(|e| FfiError::ConnectFailed {
        reason: format!("还原本机 TLS 身份失败: {e}"),
    })?;
    let saved = store.snapshot().unwrap_or_default();
    let loaded_cert = identity
        .certificate_chain()
        .into_iter()
        .next()
        .map(|cert| cert.as_ref().to_vec())
        .unwrap_or_default();
    if saved != blob || loaded_cert != cert_der {
        return Err(FfiError::ConnectFailed {
            reason: "持久化身份材料无效，已拒绝生成新身份".to_string(),
        });
    }
    Ok((identity, pem_from_blob(&blob)?))
}

/// 把配置里的指纹预载进信任库。空白跳过，非空非法则失败。
fn preload_trust(config: &ClientConfig) -> Result<TrustStore, FfiError> {
    let mut store = TrustStore::new();
    let paired_at = unix_secs();
    for raw in &config.trusted_fingerprints {
        if raw.trim().is_empty() {
            continue;
        }
        let fp = parse_trust_fingerprint(raw)?;
        store.upsert(TrustedPeer::new(fp, "", &config.platform, paired_at));
    }
    Ok(store)
}

/// 解析 64 位十六进制指纹。
fn parse_trust_fingerprint(raw: &str) -> Result<Fingerprint, FfiError> {
    Fingerprint::from_hex(raw.trim()).map_err(|e| FfiError::InvalidPayload {
        reason: format!("信任指纹非法: {e}"),
    })
}

/// 当前 Unix 秒。时钟回拨时记 0。
fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// 把身份 blob 交给 [`Identity::load_or_create`] 的内存后端。
struct SnapshotKeyStore {
    blob: Mutex<Option<Vec<u8>>>,
}

impl SnapshotKeyStore {
    fn new(blob: Option<Vec<u8>>) -> Self {
        Self {
            blob: Mutex::new(blob),
        }
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        self.blob
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl KeyStore for SnapshotKeyStore {
    fn load(&self) -> Result<Option<Vec<u8>>, beam_pair::PairError> {
        Ok(self.snapshot())
    }

    fn save(&self, blob: &[u8]) -> Result<(), beam_pair::PairError> {
        *self
            .blob
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(blob.to_vec());
        Ok(())
    }
}

/// `BEAMID01` + 证书长度 + 证书 DER + 私钥 DER。布局与 `beam-pair` 的私有 blob 一致。
fn identity_blob(cert_der: &[u8], key_der: &[u8]) -> Result<Vec<u8>, FfiError> {
    let len = u32::try_from(cert_der.len()).map_err(|_| FfiError::ConnectFailed {
        reason: "身份证书过长".to_string(),
    })?;
    let mut blob = Vec::with_capacity(12 + cert_der.len() + key_der.len());
    blob.extend_from_slice(b"BEAMID01");
    blob.extend_from_slice(&len.to_be_bytes());
    blob.extend_from_slice(cert_der);
    blob.extend_from_slice(key_der);
    Ok(blob)
}

/// 从 blob 拆出证书与私钥，再编成 PEM。
fn pem_from_blob(blob: &[u8]) -> Result<(String, String), FfiError> {
    let (cert_der, key_der) = split_identity_blob(blob)?;
    Ok((
        encode_pem("CERTIFICATE", &cert_der),
        encode_pem("PRIVATE KEY", &key_der),
    ))
}

/// 拆开身份 blob。格式不对时失败，避免把坏材料当成新身份。
fn split_identity_blob(blob: &[u8]) -> Result<(Vec<u8>, Vec<u8>), FfiError> {
    if blob.len() < 12 || &blob[..8] != b"BEAMID01" {
        return Err(FfiError::ConnectFailed {
            reason: "身份材料格式无法识别".to_string(),
        });
    }
    let len = u32::from_be_bytes([blob[8], blob[9], blob[10], blob[11]]) as usize;
    let cert_end = 12usize
        .checked_add(len)
        .ok_or_else(|| FfiError::ConnectFailed {
            reason: "身份证书长度溢出".to_string(),
        })?;
    if blob.len() <= cert_end {
        return Err(FfiError::ConnectFailed {
            reason: "身份材料缺少私钥".to_string(),
        });
    }
    Ok((blob[12..cert_end].to_vec(), blob[cert_end..].to_vec()))
}

/// 编成带 64 列换行的 PEM。
fn encode_pem(label: &str, der: &[u8]) -> String {
    let body = encode_b64(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap_or(""));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// 取出指定标签的 PEM 正文并做 Base64 解码。
fn decode_pem(pem: &str, label: &str) -> Result<Vec<u8>, FfiError> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin).ok_or_else(|| FfiError::ConnectFailed {
        reason: format!("PEM 缺少 {begin}"),
    })?;
    let body_start = start + begin.len();
    let end_at = pem[body_start..]
        .find(&end)
        .ok_or_else(|| FfiError::ConnectFailed {
            reason: format!("PEM 缺少 {end}"),
        })?
        + body_start;
    let filtered: String = pem[body_start..end_at]
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    decode_b64(&filtered).map_err(|_| FfiError::ConnectFailed {
        reason: format!("{label} PEM 不是合法的 Base64"),
    })
}

/// 标准 Base64（带 `=` 填充）。
fn encode_b64(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= data.len() {
        let n = (u32::from(data[index]) << 16)
            | (u32::from(data[index + 1]) << 8)
            | u32::from(data[index + 2]);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        index += 3;
    }
    let rest = data.len() - index;
    if rest == 1 {
        let n = u32::from(data[index]) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rest == 2 {
        let n = (u32::from(data[index]) << 16) | (u32::from(data[index + 1]) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

/// 解码标准 Base64。长度不是 4 的倍数或含非法字符时失败。
fn decode_b64(input: &str) -> Result<Vec<u8>, ()> {
    fn value(byte: u8) -> Result<u8, ()> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(()),
        }
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err(());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().rev().take_while(|byte| **byte == b'=').count();
        if pad > 2 {
            return Err(());
        }
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        let c = if pad == 2 { 0 } else { value(chunk[2])? };
        let d = if pad >= 1 { 0 } else { value(chunk[3])? };
        let n = (u32::from(a) << 18) | (u32::from(b) << 12) | (u32::from(c) << 6) | u32::from(d);
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::mpsc;

    use beam_proto::{ControlMsg, EncodedFrame};
    use beam_session::{
        ControlChannel, PendingTransport, SessionError, Transport, TransportFactory,
    };

    struct NoopSink;
    impl FrameSink for NoopSink {
        fn on_frame(&mut self, _data: &[u8], _pts_us: u64, _capture_ts_us: u64, _key: bool) {}
        fn on_event(&mut self, _event: SessionEvent) {}
    }

    /// 记录帧与事件的 sink（测试用）。
    struct RecordingSink {
        frames: mpsc::Sender<(Vec<u8>, u64, u64, bool)>,
        events: mpsc::Sender<SessionEvent>,
    }

    impl FrameSink for RecordingSink {
        fn on_frame(&mut self, data: &[u8], pts_us: u64, capture_ts_us: u64, key: bool) {
            let _ = self
                .frames
                .send((data.to_vec(), pts_us, capture_ts_us, key));
        }
        fn on_event(&mut self, event: SessionEvent) {
            let _ = self.events.send(event);
        }
    }

    /// 可脚本化的假传输：控制消息进队列，发出的控制消息 / 输入事件进共享日志。
    struct FakeTransport {
        inbound: VecDeque<Result<ControlMsg, SessionError>>,
        sent: Arc<Mutex<Vec<ControlMsg>>>,
        inputs: Arc<Mutex<Vec<beam_proto::InputEvent>>>,
        frames: VecDeque<EncodedFrame>,
    }

    impl FakeTransport {
        fn new() -> Self {
            Self {
                inbound: VecDeque::new(),
                sent: Arc::new(Mutex::new(Vec::new())),
                inputs: Arc::new(Mutex::new(Vec::new())),
                frames: VecDeque::new(),
            }
        }
    }

    impl ControlChannel for FakeTransport {
        fn send_control(&mut self, msg: ControlMsg) -> Result<(), SessionError> {
            self.sent.lock().expect("锁").push(msg);
            Ok(())
        }

        fn recv_control(&mut self) -> Option<Result<ControlMsg, SessionError>> {
            self.inbound.pop_front()
        }
    }

    impl Transport for FakeTransport {
        fn send_frame(&mut self, _f: EncodedFrame) -> Result<(), SessionError> {
            Ok(())
        }

        fn send_input(&mut self, ev: beam_proto::InputEvent) -> Result<(), SessionError> {
            self.inputs.lock().expect("锁").push(ev);
            Ok(())
        }

        fn recv_frame(&mut self) -> Option<Result<EncodedFrame, SessionError>> {
            self.frames.pop_front().map(Ok)
        }
    }

    /// 假传输工厂：把一个写好的假传输交给会话层。
    struct FakeFactory {
        transport: Option<Box<dyn Transport>>,
    }

    impl TransportFactory for FakeFactory {
        fn start_connect(&mut self) -> Box<dyn PendingTransport> {
            let transport = self
                .transport
                .take()
                .unwrap_or_else(|| Box::new(FakeTransport::new()));
            Box::new(beam_session::ScriptedPending::ok(transport))
        }
    }

    fn peer() -> PeerInfo {
        PeerInfo {
            host: "192.168.1.10".into(),
            port: 4827,
            fingerprint: String::new(),
        }
    }

    /// 一条标准的 `HelloAck`。
    fn hello_ack() -> ControlMsg {
        ControlMsg::HelloAck {
            agreed: beam_proto::Agreed {
                codec: beam_proto::CodecKind::H264,
                width: 1920,
                height: 1080,
                fps: 60,
                features: 0,
            },
        }
    }

    #[test]
    fn new_client_works() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        assert_eq!(client.config().platform, "");
    }

    #[test]
    fn pair_qr_parses_payload() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let fp = Fingerprint::from_bytes([0xAB; 32]);
        let payload = PairPayload {
            host: "192.168.1.10".into(),
            port: 4827,
            fingerprint: fp,
            token: "tok".into(),
        };
        let peer = client.pair_qr(&payload.to_uri()).expect("应当能解析");
        assert_eq!(peer.host, "192.168.1.10");
        assert_eq!(peer.port, 4827);
        assert_eq!(peer.fingerprint, fp.to_hex());
    }

    #[test]
    fn pair_qr_rejects_garbage() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let err = client.pair_qr("not a uri").expect_err("必须失败");
        assert_eq!(err.code(), 14001);
    }

    #[test]
    fn pair_pin_validates_length() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let peer = PeerInfo {
            host: "127.0.0.1".into(),
            port: 4827,
            fingerprint: String::new(),
        };
        let err = client.pair_pin(&peer, "1").expect_err("PIN 太短必须失败");
        assert_eq!(err.code(), 14002);
    }

    /// §3.9：串流配置必须**真的**进入会话，而不是被丢掉。
    #[test]
    fn connect_uses_the_given_stream_config() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let cfg = StreamConfig {
            width: 1280,
            height: 720,
            fps: 90,
            bitrate_bps: 12_000_000,
            codec: beam_proto::CodecKind::Hevc,
            audio_enabled: true,
            features: 0,
        };
        let transport = FakeTransport::new();
        let sent = Arc::clone(&transport.sent);
        let handle = client
            .connect_with_transport(
                peer(),
                cfg.clone(),
                Box::new(NoopSink),
                Box::new(FakeFactory {
                    transport: Some(Box::new(transport)),
                }),
            )
            .expect("应当能连上");

        assert_eq!(handle.config(), cfg, "串流配置必须原样进入会话");
        assert_eq!(
            handle.state(),
            beam_session::SessionState::Negotiating,
            "连上传输后必须推进到能力协商"
        );

        // 能力集也必须由这份配置推导（§3.1 `Caps`）。
        let log = sent.lock().expect("锁").clone();
        let caps = log
            .iter()
            .find_map(|m| match m {
                ControlMsg::Hello(hello) => Some(hello.caps.clone()),
                _ => None,
            })
            .expect("连接后必须发出 Hello");
        assert_eq!(caps.max_fps, 90);
        assert_eq!(caps.max_res.width, 1280);
        assert_eq!(caps.max_res.height, 720);
        assert_eq!(caps.codecs, vec![beam_proto::CodecKind::Hevc]);

        handle.stop();
    }

    /// T-A1：Kotlin 提交的输入事件必须经会话 `pump` 真的走到
    /// `Transport::send_input`，而不是停在队列里。
    #[test]
    fn submitted_input_reaches_transport_on_pump() {
        use beam_proto::{InputEvent, KeyAction};

        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let mut transport = FakeTransport::new();
        transport.inbound.push_back(Ok(hello_ack()));
        let inputs = Arc::clone(&transport.inputs);
        let session = client
            .connect_with_transport(
                peer(),
                StreamConfig::default(),
                Box::new(NoopSink),
                Box::new(FakeFactory {
                    transport: Some(Box::new(transport)),
                }),
            )
            .expect("应当能连上");

        // 等会话进入串流态（`pump_input` 只在 `Streaming` 时回传输入）。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while session.state() != beam_session::SessionState::Streaming
            && std::time::Instant::now() < deadline
        {
            let _ = session.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(session.state(), beam_session::SessionState::Streaming);

        let event = InputEvent::Key {
            code: 0x04,
            action: KeyAction::Down,
        };
        session.send_input(event.clone());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while inputs.lock().expect("锁").is_empty() && std::time::Instant::now() < deadline {
            let _ = session.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            *inputs.lock().expect("锁"),
            vec![event],
            "提交的输入事件必须原样送到 Transport::send_input"
        );

        session.stop();
    }

    /// T-A1 / T-A2：`FfiSession` 的请求 IDR 与配置更新必须真的下发控制消息。
    #[test]
    fn ffi_session_control_methods_reach_transport() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let transport = FakeTransport::new();
        let sent = Arc::clone(&transport.sent);
        let session = client
            .connect_with_transport(
                peer(),
                StreamConfig::default(),
                Box::new(NoopSink),
                Box::new(FakeFactory {
                    transport: Some(Box::new(transport)),
                }),
            )
            .expect("应当能连上");

        session.request_idr().expect("应当能请求 IDR");
        session
            .update(StreamConfig {
                fps: 144,
                ..StreamConfig::default()
            })
            .expect("应当能更新配置");

        let log = sent.lock().expect("锁").clone();
        assert!(
            log.iter().any(|m| matches!(m, ControlMsg::RequestIdr)),
            "request_idr 必须发出 ControlMsg::RequestIdr"
        );
        assert!(
            log.iter()
                .any(|m| matches!(m, ControlMsg::StreamConfig(cfg) if cfg.fps == 144)),
            "update 必须发出 ControlMsg::StreamConfig"
        );

        session.stop();
    }

    /// §3.8 输入队列：有界、丢最旧、跨线程共享。
    #[test]
    fn ffi_input_queue_is_bounded_and_shared() {
        let queue = FfiInputQueue::new();
        let clone = queue.clone();
        for i in 0..(INPUT_QUEUE_CAPACITY + 2) {
            clone.submit(beam_proto::InputEvent::MouseMove { x: i as i32, y: 0 });
        }
        assert_eq!(queue.len(), INPUT_QUEUE_CAPACITY);
        assert_eq!(queue.dropped(), 2);
        // 最旧的两条被丢掉了。
        assert_eq!(
            queue.poll_event(),
            Some(beam_proto::InputEvent::MouseMove { x: 2, y: 0 })
        );
        assert!(!queue.is_empty());
        assert_eq!(queue.len(), INPUT_QUEUE_CAPACITY - 1);
    }

    /// `FrameSink::on_frame` 必须真的被调用，且参数原样送达。
    #[test]
    fn sink_receives_frames() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let (frame_tx, frame_rx) = mpsc::channel();
        let (event_tx, _event_rx) = mpsc::channel();
        let sink = RecordingSink {
            frames: frame_tx,
            events: event_tx,
        };

        let mut transport = FakeTransport::new();
        transport.inbound.push_back(Ok(hello_ack()));
        transport.frames.push_back(EncodedFrame {
            frame_id: 7,
            pts_us: 1_000,
            capture_ts_us: 900,
            is_key: true,
            slices: vec![bytes::Bytes::from_static(b"fake-frame")],
        });

        let handle = client
            .connect_with_transport(
                peer(),
                StreamConfig::default(),
                Box::new(sink),
                Box::new(FakeFactory {
                    transport: Some(Box::new(transport)),
                }),
            )
            .expect("应当能连上");

        let (data, pts_us, capture_ts_us, key) = frame_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("必须回调帧");
        assert_eq!(data, b"fake-frame", "帧数据必须原样送达");
        assert_eq!(pts_us, 1_000);
        assert_eq!(capture_ts_us, 900);
        assert!(key, "关键帧标记必须原样送达");

        handle.stop();
    }

    /// `FrameSink::on_event` 必须真的被调用（会话事件经它转给 Kotlin）。
    #[test]
    fn sink_receives_events() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let (frame_tx, _frame_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let sink = RecordingSink {
            frames: frame_tx,
            events: event_tx,
        };

        let mut transport = FakeTransport::new();
        transport.inbound.push_back(Ok(hello_ack()));

        let handle = client
            .connect_with_transport(
                peer(),
                StreamConfig::default(),
                Box::new(sink),
                Box::new(FakeFactory {
                    transport: Some(Box::new(transport)),
                }),
            )
            .expect("应当能连上");

        // 事件是异步到达的：等到「能力协商完成」这一条为止。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut negotiated = None;
        while std::time::Instant::now() < deadline {
            match event_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(SessionEvent::Negotiated { config }) => {
                    negotiated = Some(config);
                    break;
                }
                Ok(_) => continue,
                Err(_) => continue,
            }
        }
        let config = negotiated.expect("必须回调协商事件");
        assert_eq!(config.width, 1920);
        assert_eq!(config.height, 1080);

        handle.stop();
    }

    /// 指纹非法时必须在**握手之前**失败（身份不明不握手，§3.3）。
    #[test]
    fn connect_rejects_invalid_fingerprint() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let peer = PeerInfo {
            host: "127.0.0.1".into(),
            port: 4827,
            fingerprint: "zz".into(),
        };
        let err = client
            .connect(peer, StreamConfig::default(), Box::new(NoopSink))
            .expect_err("非法指纹必须失败");
        assert_eq!(err.code(), 14003);
    }

    #[test]
    fn event_bridge_forwards() {
        let mut bridge = EventBridge::new(NoopSink);
        bridge.forward_frame(&[1, 2, 3], 1, 2, true);
        bridge.forward_event(SessionEvent::Closed);
    }

    #[test]
    fn identity_pem_round_trip_keeps_fingerprint() {
        let client = BeamClient::new(ClientConfig::default()).expect("应当能创建");
        let (cert, key) = client.identity_pem();
        assert!(cert.contains("BEGIN CERTIFICATE"));
        assert!(key.contains("BEGIN PRIVATE KEY"));
        let fingerprint = client.identity().fingerprint().to_hex();
        let debug = format!("{client:?}");
        assert!(!debug.contains("PRIVATE KEY"), "日志不得带出私钥");

        let restored = BeamClient::new(ClientConfig {
            identity_cert_pem: Some(cert.clone()),
            identity_key_pem: Some(key.clone()),
            ..ClientConfig::default()
        })
        .expect("应当能还原身份");
        assert_eq!(restored.identity().fingerprint().to_hex(), fingerprint);
        assert_eq!(restored.identity_pem(), (cert, key));
    }

    #[test]
    fn half_identity_material_is_rejected() {
        let err = BeamClient::new(ClientConfig {
            identity_cert_pem: Some(
                "-----BEGIN CERTIFICATE-----\nYQ==\n-----END CERTIFICATE-----\n".into(),
            ),
            ..ClientConfig::default()
        })
        .expect_err("只给证书必须失败");
        assert_eq!(err.code(), 14003);
    }

    #[test]
    fn client_config_debug_redacts_pem() {
        let config = ClientConfig {
            identity_cert_pem: Some("SECRET-CERT".into()),
            identity_key_pem: Some("SECRET-KEY".into()),
            ..ClientConfig::default()
        };
        let text = format!("{config:?}");
        assert!(!text.contains("SECRET"));
        assert!(text.contains("<redacted>"));
    }

    #[test]
    fn trust_preload_add_and_remove() {
        let fp = "ab".repeat(32);
        let client = BeamClient::new(ClientConfig {
            platform: "android".into(),
            trusted_fingerprints: vec!["  ".into(), fp.clone()],
            ..ClientConfig::default()
        })
        .expect("合法指纹应当能预载");
        let parsed = Fingerprint::from_hex(&fp).expect("指纹");
        assert!(client.trust_store().is_trusted(&parsed));

        assert!(client.remove_trusted_fingerprint(&fp));
        assert!(!client.trust_store().is_trusted(&parsed));
        assert!(!client.remove_trusted_fingerprint(&fp));
        assert!(!client.remove_trusted_fingerprint("zz"));

        client
            .add_trusted_fingerprint(&fp, "客厅", "windows")
            .expect("应当能写入");
        let peer = client
            .trust_store()
            .get(&parsed)
            .expect("写入后必须能查到")
            .clone();
        assert_eq!(peer.name, "客厅");
        assert_eq!(peer.platform, "windows");

        let err = client
            .add_trusted_fingerprint("9F2AC0D1", "", "")
            .expect_err("短指纹必须拒绝");
        assert_eq!(err.code(), 14001);
    }

    #[test]
    fn invalid_preloaded_fingerprint_fails_new() {
        let err = BeamClient::new(ClientConfig {
            trusted_fingerprints: vec!["9F2AC0D1".into()],
            ..ClientConfig::default()
        })
        .expect_err("预载短指纹必须失败");
        assert_eq!(err.code(), 14001);
    }

    #[test]
    fn opus_decoder_rejects_zero_rate() {
        let err = OpusDecoder::new(0, 2).expect_err("采样率为 0 必须失败");
        assert_eq!(err.code(), 14001);
    }

    #[cfg(not(feature = "opus-decode"))]
    #[test]
    fn opus_decode_without_feature_is_unsupported() {
        let decoder = OpusDecoder::new(48_000, 2).expect("关闭 feature 时仍应能构造");
        let err = decoder
            .decode_frame(&[0x00])
            .expect_err("未启用解码必须失败");
        assert_eq!(err.code(), 14005);
        assert_eq!(err.code_str(), "E14005");
    }
}
