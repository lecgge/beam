//! RTSP/1.0 握手报文与 SDP 能力协商。
//!
//! 只实现 GameStream 兼容层需要的最小方法集：
//! `OPTIONS`、`DESCRIBE`、`SETUP`、`ANNOUNCE`、`PLAY`、`TEARDOWN`。
//! SDP 解析既接受公开 GameStream 客户端常见的
//! `x-nv-video[0].clientViewportWd` 等属性，也接受简化的
//! `width` / `height` / `fps` / `bitrate` 属性。

use std::collections::BTreeMap;

use beam_proto::caps::{feature, Caps, CodecKind, Resolution, StreamConfig};

use crate::capability::{GameStreamCaps, GameStreamCompat};
use crate::error::GameStreamError;

/// SDP 允许的最大宽度。
const MAX_WIDTH: u16 = 7680;
/// SDP 允许的最大高度。
const MAX_HEIGHT: u16 = 4320;
/// SDP 允许的最大帧率。
const MAX_FPS: u32 = 240;
/// SDP 允许的最大码率（kbps）。
const MAX_BITRATE_KBPS: u32 = 1_000_000;

/// RTSP 方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RtspMethod {
    /// `OPTIONS`：查询支持的方法。
    Options,
    /// `DESCRIBE`：获取 SDP。
    Describe,
    /// `SETUP`：建立传输会话。
    Setup,
    /// `ANNOUNCE`：提交客户端 SDP。
    Announce,
    /// `PLAY`：开始串流。
    Play,
    /// `TEARDOWN`：结束串流。
    Teardown,
}

impl RtspMethod {
    /// 线上方法名。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Options => "OPTIONS",
            Self::Describe => "DESCRIBE",
            Self::Setup => "SETUP",
            Self::Announce => "ANNOUNCE",
            Self::Play => "PLAY",
            Self::Teardown => "TEARDOWN",
        }
    }

    /// 解析方法名（大小写不敏感）。
    pub fn parse(value: &str) -> Result<Self, GameStreamError> {
        match value.to_ascii_uppercase().as_str() {
            "OPTIONS" => Ok(Self::Options),
            "DESCRIBE" => Ok(Self::Describe),
            "SETUP" => Ok(Self::Setup),
            "ANNOUNCE" => Ok(Self::Announce),
            "PLAY" => Ok(Self::Play),
            "TEARDOWN" => Ok(Self::Teardown),
            _ => Err(GameStreamError::MalformedPacket {
                reason: format!("不支持的 RTSP 方法: {value}"),
            }),
        }
    }
}

impl std::fmt::Display for RtspMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 解析后的 RTSP 请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtspRequest {
    /// 方法。
    pub method: RtspMethod,
    /// 请求 URL。
    pub url: String,
    /// 协议版本（当前只接受 `RTSP/1.0`）。
    pub version: String,
    /// `CSeq` 序号。
    pub cseq: u32,
    /// 头字段，键统一小写。
    pub headers: BTreeMap<String, String>,
    /// 请求体（例如 `ANNOUNCE` 的 SDP）。
    pub body: String,
}

impl RtspRequest {
    /// 按名字（大小写不敏感）读取头字段。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// RTSP 响应。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtspResponse {
    /// 状态码。
    pub status_code: u16,
    /// 原因短语。
    pub reason: String,
    /// `CSeq` 序号。
    pub cseq: u32,
    /// 头字段。
    pub headers: BTreeMap<String, String>,
    /// 响应体（例如 `DESCRIBE` 的 SDP）。
    pub body: String,
}

impl RtspResponse {
    /// 构造响应。
    pub fn new(cseq: u32, status_code: u16, reason: impl Into<String>) -> Self {
        Self {
            status_code,
            reason: reason.into(),
            cseq,
            headers: BTreeMap::new(),
            body: String::new(),
        }
    }

    /// `200 OK`。
    pub fn ok(cseq: u32) -> Self {
        Self::new(cseq, 200, "OK")
    }

    /// 错误响应。
    pub fn error(cseq: u32, status_code: u16, reason: impl Into<String>) -> Self {
        Self::new(cseq, status_code, reason)
    }

