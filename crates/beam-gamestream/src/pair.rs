//! GameStream PIN 配对状态机（§3.3 策略，公开 GameStream 配对行为）。
//!
//! 状态流转：
//!
//! ```text
//! Idle --start_pin--> AwaitingChallenge
//! AwaitingChallenge --on_client_cert--> AwaitingClientResponse
//! AwaitingClientResponse --on_challenge_response(正确)--> Paired
//! AwaitingClientResponse --on_challenge_response(错误)--> AwaitingChallenge
//! AwaitingChallenge/AwaitingClientResponse --连续失败 3 次--> Failed(锁定)
//! ```
//!
//! 挑战 = SHA-256(盐 | 客户端 ID | 客户端唯一 ID | 客户端证书)；
//! 应答 = SHA-256(挑战 | PIN)。主机只保存挑战与相位，
//! PIN 在成功或锁定后立即清除。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::GameStreamError;

/// GameStream PIN 长度。
pub const PIN_LEN: usize = 4;

/// 连续失败多少次后锁定（与 §3.3 `max_attempts=3` 一致）。
pub const MAX_PAIR_ATTEMPTS: u32 = 3;

/// 配对状态机相位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairPhase {
    /// 空闲，尚未生成 PIN。
    Idle,
    /// 已生成 PIN，等待客户端提交证书。
    AwaitingChallenge,
    /// 已下发挑战，等待客户端提交应答。
    AwaitingClientResponse,
    /// 配对成功。
    Paired,
    /// 连续失败次数超限，已锁定。
    Failed,
}

/// 已配对客户端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedClient {
    /// 客户端唯一 ID。
    pub unique_id: String,
    /// 客户端证书 SHA-256 指纹（64 位十六进制），供上层写入信任库。
    pub fingerprint: String,
}

/// GameStream PIN 配对状态机。
#[derive(Debug, Clone)]
pub struct GameStreamPairing {
    phase: PairPhase,
    pin: Option<String>,
    salt: String,
    client_id: String,
    pending_unique_id: Option<String>,
    pending_cert_hex: Option<String>,
    pending_challenge: Option<String>,
    attempts: u32,
    locked: bool,
    paired: BTreeMap<String, PairedClient>,
}

impl Default for GameStreamPairing {
    fn default() -> Self {
        Self::new()
    }
}

impl GameStreamPairing {
    /// 创建空闲状态机。
    pub fn new() -> Self {
        Self {
            phase: PairPhase::Idle,
            pin: None,
            salt: String::new(),
            client_id: String::new(),
            pending_unique_id: None,
            pending_cert_hex: None,
            pending_challenge: None,
            attempts: 0,
            locked: false,
            paired: BTreeMap::new(),
        }
    }

    /// 当前相位。
    pub fn phase(&self) -> PairPhase {
        self.phase
    }

    /// 本轮配对会话的客户端 ID（盐值派生）。
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// 已连续失败的应答次数。
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// 是否已因连续失败而锁定。
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// 当前等待应答的客户端唯一 ID。
    pub fn pending_unique_id(&self) -> Option<&str> {
        self.pending_unique_id.as_deref()
    }

