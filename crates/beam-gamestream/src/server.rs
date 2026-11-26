//! 无 IO 的 GameStream 协议路由器。
//!
//! [`GameStreamRouter`] 把 HTTP XML 控制端点、PIN 配对状态机、
//! 活动串流会话表与 RTSP/SDP 握手整合到一起，但不做任何真实网络 IO：
//! 上层收到字节后调用 [`GameStreamRouter::handle_http_request`] 或
//! [`GameStreamRouter::handle_rtsp_request`]，再把返回值写回连接即可。
//!
//! 这一设计让完整状态流转可以在纯单元测试中覆盖，也避免把协议语义
//! 泄漏到网络层。

use std::collections::BTreeMap;

use beam_proto::caps::StreamConfig;

use crate::capability::GameStreamCompat;
use crate::error::GameStreamError;
use crate::pair::GameStreamPairing;
use crate::rtsp::{build_describe_sdp, parse_sdp, RtspMethod, RtspRequest, RtspResponse};
use crate::xml::{
    applist_xml, cancel_xml, error_xml, launch_xml, pair_xml, parse_query, serverinfo_xml,
    AppEntry, ServerInfo,
};

/// HTTP XML 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpXmlResponse {
    /// HTTP 状态码。
    pub status_code: u16,
    /// XML 响应体。
    pub body: String,
}

impl HttpXmlResponse {
    /// 用状态码与响应体构造。
    pub fn new(status_code: u16, body: impl Into<String>) -> Self {
        Self {
            status_code,
            body: body.into(),
        }
    }

    /// `200 OK`。
    pub fn ok(body: impl Into<String>) -> Self {
        Self::new(200, body)
    }

    /// 错误响应；`message` 会被转义后写入 `status_message`。
    pub fn error(status_code: u16, message: impl AsRef<str>) -> Self {
        Self::new(status_code, error_xml(status_code, message.as_ref()))
    }

    /// 是否成功（2xx）。
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status_code)
    }
}

/// 活动的 GameStream 串流会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSession {
    /// 会话 ID。
    pub session_id: String,
    /// 应用 ID。
    pub app_id: u32,
    /// 发起会话的客户端唯一 ID。
    pub client_unique_id: String,
    /// 客户端应连接的 RTSP URL。
    pub rtsp_url: String,
}

/// RTSP 生命周期中的临时会话状态。
#[derive(Debug, Clone)]
struct RtspSession {
    id: String,
    config: Option<StreamConfig>,
    announced: bool,
}

/// GameStream 兼容层协议路由器。
#[derive(Debug)]
pub struct GameStreamRouter {
    compat: GameStreamCompat,
    info: ServerInfo,
    apps: Vec<AppEntry>,
    pairing: GameStreamPairing,
    sessions: BTreeMap<String, ActiveSession>,
    next_session: u64,
    rtsp: Option<RtspSession>,
    server_cert: String,
}

impl GameStreamRouter {
    /// 用能力集、主机信息与应用列表构造路由器。
    ///
    /// 兼容层默认是否启用由传入的 [`GameStreamCompat`] 决定。
    pub fn new(compat: GameStreamCompat, info: ServerInfo, apps: Vec<AppEntry>) -> Self {
        Self {
            compat,
            info,
            apps,
            pairing: GameStreamPairing::new(),
            sessions: BTreeMap::new(),
            next_session: 1,
            rtsp: None,
            server_cert: String::new(),
        }
    }

    /// 设置 `/pair` 响应中的主机明文证书（链式调用）。
    pub fn with_server_cert(mut self, cert_hex: impl Into<String>) -> Self {
        self.server_cert = cert_hex.into();
        self
    }

    /// 更新主机明文证书。
    pub fn set_server_cert(&mut self, cert_hex: impl Into<String>) {
        self.server_cert = cert_hex.into();
    }

    /// 兼容层入口。
    pub fn compat(&self) -> &GameStreamCompat {
        &self.compat
    }

    /// 兼容层入口（可变）。
    pub fn compat_mut(&mut self) -> &mut GameStreamCompat {
        &mut self.compat
    }