    /// 按名字（大小写不敏感）读取头字段。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// 序列化为 RTSP/1.0 线格式。
    ///
    /// 自动补齐 `Content-Length`；头字段中的 CR/LF 会被替换为空格，
    /// 防止响应拆分注入。
    pub fn to_wire(&self) -> String {
        let mut out = String::new();
        out.push_str("RTSP/1.0 ");
        out.push_str(&self.status_code.to_string());
        out.push(' ');
        out.push_str(&sanitize_header(&self.reason));
        out.push_str("\r\n");
        out.push_str("CSeq: ");
        out.push_str(&self.cseq.to_string());
        out.push_str("\r\n");
        for (name, value) in &self.headers {
            if name.eq_ignore_ascii_case("cseq") || name.eq_ignore_ascii_case("content-length") {
                continue;
            }
            out.push_str(&sanitize_header(name));
            out.push_str(": ");
            out.push_str(&sanitize_header(value));
            out.push_str("\r\n");
        }
        out.push_str("Content-Length: ");
        out.push_str(&self.body.len().to_string());
        out.push_str("\r\n\r\n");
        out.push_str(&self.body);
        out
    }
}

/// 解析 RTSP/1.0 请求。
pub fn parse_rtsp_request(raw: &str) -> Result<RtspRequest, GameStreamError> {
    let normalized = raw.replace("\r\n", "\n");
    let (head, body) = match normalized.split_once("\n\n") {
        Some((head, body)) => (head, body),
        None => (normalized.as_str(), ""),
    };

    let mut lines = head.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| GameStreamError::MalformedPacket {
            reason: "RTSP 请求为空".to_string(),
        })?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| GameStreamError::MalformedPacket {
            reason: "RTSP 请求行缺少方法".to_string(),
        })?;
    let url = parts
        .next()
        .ok_or_else(|| GameStreamError::MalformedPacket {
            reason: "RTSP 请求行缺少 URL".to_string(),
        })?;
    let version = parts
        .next()
        .ok_or_else(|| GameStreamError::MalformedPacket {
            reason: "RTSP 请求行缺少版本".to_string(),
        })?;
    if parts.next().is_some() {
        return Err(GameStreamError::MalformedPacket {
            reason: "RTSP 请求行字段过多".to_string(),
        });
    }
    if version != "RTSP/1.0" {
        return Err(GameStreamError::MalformedPacket {
            reason: format!("不支持的 RTSP 版本: {version}"),
        });
    }
    if url.is_empty() {
        return Err(GameStreamError::MalformedPacket {
            reason: "RTSP URL 不能为空".to_string(),
        });
    }

    let mut headers = BTreeMap::new();
    let mut cseq = None;
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (name, value) =
            line.split_once(':')
                .ok_or_else(|| GameStreamError::MalformedPacket {
                    reason: format!("RTSP 头缺少冒号: {line}"),
                })?;
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(GameStreamError::MalformedPacket {
                reason: "RTSP 头名为空".to_string(),
            });
        }
        let value = value.trim().to_string();
        if name == "cseq" {
            cseq = Some(
                value
                    .parse::<u32>()
                    .map_err(|_| GameStreamError::MalformedPacket {
                        reason: format!("CSeq 非法: {value}"),
                    })?,
            );
        }
        headers.insert(name, value);
    }

    let cseq = cseq.ok_or_else(|| GameStreamError::MalformedPacket {
        reason: "RTSP 请求缺少 CSeq".to_string(),
    })?;
    let body = body.trim_end_matches(&['\r', '\n'][..]).to_string();

    Ok(RtspRequest {
        method: RtspMethod::parse(method)?,
        url: url.to_string(),
        version: version.to_string(),
        cseq,
        headers,
        body,
    })
}

/// 客户端 `ANNOUNCE` 中的 SDP 能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdpConfig {
    /// 画面宽。
    pub width: u16,
    /// 画面高。
    pub height: u16,
    /// 帧率。
    pub fps: u32,
    /// 码率，kbps。
    pub bitrate_kbps: u32,
    /// 视频编解码器。
    pub codec: CodecKind,
    /// 是否请求音频。
    pub audio_enabled: bool,
}

