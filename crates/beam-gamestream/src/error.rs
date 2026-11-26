//! GameStream 兼容层错误码与文案映射（§5 错误码段 `E15xxx`）。
//!
//! 与仓库其余层一致：每个错误既能给出稳定的数字码，也能反查中文文案，
//! 便于 UI 只依赖「码」做展示（§6 错误传播约定）。

use crate::code;

/// GameStream 兼容层错误。
///
/// 所有变体都映射到 [`crate::code`] 中的 `E15xxx` 常量。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GameStreamError {
    /// `E15001`：客户端使用的 GameStream 协议版本不受支持。
    #[error("E15001: GameStream 协议版本不支持: {client_ver}")]
    VersionUnsupported {
        /// 客户端报告的版本号。
        client_ver: String,
    },

    /// `E15002`：双方能力没有交集，或请求的参数越界。
    #[error("E15002: GameStream 能力不兼容: {reason}")]
    CapabilityIncompatible {
        /// 不兼容的具体原因，仅用于日志与排障。
        reason: String,
    },

    /// `E15003`：PIN 配对流程失败（未设置 PIN、应答错误或已锁定）。
    #[error("E15003: GameStream 配对失败: {reason}")]
    PairingError {
        /// 配对失败的具体原因。
        reason: String,
    },

    /// `E15004`：HTTP / RTSP / SDP 报文格式非法。
    #[error("E15004: GameStream 报文格式非法: {reason}")]
    MalformedPacket {
        /// 报文解析失败的具体原因。
        reason: String,
    },

    /// `E15005`：引用的串流会话不存在。
    #[error("E15005: GameStream 会话不存在: {session_id}")]
    SessionNotFound {
        /// 未找到的会话 ID。
        session_id: String,
    },

    /// `E15006`：兼容层未启用（`gamestream` feature 对应的开关）。
    #[error("E15006: GameStream 兼容层未启用")]
    Disabled,
}

impl GameStreamError {
    /// 返回数字错误码。
    pub fn code(&self) -> u16 {
        match self {
            Self::VersionUnsupported { .. } => code::VERSION_UNSUPPORTED,
            Self::CapabilityIncompatible { .. } => code::CAPABILITY_INCOMPATIBLE,
            Self::PairingError { .. } => code::PAIRING_ERROR,
            Self::MalformedPacket { .. } => code::MALFORMED_PACKET,
            Self::SessionNotFound { .. } => code::SESSION_NOT_FOUND,
            Self::Disabled => code::DISABLED,
        }
    }

    /// 返回带 `E` 前缀的错误码字符串，例如 `"E15001"`。
    pub fn code_str(&self) -> String {
        format!("E{}", self.code())
    }

    /// 返回人类可读的短文案。
    pub fn text(&self) -> &'static str {
        crate::message(self.code())
    }

    /// 是否值得让用户重试。
    ///
    /// 配对错误与「会话不存在」通常可以通过重新发起操作恢复；
    /// 版本 / 能力 / 报文 / 开关类错误需要修改配置后重试。
    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::PairingError { .. } | Self::SessionNotFound { .. }
        )
    }
}

/// 判断错误码是否属于 GameStream 兼容层 `E15xxx` 段。
pub fn is_gamestream_code(code: u16) -> bool {
    (15000..16000).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_and_mapped() {
        assert_eq!(
            GameStreamError::VersionUnsupported {
                client_ver: "7.1.431.0".to_string()
            }
            .code(),
            15001
        );
        assert_eq!(
            GameStreamError::CapabilityIncompatible {
                reason: "无公共编解码器".to_string()
            }
            .code(),
            15002
        );
        assert_eq!(
            GameStreamError::PairingError {
                reason: "PIN 错误".to_string()
            }
            .code(),
            15003
        );
        assert_eq!(
            GameStreamError::MalformedPacket {
                reason: "缺少 CSeq".to_string()
            }
            .code(),
            15004
        );
        assert_eq!(
            GameStreamError::SessionNotFound {
                session_id: "s1".to_string()
            }
            .code(),
            15005
        );
        assert_eq!(GameStreamError::Disabled.code(), 15006);
    }

    #[test]
    fn code_str_and_text_match_code_module() {
        let err = GameStreamError::Disabled;
        assert_eq!(err.code_str(), "E15006");
        assert_eq!(err.text(), crate::message(code::DISABLED));
        assert!(!err.retryable());

        let pairing = GameStreamError::PairingError {
            reason: "应答错误".to_string(),
        };
        assert!(pairing.retryable());
    }

    #[test]
    fn range_predicate_is_exact() {
        assert!(is_gamestream_code(15000));
        assert!(is_gamestream_code(15006));
        assert!(is_gamestream_code(15999));
        assert!(!is_gamestream_code(14999));
        assert!(!is_gamestream_code(16000));
    }
}