    /// 开始一轮 PIN 配对。
    ///
    /// 返回本轮 `client_id`；PIN 必须为 4 位 ASCII 数字。
    pub fn start_pin(&mut self, pin: &str) -> Result<String, GameStreamError> {
        if self.locked {
            return Err(GameStreamError::PairingError {
                reason: "配对已锁定，请稍后再试".to_string(),
            });
        }
        let pin = pin.trim();
        if pin.len() != PIN_LEN || !pin.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(GameStreamError::PairingError {
                reason: format!("PIN 必须为 {PIN_LEN} 位数字"),
            });
        }
        self.pin = Some(pin.to_string());
        self.salt = random_token("salt");
        self.client_id = random_token("client");
        self.attempts = 0;
        self.phase = PairPhase::AwaitingChallenge;
        self.clear_pending();
        Ok(self.client_id.clone())
    }

    /// 客户端提交证书，返回待验证挑战。
    ///
    /// 证书必须是偶数长度的十六进制字符串（DER 编码）。
    pub fn on_client_cert(
        &mut self,
        unique_id: &str,
        client_cert_hex: &str,
    ) -> Result<String, GameStreamError> {
        if self.locked {
            return Err(GameStreamError::PairingError {
                reason: "配对已锁定，请稍后再试".to_string(),
            });
        }
        if self.pin.is_none() {
            return Err(GameStreamError::PairingError {
                reason: "尚未生成 PIN".to_string(),
            });
        }
        match self.phase {
            PairPhase::AwaitingChallenge | PairPhase::AwaitingClientResponse => {}
            PairPhase::Paired => {
                return Err(GameStreamError::PairingError {
                    reason: "主机已配对，如需重新配对请先撤销".to_string(),
                });
            }
            PairPhase::Idle | PairPhase::Failed => {
                return Err(GameStreamError::PairingError {
                    reason: "配对阶段非法，请先设置 PIN".to_string(),
                });
            }
        }

        let unique_id = unique_id.trim();
        if unique_id.is_empty() {
            return Err(GameStreamError::MalformedPacket {
                reason: "uniqueid 不能为空".to_string(),
            });
        }
        let cert_hex = client_cert_hex.trim().to_ascii_lowercase();
        let _der = decode_hex(&cert_hex)?;

        let challenge = compute_challenge(&self.salt, &self.client_id, unique_id, &cert_hex);
        self.pending_unique_id = Some(unique_id.to_string());
        self.pending_cert_hex = Some(cert_hex);
        self.pending_challenge = Some(challenge.clone());
        self.phase = PairPhase::AwaitingClientResponse;
        Ok(challenge)
    }

    /// 校验客户端应答；通过后把客户端写入已配对集合并返回其指纹。
    pub fn on_challenge_response(
        &mut self,
        unique_id: &str,
        response: &str,
    ) -> Result<PairedClient, GameStreamError> {
        if self.locked {
            return Err(GameStreamError::PairingError {
                reason: "配对已锁定，请稍后再试".to_string(),
            });
        }
        if self.phase != PairPhase::AwaitingClientResponse {
            return Err(GameStreamError::PairingError {
                reason: format!("配对相位非法: {:?}", self.phase),
            });
        }

        let unique_id = unique_id.trim();
        let pending_id =
            self.pending_unique_id
                .clone()
                .ok_or_else(|| GameStreamError::PairingError {
                    reason: "没有待验证的客户端".to_string(),
                })?;
        if pending_id.as_str() != unique_id {
            return Err(GameStreamError::PairingError {
                reason: "uniqueid 与待验证客户端不一致".to_string(),
            });
        }

        let pin = self
            .pin
            .clone()
            .ok_or_else(|| GameStreamError::PairingError {
                reason: "PIN 已失效，请重新开始配对".to_string(),
            })?;
        let challenge =
            self.pending_challenge
                .clone()
                .ok_or_else(|| GameStreamError::PairingError {
                    reason: "挑战已失效，请重新提交证书".to_string(),
                })?;
        let cert_hex =
            self.pending_cert_hex
                .clone()
                .ok_or_else(|| GameStreamError::PairingError {
                    reason: "客户端证书缺失".to_string(),
                })?;

        let expected = challenge_response(&challenge, &pin);
        if !constant_time_eq(response.trim(), &expected) {
            self.attempts = self.attempts.saturating_add(1);
            self.clear_pending();
            if self.attempts >= MAX_PAIR_ATTEMPTS {
                self.locked = true;
                self.phase = PairPhase::Failed;
                self.pin = None;
                return Err(GameStreamError::PairingError {
                    reason: format!("配对应答连续错误 {MAX_PAIR_ATTEMPTS} 次，已锁定"),
                });
            }
            self.phase = PairPhase::AwaitingChallenge;
            return Err(GameStreamError::PairingError {
                reason: format!(
                    "配对应答错误，剩余 {} 次尝试",
                    MAX_PAIR_ATTEMPTS - self.attempts
                ),
            });
        }

        let der = decode_hex(&cert_hex)?;
        let client = PairedClient {
            unique_id: unique_id.to_string(),
            fingerprint: sha256_hex(&der),
        };
        self.paired.insert(unique_id.to_string(), client.clone());
        self.phase = PairPhase::Paired;
        self.attempts = 0;
        self.pin = None;
        self.clear_pending();
        Ok(client)
    }

    /// 该客户端是否已完成配对。
    pub fn is_paired(&self, unique_id: &str) -> bool {
        self.paired.contains_key(unique_id.trim())
    }

    /// 撤销某个客户端的配对，返回是否确实移除了记录。
    pub fn unpair(&mut self, unique_id: &str) -> bool {
        let unique_id = unique_id.trim();
        let removed = self.paired.remove(unique_id).is_some();
        if removed && self.paired.is_empty() {
            self.phase = PairPhase::Idle;
        }
        if self.pending_unique_id.as_deref() == Some(unique_id) {
            self.clear_pending();
        }
        removed
    }

    /// 已配对客户端数量。
    pub fn paired_count(&self) -> usize {
        self.paired.len()
    }

    /// 已配对客户端列表。
    pub fn paired_clients(&self) -> Vec<&PairedClient> {
        self.paired.values().collect()
    }

    /// 清空待验证挑战，回到等待证书阶段。
    fn clear_pending(&mut self) {
        self.pending_unique_id = None;
        self.pending_cert_hex = None;
        self.pending_challenge = None;
    }
}