impl Default for SdpConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            codec: CodecKind::H264,
            audio_enabled: false,
        }
    }
}

impl SdpConfig {
    /// 转换为本仓库的 [`StreamConfig`]，并与主机能力协商。
    ///
    /// - 参数越界（宽/高/帧率/码率为 0 或超过合理上限）→ `E15002`；
    /// - 双方无公共编解码器 → `E15002`；
    /// - 主机能力较小时按 `GameStreamCompat::negotiate` 的规则收敛。
    pub fn to_stream_config(
        &self,
        compat: &GameStreamCompat,
    ) -> Result<StreamConfig, GameStreamError> {
        self.validate_ranges()?;

        let local = Caps {
            codecs: vec![self.codec],
            max_res: Resolution::new(self.width, self.height),
            max_fps: self.fps,
            features: if self.audio_enabled {
                feature::AUDIO
            } else {
                0
            },
        };
        let agreed =
            compat
                .negotiate(&local)
                .map_err(|code| GameStreamError::CapabilityIncompatible {
                    reason: format!("{code}: {}", crate::message(code)),
                })?;
        let codec = agreed.codecs.first().copied().unwrap_or(self.codec);
        let bitrate_bps = self.bitrate_kbps.checked_mul(1000).ok_or_else(|| {
            GameStreamError::CapabilityIncompatible {
                reason: format!("码率过大: {} kbps", self.bitrate_kbps),
            }
        })?;

        Ok(StreamConfig {
            width: agreed.max_res.width,
            height: agreed.max_res.height,
            fps: agreed.max_fps,
            bitrate_bps,
            codec,
            audio_enabled: self.audio_enabled && agreed.has_feature(feature::AUDIO),
            features: agreed.features,
        })
    }

    /// 检查绝对范围（不检查主机能力，主机能力由协商收敛）。
    fn validate_ranges(&self) -> Result<(), GameStreamError> {
        let valid = (16..=MAX_WIDTH).contains(&self.width)
            && (16..=MAX_HEIGHT).contains(&self.height)
            && (1..=MAX_FPS).contains(&self.fps)
            && (1..=MAX_BITRATE_KBPS).contains(&self.bitrate_kbps);
        if valid {
            Ok(())
        } else {
            Err(GameStreamError::CapabilityIncompatible {
                reason: format!(
                    "SDP 参数越界: {}x{}@{} {} kbps",
                    self.width, self.height, self.fps, self.bitrate_kbps
                ),
            })
        }
    }
}

/// 解析 `ANNOUNCE` 请求体中的 SDP。
pub fn parse_sdp(body: &str) -> Result<SdpConfig, GameStreamError> {
    if body.trim().is_empty() {
        return Err(GameStreamError::MalformedPacket {
            reason: "SDP 为空".to_string(),
        });
    }

    let mut config = SdpConfig::default();
    let mut saw_video = false;
    let mut has_codec = false;
    let mut audio = false;

    for line in body.lines() {
        let line = line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attribute) = line.strip_prefix("a=") {
            if let Some((name, value)) = attribute.split_once(':') {
                let name = name.trim();
                let value = value.trim();
                let lower = name.to_ascii_lowercase();
                if lower == "rtpmap" {
                    if let Some(codec) = codec_from_rtpmap(value) {
                        config.codec = codec;
                        has_codec = true;
                    } else if value.to_ascii_lowercase().contains("opus") {
                        audio = true;
                    }
                } else if (lower == "audio" || lower.starts_with("x-nv-audio")) && value != "0" {
                    audio = true;
                } else if lower.ends_with("clientviewportwd") || lower == "width" {
                    config.width = parse_u16(value, "clientViewportWd")?;
                } else if lower.ends_with("clientviewportht") || lower == "height" {
                    config.height = parse_u16(value, "clientViewportHt")?;
                } else if lower.ends_with("maxfps") || lower == "fps" {
                    config.fps = parse_u32(value, "maxFPS")?;
                } else if lower.ends_with(".bitrate")
                    || lower == "bitrate"
                    || lower == "bitratekbps"
                {
                    config.bitrate_kbps = parse_u32(value, "bitrate")?;
                }
            } else if attribute.eq_ignore_ascii_case("audio") {
                audio = true;
            }
        } else if line.starts_with("m=video") {
            saw_video = true;
        } else if line.starts_with("m=audio") {
            audio = true;
        }
    }

    if saw_video && !has_codec {
        return Err(GameStreamError::MalformedPacket {
            reason: "SDP 视频轨道缺少可识别的 rtpmap".to_string(),
        });
    }
    config.audio_enabled = audio;
    Ok(config)
}

