//! # beam-gamestream —— Beam GameStream 兼容层（v1）
//!
//! 对应技术设计文档 **§2**（仓库结构）与 **§5**（兼容策略）。
//!
//! ## 净室声明（§5 / §7 / §14）
//!
//! 本 crate **只按公开协议行为实现**，不复制、不翻译、不改写任何
//! Sunshine / Moonlight 的 GPL 代码，也不参考其源码。
//! 实现依据是公开可观察的协议行为（HTTP XML 控制端点、PIN 配对流程、
//! RTSP/1.0 握手与 SDP 编解码协商结果等），与本仓库其余 crate 的
//! 净室原则一致。
//!
//! ## 职责
//!
//! - [`capability`]：把 GameStream 能力集映射到 [`beam_proto::Caps`]；
//! - [`xml`]：渲染 `/serverinfo`、`/applist`、`/pair`、`/launch` 等
//!   HTTP XML 响应，解析查询串并做 XML 转义；
//! - [`pair`]：4 位 PIN 配对状态机（挑战 / 应答 / 3 次失败锁定 / 撤销）；
//! - [`rtsp`]：RTSP/1.0 报文解析与序列化、SDP → [`beam_proto::StreamConfig`]；
//! - [`server`]：[`GameStreamRouter`] 把上述能力组合成无 IO 的协议路由器，
//!   可由上层接真实 `TcpListener` / HTTP 解析器。
//!
//! ## 里程碑
//!
//! M3（v1）。本 crate 已在能力映射之上补齐完整的兼容层协议栈；
//! 真实网络 IO 仍由上层负责，以便完整状态机可在纯单测中验证。
//!
//! ## feature
//!
//! `gamestream`（§7，v1 开启）。当前实现随 crate 恒编译，
//! 是否对外提供端点由 [`GameStreamCompat::enabled`] 控制。

#![forbid(unsafe_code)]

pub mod capability;
pub mod error;
pub mod pair;
pub mod rtsp;
pub mod server;
pub mod xml;

pub use capability::{
    GameStreamCaps, GameStreamCompat, GAMESTREAM_SERVICE_TYPE, GAMESTREAM_VERSION,
};
pub use error::{is_gamestream_code, GameStreamError};
pub use pair::{
    challenge_response, GameStreamPairing, PairPhase, PairedClient, MAX_PAIR_ATTEMPTS, PIN_LEN,
};
pub use rtsp::{
    build_describe_sdp, describe_response, parse_rtsp_request, parse_sdp, RtspMethod, RtspRequest,
    RtspResponse, SdpConfig,
};
pub use server::{ActiveSession, GameStreamRouter, HttpXmlResponse};
pub use xml::{
    applist_xml, cancel_xml, error_xml, escape_xml, launch_xml, pair_xml, parse_query,
    serverinfo_xml, AppEntry, ServerInfo,
};

/// 兼容层错误码段 `E15xxx`。
pub mod code {
    /// `E15001`：协议版本不支持。
    pub const VERSION_UNSUPPORTED: u16 = 15001;
    /// `E15002`：能力不兼容。
    pub const CAPABILITY_INCOMPATIBLE: u16 = 15002;
    /// `E15003`：PIN 配对失败。
    pub const PAIRING_ERROR: u16 = 15003;
    /// `E15004`：报文格式非法。
    pub const MALFORMED_PACKET: u16 = 15004;
    /// `E15005`：会话不存在。
    pub const SESSION_NOT_FOUND: u16 = 15005;
    /// `E15006`：兼容层未启用。
    pub const DISABLED: u16 = 15006;
}

/// 由错误码反查人类可读文案。
pub fn message(code: u16) -> &'static str {
    match code {
        code::VERSION_UNSUPPORTED => "GameStream 协议版本不兼容",
        code::CAPABILITY_INCOMPATIBLE => "与 GameStream 主机的能力无交集",
        code::PAIRING_ERROR => "GameStream PIN 配对失败",
        code::MALFORMED_PACKET => "GameStream 报文格式非法",
        code::SESSION_NOT_FOUND => "GameStream 串流会话不存在",
        code::DISABLED => "GameStream 兼容层未启用",
        _ => "未知 GameStream 兼容错误",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable() {
        assert_eq!(
            message(code::VERSION_UNSUPPORTED),
            "GameStream 协议版本不兼容"
        );
        assert_eq!(
            message(code::CAPABILITY_INCOMPATIBLE),
            "与 GameStream 主机的能力无交集"
        );
        assert_eq!(message(code::PAIRING_ERROR), "GameStream PIN 配对失败");
        assert_eq!(message(code::MALFORMED_PACKET), "GameStream 报文格式非法");
        assert_eq!(
            message(code::SESSION_NOT_FOUND),
            "GameStream 串流会话不存在"
        );
        assert_eq!(message(code::DISABLED), "GameStream 兼容层未启用");
        assert!(message(15999).contains("未知"));
    }

    #[test]
    fn error_codes_match_error_module_and_message() {
        let err = GameStreamError::VersionUnsupported {
            client_ver: "7.1".to_string(),
        };
        assert_eq!(err.code(), code::VERSION_UNSUPPORTED);
        assert_eq!(err.text(), message(code::VERSION_UNSUPPORTED));
        assert_eq!(err.code_str(), "E15001");
        assert!(is_gamestream_code(err.code()));
    }
}