    /// 主机信息。
    pub fn info(&self) -> &ServerInfo {
        &self.info
    }

    /// 主机信息（可变）。
    pub fn info_mut(&mut self) -> &mut ServerInfo {
        &mut self.info
    }

    /// 应用列表。
    pub fn apps(&self) -> &[AppEntry] {
        &self.apps
    }

    /// 应用列表（可变）。
    pub fn apps_mut(&mut self) -> &mut Vec<AppEntry> {
        &mut self.apps
    }

    /// 配对状态机。
    pub fn pairing(&self) -> &GameStreamPairing {
        &self.pairing
    }

    /// 配对状态机（可变）。
    pub fn pairing_mut(&mut self) -> &mut GameStreamPairing {
        &mut self.pairing
    }

    /// 当前活动会话快照。
    pub fn sessions(&self) -> Vec<&ActiveSession> {
        self.sessions.values().collect()
    }

    /// 按 ID 查询活动会话。
    pub fn session(&self, session_id: &str) -> Option<&ActiveSession> {
        self.sessions.get(session_id)
    }

    /// 处理一条 HTTP 控制请求（路径 + 查询串）。
    ///
    /// 未启用兼容层时返回 `E15006`；`/launch`、`/resume` 在未配对时
    /// 返回 401 XML。
    pub fn handle_http_request(&mut self, path_and_query: &str) -> HttpXmlResponse {
        let (path, query) = parse_query(path_and_query);
        if !self.compat.enabled() {
            return error_response(503, &GameStreamError::Disabled);
        }

        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        match path {
            "/serverinfo" => HttpXmlResponse::ok(serverinfo_xml(&self.info)),
            "/applist" => HttpXmlResponse::ok(applist_xml(&self.apps)),
            "/pair" => self.handle_pair(&query),
            "/unpair" => self.handle_unpair(&query),
            "/launch" => self.handle_launch(&query, false),
            "/resume" => self.handle_launch(&query, true),
            "/cancel" => self.handle_cancel(&query),
            other => HttpXmlResponse::error(404, format!("未知端点: {other}")),
        }
    }

    /// 处理一条 RTSP 请求。
    ///
    /// 返回响应与需要上层应用的协商结果；`ANNOUNCE` 与 `PLAY` 会返回
    /// `Some(StreamConfig)`，其余方法返回 `None`。
    pub fn handle_rtsp_request(
        &mut self,
        req: &RtspRequest,
    ) -> Result<(RtspResponse, Option<StreamConfig>), GameStreamError> {
        if !self.compat.enabled() {
            return Err(GameStreamError::Disabled);
        }
        if self.pairing.paired_count() == 0 {
            return Err(GameStreamError::PairingError {
                reason: "RTSP 握手前必须先完成配对".to_string(),
            });
        }

        match req.method {
            RtspMethod::Options => {
                let mut response = RtspResponse::ok(req.cseq);
                response.headers.insert(
                    "Public".to_string(),
                    "OPTIONS, DESCRIBE, SETUP, ANNOUNCE, PLAY, TEARDOWN".to_string(),
                );
                Ok((response, None))
            }
            RtspMethod::Describe => {
                let mut response = RtspResponse::ok(req.cseq);
                response
                    .headers
                    .insert("Content-Type".to_string(), "application/sdp".to_string());
                response
                    .headers
                    .insert("Content-Base".to_string(), req.url.clone());
                response.body = build_describe_sdp(self.compat.caps());
                Ok((response, None))
            }
            RtspMethod::Setup => {
                let session_id = self.ensure_rtsp_session();
                let transport = req
                    .header("Transport")
                    .unwrap_or("RTP/AVP/UDP;unicast;client_port=5000-5001")
                    .to_string();
                let mut response = RtspResponse::ok(req.cseq);
                response
                    .headers
                    .insert("Session".to_string(), format!("{session_id};timeout=60"));
                response.headers.insert("Transport".to_string(), transport);
                Ok((response, None))
            }
            RtspMethod::Announce => {
                let sdp = parse_sdp(&req.body)?;
                let config = sdp.to_stream_config(&self.compat)?;
                let session_id = self.ensure_rtsp_session();
                if let Some(session) = self.rtsp.as_mut() {
                    session.config = Some(config.clone());
                    session.announced = true;
                }
                let mut response = RtspResponse::ok(req.cseq);
                response.headers.insert("Session".to_string(), session_id);
                Ok((response, Some(config)))
            }
            RtspMethod::Play => {
                let (session_id, config) = self.play_config()?;
                let mut response = RtspResponse::ok(req.cseq);
                response.headers.insert("Session".to_string(), session_id);
                response.headers.insert(
                    "RTP-Info".to_string(),
                    "url=trackID=0;seq=0;rtptime=0".to_string(),
                );
                Ok((response, Some(config)))
            }
            RtspMethod::Teardown => {
                let session = self
                    .rtsp
                    .take()
                    .ok_or_else(|| GameStreamError::SessionNotFound {
                        session_id: "rtsp".to_string(),
                    })?;
                let mut response = RtspResponse::ok(req.cseq);
                response.headers.insert("Session".to_string(), session.id);
                Ok((response, None))
            }
        }
    }