/// 生成主机侧 `DESCRIBE` 的 SDP，声明支持的编解码器与能力上限。
pub fn build_describe_sdp(caps: &GameStreamCaps) -> String {
    let mut payloads = Vec::new();
    let mut attributes = String::new();
    let mut next_payload = 96u8;

    for codec in [CodecKind::H264, CodecKind::Hevc, CodecKind::Av1] {
        if !caps.codecs.contains(&codec) {
            continue;
        }
        let payload = next_payload;
        next_payload = next_payload.saturating_add(1);
        payloads.push(payload);
        match codec {
            CodecKind::H264 => {
                attributes.push_str(&format!("a=rtpmap:{payload} H264/90000\r\n"));
                attributes.push_str(&format!(
                    "a=fmtp:{payload} packetization-mode=1;profile-level-id=42e01f\r\n"
                ));
            }
            CodecKind::Hevc => {
                attributes.push_str(&format!("a=rtpmap:{payload} H265/90000\r\n"));
                attributes.push_str(&format!("a=fmtp:{payload} profile-id=1;tier-flag=0\r\n"));
            }
            CodecKind::Av1 => {
                attributes.push_str(&format!("a=rtpmap:{payload} AV1/90000\r\n"));
            }
        }
    }

    if payloads.is_empty() {
        return String::new();
    }

    let mut sdp = String::new();
    sdp.push_str("v=0\r\n");
    sdp.push_str("o=- 0 0 IN IP4 127.0.0.1\r\n");
    sdp.push_str("s=Beam GameStream\r\n");
    sdp.push_str("t=0 0\r\n");
    sdp.push_str("a=control:*\r\n");
    sdp.push_str("m=video 0 RTP/AVP");
    for payload in &payloads {
        sdp.push(' ');
        sdp.push_str(&payload.to_string());
    }
    sdp.push_str("\r\n");
    sdp.push_str(&attributes);
    sdp.push_str(&format!(
        "a=video.max_res:{}x{}\r\n",
        caps.max_res.width, caps.max_res.height
    ));
    sdp.push_str(&format!("a=video.max_fps:{}\r\n", caps.max_fps));
    if caps.audio {
        sdp.push_str("m=audio 0 RTP/AVP 111\r\n");
        sdp.push_str("a=rtpmap:111 OPUS/48000/2\r\n");
    }
    sdp
}

/// 构造 `DESCRIBE` 的成功响应。
pub fn describe_response(cseq: u32, caps: &GameStreamCaps) -> RtspResponse {
    let mut response = RtspResponse::ok(cseq);
    response
        .headers
        .insert("Content-Type".to_string(), "application/sdp".to_string());
    response.body = build_describe_sdp(caps);
    response
}

/// 从 `rtpmap` 的值里识别视频编解码器。
fn codec_from_rtpmap(value: &str) -> Option<CodecKind> {
    let name = value
        .split_whitespace()
        .nth(1)?
        .split('/')
        .next()?
        .to_ascii_uppercase();
    match name.as_str() {
        "H264" | "AVC" => Some(CodecKind::H264),
        "H265" | "HEVC" => Some(CodecKind::Hevc),
        "AV1" => Some(CodecKind::Av1),
        _ => None,
    }
}

/// 解析 SDP 中的无符号 16 位整数。
fn parse_u16(value: &str, field: &str) -> Result<u16, GameStreamError> {
    value
        .parse::<u16>()
        .map_err(|_| GameStreamError::MalformedPacket {
            reason: format!("SDP {field} 非法: {value}"),
        })
}