/// 客户端侧根据挑战与 PIN 计算应答。
pub fn challenge_response(challenge_hex: &str, pin: &str) -> String {
    sha256_hex(format!("{challenge_hex}:{pin}").as_bytes())
}

/// 生成挑战串。
fn compute_challenge(salt: &str, client_id: &str, unique_id: &str, cert_hex: &str) -> String {
    sha256_hex(format!("{salt}|{client_id}|{unique_id}|{cert_hex}").as_bytes())
}

/// 生成一次性盐值 / 客户端 ID。
fn random_token(label: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    sha256_hex(
        format!(
            "beam-gamestream:{label}:{nanos}:{seq}:{}",
            std::process::id()
        )
        .as_bytes(),
    )
}

/// SHA-256 并输出小写十六进制。
fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for &byte in digest.iter() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 解码十六进制字符串。
fn decode_hex(input: &str) -> Result<Vec<u8>, GameStreamError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(GameStreamError::MalformedPacket {
            reason: "客户端证书为空".to_string(),
        });
    }
    if input.len() % 2 != 0 {
        return Err(GameStreamError::MalformedPacket {
            reason: "客户端证书十六进制长度必须为偶数".to_string(),
        });
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let high = hex_value(bytes[index]).ok_or_else(|| GameStreamError::MalformedPacket {
            reason: format!("非法的十六进制字符: {}", char::from(bytes[index])),
        })?;
        let low = hex_value(bytes[index + 1]).ok_or_else(|| GameStreamError::MalformedPacket {
            reason: format!("非法的十六进制字符: {}", char::from(bytes[index + 1])),
        })?;
        out.push(high * 16 + low);
        index += 2;
    }
    Ok(out)
}

