//! rustls 校验器（§3.3「实现 rustls 校验器」、§4 `net → pair`）。
//!
//! 网络层把「对端证书是否可信」这件事完全委托给配对层：
//! 校验器只做三件事——算指纹、问信任库、验签名。

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};

use crate::error::PairError;
use crate::fingerprint::{Fingerprint, PeerVerifier};

/// 把「指纹不在信任库」统一翻译成 rustls 握手错误。
///
/// 错误文案由 [`PairError::FingerprintMismatch`] 的 `Display` 生成（含 `E3004`），
/// 生产代码因此真正构造并使用该变体；同时附带实际看到的短指纹，便于日志定位。
fn fingerprint_mismatch(fp: &Fingerprint) -> TlsError {
    let err = PairError::FingerprintMismatch;
    TlsError::General(format!("{err}: 实际指纹 {}", fp.short_hex()))
}

/// 基于 [`PeerVerifier`] 的 rustls 服务端证书校验器。
#[derive(Debug)]
pub struct PeerCertVerifier {
    inner: Arc<dyn PeerVerifier>,
}

impl PeerCertVerifier {
    /// 用信任库之类的校验器包装。
    pub fn new(inner: Arc<dyn PeerVerifier>) -> Self {
        Self { inner }
    }
}

impl ServerCertVerifier for PeerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let fp = Fingerprint::from_cert_der(end_entity.as_ref());
        if self.inner.verify(&fp) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(fingerprint_mismatch(&fp))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, &algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, &algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 构造一个 rustls 校验器（便捷函数）。
pub fn rustls_verifier(
    inner: Arc<dyn PeerVerifier>,
) -> Arc<dyn rustls::client::danger::ServerCertVerifier> {
    Arc::new(PeerCertVerifier::new(inner))
}

/// 双向认证用：主机端校验客户端证书（§产品方案 §8「TLS 1.3 双向认证」）。
#[derive(Debug)]
pub struct PeerClientCertVerifier {
    inner: Arc<dyn PeerVerifier>,
}

impl PeerClientCertVerifier {
    /// 用信任库之类的校验器包装。
    pub fn new(inner: Arc<dyn PeerVerifier>) -> Self {
        Self { inner }
    }
}