    /// `/pair`：提交客户端证书或挑战应答。
    fn handle_pair(&mut self, query: &BTreeMap<String, String>) -> HttpXmlResponse {
        let unique_id = match first_query(query, &["uniqueid", "unique_id"]) {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => return HttpXmlResponse::error(400, "缺少 uniqueid"),
        };

        if self.pairing.is_paired(&unique_id) {
            return HttpXmlResponse::ok(pair_xml(true, self.cert_option(), None, None));
        }

        if let Some(response) = first_query(
            query,
            &["clientchallengeresponse", "challengeresponse", "response"],
        ) {
            return match self.pairing.on_challenge_response(&unique_id, response) {
                Ok(_) => {
                    self.info.pair_status = 1;
                    HttpXmlResponse::ok(pair_xml(true, self.cert_option(), None, None))
                }
                Err(err) => error_response(401, &err),
            };
        }

        if let Some(cert) = first_query(query, &["clientcert", "clientcertificate", "plaincert"]) {
            return match self.pairing.on_client_cert(&unique_id, cert) {
                Ok(challenge) => {
                    HttpXmlResponse::ok(pair_xml(false, self.cert_option(), Some(&challenge), None))
                }
                Err(err) => error_response(400, &err),
            };
        }

        HttpXmlResponse::error(400, "缺少 clientcert 或 clientchallengeresponse")
    }

    /// `/unpair`：撤销客户端配对并清理其会话。
    fn handle_unpair(&mut self, query: &BTreeMap<String, String>) -> HttpXmlResponse {
        let unique_id = match first_query(query, &["uniqueid", "unique_id"]) {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => return HttpXmlResponse::error(400, "缺少 uniqueid"),
        };

        if !self.pairing.unpair(&unique_id) {
            return error_response(
                404,
                &GameStreamError::PairingError {
                    reason: "客户端未配对".to_string(),
                },
            );
        }
        self.sessions
            .retain(|_, session| session.client_unique_id.as_str() != unique_id.as_str());
        if self.pairing.paired_count() == 0 {
            self.info.pair_status = 0;
        }
        if self
            .rtsp
            .as_ref()
            .is_some_and(|session| !self.sessions.contains_key(&session.id))
        {
            self.rtsp = None;
        }
        HttpXmlResponse::ok(cancel_xml())
    }