/// 单个十六进制字符转值。
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 常数时间比较两个等长字符串（避免 PIN 应答的时序侧信道）。
fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT_HEX: &str = "3082010a";

    fn start(pairing: &mut GameStreamPairing) {
        pairing.start_pin("1234").expect("PIN 应合法");
    }

    #[test]
    fn starts_idle() {
        let pairing = GameStreamPairing::new();
        assert_eq!(pairing.phase(), PairPhase::Idle);
        assert_eq!(pairing.attempts(), 0);
        assert!(!pairing.is_locked());
        assert!(pairing.paired_clients().is_empty());
    }

    #[test]
    fn start_pin_validates_format() {
        let mut pairing = GameStreamPairing::new();
        assert!(pairing.start_pin("123").is_err());
        assert!(pairing.start_pin("12a4").is_err());
        let client_id = pairing.start_pin("1234").expect("PIN 应合法");
        assert_eq!(client_id, pairing.client_id());
        assert_eq!(pairing.phase(), PairPhase::AwaitingChallenge);
    }

    #[test]
    fn happy_path_pairs_and_returns_fingerprint() {
        let mut pairing = GameStreamPairing::new();
        start(&mut pairing);
        let challenge = pairing
            .on_client_cert("client-1", CERT_HEX)
            .expect("证书合法");
        assert_eq!(pairing.phase(), PairPhase::AwaitingClientResponse);
        assert_eq!(pairing.pending_unique_id(), Some("client-1"));

        let answer = challenge_response(&challenge, "1234");
        let client = pairing
            .on_challenge_response("client-1", &answer)
            .expect("应答正确");
        assert_eq!(client.unique_id, "client-1");
        assert_eq!(client.fingerprint.len(), 64);
        assert!(pairing.is_paired("client-1"));
        assert_eq!(pairing.phase(), PairPhase::Paired);
        assert_eq!(pairing.paired_count(), 1);
        assert_eq!(pairing.attempts(), 0);
    }

    #[test]
    fn wrong_response_counts_then_locks_after_three() {
        let mut pairing = GameStreamPairing::new();
        start(&mut pairing);

        for expected_attempts in 1..MAX_PAIR_ATTEMPTS {
            let _challenge = pairing
                .on_client_cert("client-1", CERT_HEX)
                .expect("证书合法");
            let err = pairing
                .on_challenge_response("client-1", "deadbeef")
                .expect_err("错误应答必须失败");
            assert_eq!(err.code(), 15003);
            assert_eq!(pairing.attempts(), expected_attempts);
            assert_eq!(pairing.phase(), PairPhase::AwaitingChallenge);
            assert!(pairing.on_client_cert("client-1", CERT_HEX).is_ok());
        }

        let err = pairing
            .on_challenge_response("client-1", "deadbeef")
            .expect_err("第三次错误必须锁定");
        assert_eq!(err.code(), 15003);
        assert_eq!(pairing.attempts(), MAX_PAIR_ATTEMPTS);
        assert!(pairing.is_locked());
        assert_eq!(pairing.phase(), PairPhase::Failed);
        assert!(pairing.start_pin("1234").is_err());
        assert!(!pairing.is_paired("client-1"));
    }

    #[test]
    fn unpair_removes_client() {
        let mut pairing = GameStreamPairing::new();
        start(&mut pairing);
        let challenge = pairing.on_client_cert("client-1", CERT_HEX).expect("证书");
        let answer = challenge_response(&challenge, "1234");
        pairing
            .on_challenge_response("client-1", &answer)
            .expect("应答正确");
        assert!(pairing.unpair("client-1"));
        assert!(!pairing.is_paired("client-1"));
        assert!(!pairing.unpair("client-1"));
        assert_eq!(pairing.phase(), PairPhase::Idle);
    }

    #[test]
    fn malformed_certificate_and_unknown_stage_are_rejected() {
        let mut pairing = GameStreamPairing::new();
        assert!(pairing.on_client_cert("c", CERT_HEX).is_err());

        start(&mut pairing);
        let err = pairing
            .on_client_cert("c", "zz")
            .expect_err("非法证书必须失败");
        assert_eq!(err.code(), 15004);
        assert!(
            pairing
                .on_client_cert("c", "abc")
                .expect_err("奇数长度必须失败")
                .code()
                == 15004
        );
    }

    #[test]
    fn response_for_wrong_unique_id_is_rejected() {
        let mut pairing = GameStreamPairing::new();
        start(&mut pairing);
        let _challenge = pairing.on_client_cert("client-1", CERT_HEX).expect("证书");
        let err = pairing
            .on_challenge_response("client-2", "deadbeef")
            .expect_err("uniqueid 不一致必须失败");
        assert_eq!(err.code(), 15003);
    }

    #[test]
    fn challenge_response_is_deterministic_and_pin_sensitive() {
        let first = challenge_response("abc", "1234");
        let second = challenge_response("abc", "1234");
        let wrong = challenge_response("abc", "9999");
        assert_eq!(first, second);
        assert_ne!(first, wrong);
        assert_eq!(first.len(), 64);
    }
}