impl rustls::server::danger::ClientCertVerifier for PeerClientCertVerifier {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        // 自签证书场景没有 CA 根，客户端会直接发送自己的叶子证书。
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, TlsError> {
        let fp = Fingerprint::from_cert_der(end_entity.as_ref());
        if self.inner.verify(&fp) {
            Ok(rustls::server::danger::ClientCertVerified::assertion())
        } else {
            Err(fingerprint_mismatch(&fp))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, &algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, &algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 构造主机端用的客户端证书校验器。
pub fn rustls_client_verifier(
    inner: Arc<dyn PeerVerifier>,
) -> Arc<dyn rustls::server::danger::ClientCertVerifier> {
    Arc::new(PeerClientCertVerifier::new(inner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;
    use crate::trust::{TrustStore, TrustedPeer};

    #[test]
    fn untrusted_certificate_is_rejected() {
        let store = TrustStore::new();
        let verifier = PeerCertVerifier::new(Arc::new(store));
        let cert = CertificateDer::from(vec![1u8, 2, 3]);
        let name = ServerName::try_from("beam.local").expect("应当是合法服务器名");
        let err = verifier
            .verify_server_cert(&cert, &[], &name, &[], UnixTime::now())
            .expect_err("未被信任的证书必须失败");
        assert!(err.to_string().contains("E3004"));
    }

    // ---- 真实 TLS 1.3 握手（内存对接，不占端口）----

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::ring::default_provider())
    }

    fn client_config(
        identity: Option<&Identity>,
        trusted_server: Fingerprint,
    ) -> rustls::ClientConfig {
        let mut store = TrustStore::new();
        store.upsert(TrustedPeer::new(trusted_server, "host", "windows", 0));
        let builder = rustls::ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("ring 应当支持 TLS 1.3")
            .dangerous()
            .with_custom_certificate_verifier(rustls_verifier(Arc::new(store)));
        let mut cfg = match identity {
            Some(id) => builder
                .with_client_auth_cert(id.certificate_chain(), id.private_key())
                .expect("装载客户端证书应当成功"),
            None => builder.with_no_client_auth(),
        };
        cfg.alpn_protocols = vec![beam_proto::ALPN.to_vec()];
        cfg
    }

    fn server_config(
        identity: &Identity,
        trusted_client: Option<Fingerprint>,
    ) -> rustls::ServerConfig {
        let builder = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("ring 应当支持 TLS 1.3");
        let builder = match trusted_client {
            Some(fp) => {
                let mut store = TrustStore::new();
                store.upsert(TrustedPeer::new(fp, "client", "windows", 0));
                builder.with_client_cert_verifier(rustls_client_verifier(Arc::new(store)))
            }
            None => builder.with_no_client_auth(),
        };
        let mut cfg = builder
            .with_single_cert(identity.certificate_chain(), identity.private_key())
            .expect("装载服务端证书应当成功");
        cfg.alpn_protocols = vec![beam_proto::ALPN.to_vec()];
        cfg
    }

    fn connection_pair(
        client_cfg: rustls::ClientConfig,
        server_cfg: rustls::ServerConfig,
    ) -> (rustls::Connection, rustls::Connection) {
        let name = ServerName::try_from("beam.local").expect("应当是合法服务器名");
        let client = rustls::Connection::Client(
            rustls::ClientConnection::new(Arc::new(client_cfg), name)
                .expect("构造客户端 TLS 连接应当成功"),
        );
        let server = rustls::Connection::Server(
            rustls::ServerConnection::new(Arc::new(server_cfg))
                .expect("构造服务端 TLS 连接应当成功"),
        );
        (client, server)
    }

    /// 把 `from` 已写出的 TLS 记录搬给 `to`，并让 `to` 处理。
    fn pump(from: &mut rustls::Connection, to: &mut rustls::Connection) -> Result<(), String> {
        let mut wire = Vec::new();
        while from.wants_write() {
            let written = from
                .write_tls(&mut wire)
                .map_err(|e| format!("写 TLS 记录失败: {e}"))?;
            if written == 0 {
                break;
            }
        }
        if wire.is_empty() {
            return Ok(());
        }
        let mut cursor = std::io::Cursor::new(wire.as_slice());
        loop {
            let read = to
                .read_tls(&mut cursor)
                .map_err(|e| format!("读 TLS 记录失败: {e}"))?;
            if read == 0 {
                break;
            }
        }
        to.process_new_packets()
            .map_err(|e| e.to_string())
            .map(|_| ())
    }

    /// 在内存里跑完一次 TLS 1.3 握手；任一侧报错立即返回。
    fn handshake(
        client: &mut rustls::Connection,
        server: &mut rustls::Connection,
    ) -> Result<(), String> {
        for _ in 0..16 {
            if !client.is_handshaking()
                && !server.is_handshaking()
                && !client.wants_write()
                && !server.wants_write()
            {
                return Ok(());
            }
            pump(client, server)?;
            pump(server, client)?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            Ok(())
        } else {
            Err("TLS 1.3 握手未在预期轮次内完成".to_string())
        }
    }

    #[test]
    fn tls13_handshake_with_trusted_host_succeeds() {
        let host = Identity::generate().expect("应当能生成主机身份");
        let server_cfg = server_config(&host, None);
        let client_cfg = client_config(None, host.fingerprint());
        let (mut client, mut server) = connection_pair(client_cfg, server_cfg);

        handshake(&mut client, &mut server).expect("信任主机 A 的指纹时应当握手成功");
        assert_eq!(
            client.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3),
            "必须实际协商到 TLS 1.3"
        );
        assert_eq!(client.alpn_protocol(), Some(beam_proto::ALPN));
        assert!(!client.is_handshaking());
        assert!(!server.is_handshaking());
    }

    #[test]
    fn tls13_handshake_rejects_impersonating_server_with_e3004() {
        // 客户端只信任主机 A；攻击者用另一张自签证书冒充 A。
        let host = Identity::generate().expect("应当能生成主机身份");
        let attacker = Identity::generate().expect("应当能生成攻击者身份");
        let server_cfg = server_config(&attacker, None);
        let client_cfg = client_config(None, host.fingerprint());
        let (mut client, mut server) = connection_pair(client_cfg, server_cfg);

        let err = handshake(&mut client, &mut server).expect_err("必须拒绝冒充主机 A 的证书");
        assert!(
            err.contains("E3004"),
            "TLS 握手错误必须带 E3004，实际: {err}"
        );
        assert!(
            err.contains(&attacker.fingerprint().short_hex()),
            "错误里应带上实际收到的攻击者证书指纹，实际: {err}"
        );
    }

    #[test]
    fn tls13_handshake_rejects_untrusted_client_with_e3004() {
        let host = Identity::generate().expect("应当能生成主机身份");
        let trusted_client = Identity::generate().expect("应当能生成受信客户端身份");
        let rogue = Identity::generate().expect("应当能生成未受信客户端身份");

        // 主机只信任 trusted_client，但连上来的是 rogue；客户端信任主机证书。
        let server_cfg = server_config(&host, Some(trusted_client.fingerprint()));
        let client_cfg = client_config(Some(&rogue), host.fingerprint());
        let (mut client, mut server) = connection_pair(client_cfg, server_cfg);

        let err = handshake(&mut client, &mut server).expect_err("必须拒绝未受信客户端的证书");
        assert!(
            err.contains("E3004"),
            "TLS 握手错误必须带 E3004，实际: {err}"
        );
    }
}