    /// `/launch` 与 `/resume`。
    fn handle_launch(&mut self, query: &BTreeMap<String, String>, resume: bool) -> HttpXmlResponse {
        let unique_id = match first_query(query, &["uniqueid", "unique_id"]) {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => return HttpXmlResponse::error(400, "缺少 uniqueid"),
        };
        if !self.pairing.is_paired(&unique_id) {
            return error_response(
                401,
                &GameStreamError::PairingError {
                    reason: "客户端尚未配对".to_string(),
                },
            );
        }

        if resume {
            let session_id = match first_query(query, &["sessionid", "session"]) {
                Some(value) if !value.is_empty() => value,
                _ => return HttpXmlResponse::error(400, "缺少 sessionid"),
            };
            return match self.sessions.get(session_id) {
                Some(session) if session.client_unique_id.as_str() == unique_id.as_str() => {
                    HttpXmlResponse::ok(launch_xml(&session.rtsp_url))
                }
                Some(_) => HttpXmlResponse::error(403, "会话不属于该客户端"),
                None => error_response(
                    404,
                    &GameStreamError::SessionNotFound {
                        session_id: session_id.to_string(),
                    },
                ),
            };
        }

        let app_id = match first_query(query, &["appid", "app"]) {
            Some(value) => match value.parse::<u32>() {
                Ok(id) => id,
                Err(_) => return HttpXmlResponse::error(400, "appid 非法"),
            },
            None => return HttpXmlResponse::error(400, "缺少 appid"),
        };
        if !self.apps.iter().any(|app| app.id == app_id) {
            return HttpXmlResponse::error(404, "未知 appid");
        }

        let session_id = format!("session-{}", self.next_session);
        self.next_session = self.next_session.saturating_add(1);
        let rtsp_url = format!("rtsp://{}:48010/{}", self.info.local_ip, session_id);
        let session = ActiveSession {
            session_id,
            app_id,
            client_unique_id: unique_id,
            rtsp_url,
        };
        let body = launch_xml(&session.rtsp_url);
        self.sessions.insert(session.session_id.clone(), session);
        self.info.current_game = app_id;
        HttpXmlResponse::ok(body)
    }

    /// `/cancel`：结束活动会话。
    fn handle_cancel(&mut self, query: &BTreeMap<String, String>) -> HttpXmlResponse {
        let session_id = match first_query(query, &["sessionid", "session"]) {
            Some(value) if !value.is_empty() => value,
            _ => return HttpXmlResponse::error(400, "缺少 sessionid"),
        };

        match self.sessions.remove(session_id) {
            Some(session) => {
                if self.info.current_game == session.app_id {
                    self.info.current_game = 0;
                }
                if self
                    .rtsp
                    .as_ref()
                    .is_some_and(|rtsp| rtsp.id.as_str() == session.session_id.as_str())
                {
                    self.rtsp = None;
                }
                HttpXmlResponse::ok(cancel_xml())
            }
            None => error_response(
                404,
                &GameStreamError::SessionNotFound {
                    session_id: session_id.to_string(),
                },
            ),
        }
    }

    /// 保证存在 RTSP 临时会话，并返回其 ID。
    fn ensure_rtsp_session(&mut self) -> String {
        if let Some(session) = &self.rtsp {
            return session.id.clone();
        }
        let active_id = self
            .sessions
            .values()
            .next()
            .map(|session| session.session_id.clone());
        let id = match active_id {
            Some(id) => id,
            None => {
                let seq = self.next_session;
                self.next_session = self.next_session.saturating_add(1);
                format!("rtsp-{seq}")
            }
        };
        self.rtsp = Some(RtspSession {
            id: id.clone(),
            config: None,
            announced: false,
        });
        id
    }

    /// `PLAY` 前检查 `ANNOUNCE` 是否已完成。
    fn play_config(&self) -> Result<(String, StreamConfig), GameStreamError> {
        let session = self
            .rtsp
            .as_ref()
            .ok_or_else(|| GameStreamError::SessionNotFound {
                session_id: "rtsp".to_string(),
            })?;
        let config = session
            .config
            .clone()
            .filter(|_| session.announced)
            .ok_or_else(|| GameStreamError::MalformedPacket {
                reason: "PLAY 之前必须完成 ANNOUNCE".to_string(),
            })?;
        Ok((session.id.clone(), config))
    }

    /// 主机明文证书（未配置时为空）。
    fn cert_option(&self) -> Option<&str> {
        if self.server_cert.is_empty() {
            None
        } else {
            Some(self.server_cert.as_str())
        }
    }
}