/// 解析 SDP 中的无符号 32 位整数。
fn parse_u32(value: &str, field: &str) -> Result<u32, GameStreamError> {
    value
        .parse::<u32>()
        .map_err(|_| GameStreamError::MalformedPacket {
            reason: format!("SDP {field} 非法: {value}"),
        })
}

/// 清洗 RTSP 头中的 CR/LF，防止响应拆分。
fn sanitize_header(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNOUNCE_SDP: &str = concat!(
        "v=0\r\n",
        "o=- 0 0 IN IP4 127.0.0.1\r\n",
        "s=Beam\r\n",
        "t=0 0\r\n",
        "m=video 0 RTP/AVP 96\r\n",
        "a=rtpmap:96 H264/90000\r\n",
        "a=fmtp:96 packetization-mode=1\r\n",
        "a=x-nv-video[0].clientViewportWd:1280\r\n",
        "a=x-nv-video[0].clientViewportHt:720\r\n",
        "a=x-nv-video[0].maxFPS:60\r\n",
        "a=x-nv-video[0].bitrate:10000\r\n",
        "m=audio 0 RTP/AVP 111\r\n",
        "a=rtpmap:111 OPUS/48000/2\r\n",
    );

    fn enabled_compat() -> GameStreamCompat {
        let mut compat = GameStreamCompat::new();
        compat.enable();
        compat
    }

    #[test]
    fn parses_options_request() {
        let raw = concat!(
            "OPTIONS rtsp://127.0.0.1:48010/ RTSP/1.0\r\n",
            "CSeq: 7\r\n",
            "User-Agent: beam-test\r\n",
            "\r\n",
        );
        let request = parse_rtsp_request(raw).expect("请求应可解析");
        assert_eq!(request.method, RtspMethod::Options);
        assert_eq!(request.url, "rtsp://127.0.0.1:48010/");
        assert_eq!(request.version, "RTSP/1.0");
        assert_eq!(request.cseq, 7);
        assert_eq!(request.header("user-agent"), Some("beam-test"));
        assert!(request.body.is_empty());
    }

    #[test]
    fn parses_announce_with_sdp_body() {
        let raw = format!(
            concat!(
                "ANNOUNCE rtsp://127.0.0.1:48010/session-1 RTSP/1.0\r\n",
                "CSeq: 4\r\n",
                "Content-Type: application/sdp\r\n",
                "\r\n",
                "{}",
            ),
            ANNOUNCE_SDP
        );
        let request = parse_rtsp_request(&raw).expect("ANNOUNCE 应可解析");
        assert_eq!(request.method, RtspMethod::Announce);
        assert_eq!(request.cseq, 4);
        assert!(request.body.contains("m=video"));
        let sdp = parse_sdp(&request.body).expect("SDP 应可解析");
        assert_eq!(sdp.width, 1280);
        assert_eq!(sdp.height, 720);
        assert_eq!(sdp.fps, 60);
        assert_eq!(sdp.bitrate_kbps, 10_000);
        assert_eq!(sdp.codec, CodecKind::H264);
        assert!(sdp.audio_enabled);
    }

    #[test]
    fn rejects_malformed_requests() {
        assert!(parse_rtsp_request("").is_err());
        assert!(parse_rtsp_request("PAUSE rtsp://x RTSP/1.0\r\nCSeq: 1\r\n\r\n").is_err());
        assert!(parse_rtsp_request("OPTIONS rtsp://x RTSP/1.0\r\n\r\n").is_err());
        assert!(parse_rtsp_request("OPTIONS rtsp://x RTSP/2.0\r\nCSeq: 1\r\n\r\n").is_err());
        assert!(parse_rtsp_request("OPTIONS rtsp://x RTSP/1.0\r\nCSeq: x\r\n\r\n").is_err());
        assert!(parse_rtsp_request("OPTIONS rtsp://x RTSP/1.0\r\nBadHeader\r\n\r\n").is_err());
    }

    #[test]
    fn response_wire_format_has_length_and_sanitized_headers() {
        let mut response = RtspResponse::ok(3);
        response
            .headers
            .insert("Content-Type".to_string(), "application/sdp".to_string());
        response
            .headers
            .insert("X-Test".to_string(), "a\r\nb".to_string());
        response.body = "v=0".to_string();
        let wire = response.to_wire();
        assert!(wire.starts_with("RTSP/1.0 200 OK\r\n"));
        assert!(wire.contains("CSeq: 3\r\n"));
        assert!(wire.contains("Content-Type: application/sdp\r\n"));
        assert!(wire.contains("Content-Length: 3\r\n"));
        assert!(!wire.contains("a\r\nb"));
        assert!(wire.ends_with("\r\n\r\nv=0"));
    }

    #[test]
    fn sdp_converts_to_stream_config_and_clamps() {
        let mut sdp = parse_sdp(ANNOUNCE_SDP).expect("SDP");
        let compat = enabled_compat();
        let config = sdp.to_stream_config(&compat).expect("应能协商");
        assert_eq!(config.width, 1280);
        assert_eq!(config.height, 720);
        assert_eq!(config.fps, 60);
        assert_eq!(config.bitrate_bps, 10_000_000);
        assert_eq!(config.codec, CodecKind::H264);
        assert!(config.audio_enabled);

        sdp.width = 3840;
        sdp.height = 2160;
        sdp.fps = 120;
        let clamped = sdp.to_stream_config(&compat).expect("应按主机能力收敛");
        assert_eq!(clamped.width, 1920);
        assert_eq!(clamped.height, 1080);
        assert_eq!(clamped.fps, 60);
    }

    #[test]
    fn unsupported_codec_is_e15002() {
        let body = ANNOUNCE_SDP.replace("H264/90000", "AV1/90000");
        let sdp = parse_sdp(&body).expect("AV1 SDP 应可解析");
        assert_eq!(sdp.codec, CodecKind::Av1);
        let err = sdp
            .to_stream_config(&enabled_compat())
            .expect_err("主机不支持 AV1");
        assert_eq!(err.code(), 15002);
    }

    #[test]
    fn out_of_range_parameters_are_e15002() {
        let mut sdp = parse_sdp(ANNOUNCE_SDP).expect("SDP");
        let compat = enabled_compat();
        sdp.width = 0;
        assert_eq!(
            sdp.to_stream_config(&compat).expect_err("宽为 0").code(),
            15002
        );
        sdp.width = 1280;
        sdp.fps = 0;
        assert_eq!(
            sdp.to_stream_config(&compat).expect_err("帧率为 0").code(),
            15002
        );
        sdp.fps = 60;
        sdp.bitrate_kbps = 0;
        assert_eq!(
            sdp.to_stream_config(&compat).expect_err("码率为 0").code(),
            15002
        );
    }

    #[test]
    fn describe_lists_host_codecs_and_capabilities() {
        let caps = GameStreamCaps::default();
        let sdp = build_describe_sdp(&caps);
        assert!(sdp.contains("m=video"));
        assert!(sdp.contains("a=rtpmap:96 H264/90000"));
        assert!(sdp.contains("a=rtpmap:97 H265/90000"));
        assert!(sdp.contains("a=video.max_res:1920x1080"));
        assert!(sdp.contains("a=video.max_fps:60"));
        assert!(sdp.contains("OPUS/48000/2"));

        let response = describe_response(9, &caps);
        assert_eq!(response.cseq, 9);
        assert_eq!(response.header("content-type"), Some("application/sdp"));
    }

    #[test]
    fn parse_sdp_rejects_missing_codec_or_bad_number() {
        let no_codec = "v=0\r\nm=video 0 RTP/AVP 96\r\n";
        assert_eq!(parse_sdp(no_codec).expect_err("缺少 rtpmap").code(), 15004);

        let bad_width = concat!(
            "v=0\r\n",
            "m=video 0 RTP/AVP 96\r\n",
            "a=rtpmap:96 H264/90000\r\n",
            "a=x-nv-video[0].clientViewportWd:abc\r\n",
        );
        assert_eq!(parse_sdp(bad_width).expect_err("宽度非法").code(), 15004);
        assert_eq!(parse_sdp("   ").expect_err("空 SDP").code(), 15004);
    }
}