/// 按多个候选名字查查询参数。
fn first_query<'a>(query: &'a BTreeMap<String, String>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| query.get(*name).map(String::as_str))
}

/// 构造携带错误码文案的 XML 错误响应。
fn error_response(status_code: u16, err: &GameStreamError) -> HttpXmlResponse {
    HttpXmlResponse::error(status_code, err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::GameStreamCompat;
    use crate::pair::challenge_response;
    use crate::rtsp::parse_rtsp_request;

    const CERT_HEX: &str = "3082010a";

    const RTSP_OPTIONS: &str = "OPTIONS rtsp://127.0.0.1:48010/ RTSP/1.0\r\nCSeq: 1\r\n\r\n";

    const RTSP_DESCRIBE: &str = "DESCRIBE rtsp://127.0.0.1:48010/ RTSP/1.0\r\nCSeq: 2\r\n\r\n";

    const RTSP_SETUP: &str = concat!(
        "SETUP rtsp://127.0.0.1:48010/ RTSP/1.0\r\n",
        "CSeq: 3\r\n",
        "Transport: RTP/AVP/UDP;unicast;client_port=5000-5001\r\n",
        "\r\n",
    );

    const RTSP_ANNOUNCE_BODY: &str = concat!(
        "v=0\r\n",
        "o=- 0 0 IN IP4 127.0.0.1\r\n",
        "s=Beam client\r\n",
        "t=0 0\r\n",
        "m=video 0 RTP/AVP 96\r\n",
        "a=rtpmap:96 H264/90000\r\n",
        "a=x-nv-video[0].clientViewportWd:1280\r\n",
        "a=x-nv-video[0].clientViewportHt:720\r\n",
        "a=x-nv-video[0].maxFPS:60\r\n",
        "a=x-nv-video[0].bitrate:10000\r\n",
        "m=audio 0 RTP/AVP 111\r\n",
        "a=rtpmap:111 OPUS/48000/2\r\n",
    );

    const RTSP_PLAY: &str = "PLAY rtsp://127.0.0.1:48010/ RTSP/1.0\r\nCSeq: 5\r\n\r\n";

    const RTSP_TEARDOWN: &str =
        "TEARDOWN rtsp://127.0.0.1:48010/ RTSP/1.0\r\nCSeq: 6\r\nSession: session-1\r\n\r\n";

    fn enabled_router() -> GameStreamRouter {
        let mut compat = GameStreamCompat::new();
        compat.enable();
        let info = ServerInfo::new("beam-host", "beam-uid", "127.0.0.1");
        let apps = vec![AppEntry::new(1, "Desktop & Tools <HD>").with_hdr(true)];
        GameStreamRouter::new(compat, info, apps).with_server_cert("3082010a")
    }

    fn tag_text(xml: &str, tag: &str) -> Option<String> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let start = xml.find(&open)? + open.len();
        let end = xml[start..].find(&close)? + start;
        Some(xml[start..end].to_string())
    }

    fn pair_client(router: &mut GameStreamRouter, unique_id: &str) {
        router.pairing_mut().start_pin("1234").expect("PIN");
        let response = router
            .handle_http_request(&format!("/pair?uniqueid={unique_id}&clientcert={CERT_HEX}"));
        assert_eq!(response.status_code, 200);
        let challenge = tag_text(&response.body, "challenge").expect("应有 challenge");
        let answer = challenge_response(&challenge, "1234");
        let response = router.handle_http_request(&format!(
            "/pair?uniqueid={unique_id}&clientchallengeresponse={answer}"
        ));
        assert_eq!(response.status_code, 200);
        assert!(response.body.contains("<paired>1</paired>"));
    }

    #[test]
    fn disabled_router_returns_e15006() {
        let mut router =
            GameStreamRouter::new(GameStreamCompat::new(), ServerInfo::default(), Vec::new());
        let response = router.handle_http_request("/serverinfo");
        assert_eq!(response.status_code, 503);
        assert!(response.body.contains("E15006"));
        assert!(response.body.starts_with("<?xml"));
    }

    #[test]
    fn unpaired_launch_is_401() {
        let mut router = enabled_router();
        let response = router.handle_http_request("/launch?uniqueid=dev1&appid=1");
        assert_eq!(response.status_code, 401);
        assert!(response.body.contains("E15003"));
    }

    #[test]
    fn pair_requires_pin_and_reports_errors() {
        let mut router = enabled_router();
        let response =
            router.handle_http_request(&format!("/pair?uniqueid=dev1&clientcert={CERT_HEX}"));
        assert_eq!(response.status_code, 400);
        assert!(response.body.contains("E15003"));

        let response = router.handle_http_request("/pair?uniqueid=dev1");
        assert_eq!(response.status_code, 400);
    }

    #[test]
    fn full_http_and_rtsp_lifecycle() {
        let mut router = enabled_router();

        let info = router.handle_http_request("/serverinfo");
        assert_eq!(info.status_code, 200);
        assert!(info.body.contains("<hostname>beam-host</hostname>"));
        assert_eq!(tag_text(&info.body, "PairStatus"), Some("0".to_string()));

        pair_client(&mut router, "dev1");
        let info = router.handle_http_request("/serverinfo");
        assert_eq!(tag_text(&info.body, "PairStatus"), Some("1".to_string()));

        let applist = router.handle_http_request("/applist");
        assert_eq!(applist.status_code, 200);
        assert!(applist
            .body
            .contains("<AppTitle>Desktop &amp; Tools &lt;HD&gt;</AppTitle>"));
        assert!(applist.body.contains("<IsHdrSupported>1</IsHdrSupported>"));

        let launch = router.handle_http_request("/launch?uniqueid=dev1&appid=1");
        assert_eq!(launch.status_code, 200);
        assert_eq!(tag_text(&launch.body, "gamesession"), Some("1".to_string()));
        let rtsp_url = tag_text(&launch.body, "sessionUrl0").expect("应有 RTSP URL");
        assert!(rtsp_url.starts_with("rtsp://127.0.0.1:48010/session-"));
        let session_id = router.sessions()[0].session_id.clone();

        let options = parse_rtsp_request(RTSP_OPTIONS).expect("OPTIONS");
        let (options_response, config) = router.handle_rtsp_request(&options).expect("OPTIONS");
        assert_eq!(options_response.status_code, 200);
        assert!(options_response.header("Public").is_some());
        assert!(config.is_none());

        let describe = parse_rtsp_request(RTSP_DESCRIBE).expect("DESCRIBE");
        let (describe_response, config) = router.handle_rtsp_request(&describe).expect("DESCRIBE");
        assert_eq!(describe_response.status_code, 200);
        assert_eq!(
            describe_response.header("content-type"),
            Some("application/sdp")
        );
        assert!(describe_response.body.contains("a=rtpmap:96 H264/90000"));
        assert!(describe_response.body.contains("a=rtpmap:97 H265/90000"));
        assert!(config.is_none());

        let setup = parse_rtsp_request(RTSP_SETUP).expect("SETUP");
        let (setup_response, config) = router.handle_rtsp_request(&setup).expect("SETUP");
        assert_eq!(setup_response.status_code, 200);
        assert!(setup_response.header("Session").is_some());
        assert!(config.is_none());

        let announce_raw = format!(
            concat!(
                "ANNOUNCE rtsp://127.0.0.1:48010/ RTSP/1.0\r\n",
                "CSeq: 4\r\n",
                "Content-Type: application/sdp\r\n",
                "\r\n",
                "{}",
            ),
            RTSP_ANNOUNCE_BODY
        );
        let announce = parse_rtsp_request(&announce_raw).expect("ANNOUNCE");
        let (announce_response, announced) =
            router.handle_rtsp_request(&announce).expect("ANNOUNCE");
        assert_eq!(announce_response.status_code, 200);
        let announced = announced.expect("ANNOUNCE 应产出配置");
        assert_eq!(announced.width, 1280);
        assert_eq!(announced.height, 720);
        assert_eq!(announced.fps, 60);
        assert_eq!(announced.bitrate_bps, 10_000_000);
        assert!(announced.audio_enabled);

        let play = parse_rtsp_request(RTSP_PLAY).expect("PLAY");
        let (play_response, playing) = router.handle_rtsp_request(&play).expect("PLAY");
        assert_eq!(play_response.status_code, 200);
        assert_eq!(playing.as_ref(), Some(&announced));

        let teardown = parse_rtsp_request(RTSP_TEARDOWN).expect("TEARDOWN");
        let (teardown_response, config) = router.handle_rtsp_request(&teardown).expect("TEARDOWN");
        assert_eq!(teardown_response.status_code, 200);
        assert!(config.is_none());

        let cancel = router.handle_http_request(&format!("/cancel?sessionid={session_id}"));
        assert_eq!(cancel.status_code, 200);
        assert!(router.sessions().is_empty());
        assert_eq!(router.info().current_game, 0);
    }

    #[test]
    fn resume_and_cancel_check_session_ownership() {
        let mut router = enabled_router();
        pair_client(&mut router, "dev1");
        let launch = router.handle_http_request("/launch?uniqueid=dev1&appid=1");
        assert_eq!(launch.status_code, 200);
        let session_id = router.sessions()[0].session_id.clone();

        let resume =
            router.handle_http_request(&format!("/resume?uniqueid=dev1&sessionid={session_id}"));
        assert_eq!(resume.status_code, 200);
        assert!(tag_text(&resume.body, "sessionUrl0").is_some());

        let missing = router.handle_http_request("/resume?uniqueid=dev1&sessionid=missing");
        assert_eq!(missing.status_code, 404);
        assert!(missing.body.contains("E15005"));

        let denied = router.handle_http_request("/cancel?sessionid=missing");
        assert_eq!(denied.status_code, 404);
        assert!(denied.body.contains("E15005"));
    }

    #[test]
    fn play_before_announce_is_rejected() {
        let mut router = enabled_router();
        pair_client(&mut router, "dev1");
        router.handle_http_request("/launch?uniqueid=dev1&appid=1");

        let setup = parse_rtsp_request(RTSP_SETUP).expect("SETUP");
        router.handle_rtsp_request(&setup).expect("SETUP");

        let play = parse_rtsp_request(RTSP_PLAY).expect("PLAY");
        let err = router
            .handle_rtsp_request(&play)
            .expect_err("未 ANNOUNCE 不能 PLAY");
        assert_eq!(err.code(), 15004);
    }

    #[test]
    fn rtsp_requires_pairing() {
        let mut router = enabled_router();
        let options = parse_rtsp_request(RTSP_OPTIONS).expect("OPTIONS");
        let err = router
            .handle_rtsp_request(&options)
            .expect_err("未配对不能 RTSP");
        assert_eq!(err.code(), 15003);
    }

    #[test]
    fn unpair_clears_pair_state_and_sessions() {
        let mut router = enabled_router();
        pair_client(&mut router, "dev1");
        router.handle_http_request("/launch?uniqueid=dev1&appid=1");
        assert!(!router.sessions().is_empty());

        let response = router.handle_http_request("/unpair?uniqueid=dev1");
        assert_eq!(response.status_code, 200);
        assert!(!router.pairing().is_paired("dev1"));
        assert!(router.sessions().is_empty());
        assert_eq!(router.info().pair_status, 0);
    }

    #[test]
    fn unknown_app_and_endpoint_are_errors() {
        let mut router = enabled_router();
        pair_client(&mut router, "dev1");

        let unknown_app = router.handle_http_request("/launch?uniqueid=dev1&appid=99");
        assert_eq!(unknown_app.status_code, 404);

        let unknown_endpoint = router.handle_http_request("/nope");
        assert_eq!(unknown_endpoint.status_code, 404);
        assert!(unknown_endpoint.body.contains("未知端点"));
    }

    #[test]
    fn response_helpers_are_consistent() {
        assert!(HttpXmlResponse::ok(cancel_xml()).is_ok());
        let err = HttpXmlResponse::error(400, "a<b");
        assert!(!err.is_ok());
        assert!(err.body.contains("status_message=\"a&lt;b\""));
    }
}
