//! GameStream HTTP 控制端点的 XML 响应构造与查询串解析。
//!
//! 本模块只做纯字符串处理，不依赖任何 XML crate：
//!
//! - 所有进入 XML 的文本都经过 [`escape_xml`]，防御 XML 注入；
//! - 响应统一使用 `<root status_code="200">` 结构；
//! - [`parse_query`] 负责拆分路径与查询串，并支持 `%XX` 解码。
//!
//! 这里只依据公开可观察的 GameStream 控制端点行为实现，不含任何
//! GPL 实现的代码或数据结构。

use std::collections::BTreeMap;

/// XML 声明前缀。
const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>";

/// 应用列表条目（`/applist` 的 `<App>` 节点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// 应用 ID（客户端在 `/launch` 中回传）。
    pub id: u32,
    /// 展示标题。
    pub title: String,
    /// 是否声明支持 HDR。
    pub is_hdr_supported: bool,
}

impl AppEntry {
    /// 构造一个非 HDR 的应用条目。
    pub fn new(id: u32, title: impl Into<String>) -> Self {
        Self {
            id,
            title: title.into(),
            is_hdr_supported: false,
        }
    }

    /// 设置 HDR 标记（链式调用）。
    pub fn with_hdr(mut self, supported: bool) -> Self {
        self.is_hdr_supported = supported;
        self
    }
}

/// 主机信息（`/serverinfo` 的字段集合）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// 主机名。
    pub hostname: String,
    /// 主机唯一 ID。
    pub unique_id: String,
    /// 网卡 MAC 地址。
    pub mac: String,
    /// 局域网 IPv4 地址。
    pub local_ip: String,
    /// HTTPS 控制端口（GameStream 默认 47984）。
    pub https_port: u16,
    /// HTTP 控制端口（GameStream 默认 47989）。
    pub http_port: u16,
    /// Beam 应用版本。
    pub app_version: String,
    /// 对外声明的 GFE 兼容版本。
    pub gfe_version: String,
    /// 当前运行的应用 ID，空闲时为 0。
    pub current_game: u32,
    /// 配对状态：0 未配对，1 已配对。
    pub pair_status: u32,
    /// HEVC 最大亮度像素数（能力声明）。
    pub max_luma_pixels_hevc: u32,
}

impl Default for ServerInfo {
    fn default() -> Self {
        Self {
            hostname: "beam".to_string(),
            unique_id: String::new(),
            mac: String::new(),
            local_ip: "127.0.0.1".to_string(),
            https_port: 47_984,
            http_port: 47_989,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            gfe_version: "3.0".to_string(),
            current_game: 0,
            pair_status: 0,
            max_luma_pixels_hevc: 0,
        }
    }
}

impl ServerInfo {
    /// 用主机名、唯一 ID 与局域网地址构造，其余字段取默认值。
    pub fn new(
        hostname: impl Into<String>,
        unique_id: impl Into<String>,
        local_ip: impl Into<String>,
    ) -> Self {
        Self {
            hostname: hostname.into(),
            unique_id: unique_id.into(),
            local_ip: local_ip.into(),
            ..Self::default()
        }
    }
}

/// 转义 XML 文本/属性中的保留字符。
///
/// 覆盖 `&`、`<`、`>`、`"`、`'`，其中 `&` 必须最先替换。
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 渲染 `/serverinfo` 的 XML 响应。
pub fn serverinfo_xml(info: &ServerInfo) -> String {
    let mut out = String::new();
    out.push_str(XML_DECL);
    out.push_str("<root status_code=\"200\">");
    push_element(&mut out, "hostname", &info.hostname);
    push_element(&mut out, "uniqueid", &info.unique_id);
    push_element(&mut out, "mac", &info.mac);
    push_element(&mut out, "LocalIP", &info.local_ip);
    push_number(&mut out, "HttpsPort", info.https_port);
    push_number(&mut out, "ExternalPort", info.http_port);
    push_element(&mut out, "appversion", &info.app_version);
    push_element(&mut out, "GfeVersion", &info.gfe_version);
    push_number(&mut out, "currentgame", info.current_game);
    push_number(&mut out, "PairStatus", info.pair_status);
    push_number(&mut out, "MaxLumaPixelsHEVC", info.max_luma_pixels_hevc);
    out.push_str("</root>");
    out
}

/// 渲染 `/applist` 的 XML 响应。
pub fn applist_xml(apps: &[AppEntry]) -> String {
    let mut out = String::new();
    out.push_str(XML_DECL);
    out.push_str("<root status_code=\"200\">");
    for app in apps {
        out.push_str("<App>");
        push_element(&mut out, "AppTitle", &app.title);
        push_number(&mut out, "ID", app.id);
        push_number(&mut out, "IsHdrSupported", u8::from(app.is_hdr_supported));
        out.push_str("</App>");
    }
    out.push_str("</root>");
    out
}

/// 渲染 `/pair` 的 XML 响应。
///
/// 为空的可选字段不会出现在响应中；`paired` 以 `1` / `0` 表示。
pub fn pair_xml(
    paired: bool,
    plain_cert: Option<&str>,
    challenge: Option<&str>,
    challenge_response: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(XML_DECL);
    out.push_str("<root status_code=\"200\">");
    push_number(&mut out, "paired", u8::from(paired));
    if let Some(cert) = plain_cert {
        push_element(&mut out, "plaincert", cert);
    }
    if let Some(value) = challenge {
        push_element(&mut out, "challenge", value);
    }
    if let Some(value) = challenge_response {
        push_element(&mut out, "challengeresponse", value);
    }
    out.push_str("</root>");
    out
}

/// 渲染 `/launch` 与 `/resume` 的 XML 响应。
pub fn launch_xml(rtsp_url: &str) -> String {
    let mut out = String::new();
    out.push_str(XML_DECL);
    out.push_str("<root status_code=\"200\">");
    push_number(&mut out, "gamesession", 1);
    push_element(&mut out, "sessionUrl0", rtsp_url);
    out.push_str("</root>");
    out
}

/// 渲染 `/cancel` 或 `/unpair` 的成功响应。
pub fn cancel_xml() -> String {
    format!("{XML_DECL}<root status_code=\"200\"/>")
}

/// 渲染错误响应，例如 `<root status_code="400" status_message="..."/>`。
pub fn error_xml(status_code: u16, status_message: &str) -> String {
    format!(
        "{XML_DECL}<root status_code=\"{status_code}\" status_message=\"{}\"/>",
        escape_xml(status_message)
    )
}

/// 拆分路径与查询串，并解析查询参数。
///
/// 返回 `(path, params)`；参数值支持 `%XX` 解码与 `+` 空格。
/// 非法的 `%` 转义按字面量保留，不会 panic。
pub fn parse_query(path_and_query: &str) -> (&str, BTreeMap<String, String>) {
    let (path, query) = match path_and_query.split_once('?') {
        Some((path, query)) => (path, query),
        None => (path_and_query, ""),
    };
    let mut params = BTreeMap::new();
    if !query.is_empty() {
        for item in query.split('&') {
            if item.is_empty() {
                continue;
            }
            let (key, value) = match item.split_once('=') {
                Some((key, value)) => (key, value),
                None => (item, ""),
            };
            params.insert(percent_decode(key), percent_decode(value));
        }
    }
    (path, params)
}

/// 向输出追加一个经过转义的元素。
fn push_element(out: &mut String, name: &str, value: &str) {
    out.push('<');
    out.push_str(name);
    out.push('>');
    out.push_str(&escape_xml(value));
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// 向输出追加一个数字元素。
fn push_number(out: &mut String, name: &str, value: impl std::fmt::Display) {
    push_element(out, name, &value.to_string());
}

/// 解码 `%XX` 与 `+`。
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                match (hex_value(bytes[index + 1]), hex_value(bytes[index + 2])) {
                    (Some(high), Some(low)) => {
                        out.push(high * 16 + low);
                        index += 3;
                    }
                    _ => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let start = xml.find(&open)? + open.len();
        let end = xml[start..].find(&close)? + start;
        Some(&xml[start..end])
    }

    #[test]
    fn escape_covers_all_reserved_characters() {
        assert_eq!(
            escape_xml("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
        assert_eq!(escape_xml("plain"), "plain");
    }

    #[test]
    fn serverinfo_is_escaped_and_complete() {
        let info = ServerInfo {
            hostname: "beam&<host>".to_string(),
            unique_id: "uid-1".to_string(),
            mac: "aa:bb:cc:dd:ee:ff".to_string(),
            local_ip: "192.168.1.10".to_string(),
            https_port: 47_984,
            http_port: 47_989,
            app_version: "0.1.0".to_string(),
            gfe_version: "3.0".to_string(),
            current_game: 7,
            pair_status: 1,
            max_luma_pixels_hevc: 8_847_360,
        };
        let xml = serverinfo_xml(&info);
        assert!(xml.starts_with(XML_DECL));
        assert!(xml.contains("<root status_code=\"200\">"));
        assert_eq!(tag_text(&xml, "hostname"), Some("beam&amp;&lt;host&gt;"));
        assert_eq!(tag_text(&xml, "HttpsPort"), Some("47984"));
        assert_eq!(tag_text(&xml, "PairStatus"), Some("1"));
        assert_eq!(tag_text(&xml, "MaxLumaPixelsHEVC"), Some("8847360"));
    }

    #[test]
    fn applist_renders_hdr_flag() {
        let apps = [
            AppEntry::new(1, "Desktop & Tools").with_hdr(true),
            AppEntry::new(2, "Steam"),
        ];
        let xml = applist_xml(&apps);
        assert_eq!(tag_text(&xml, "AppTitle"), Some("Desktop &amp; Tools"));
        assert!(xml.contains("<ID>1</ID>"));
        assert!(xml.contains("<IsHdrSupported>1</IsHdrSupported>"));
        assert!(xml.contains("<IsHdrSupported>0</IsHdrSupported>"));
    }

    #[test]
    fn pair_launch_and_error_xml_shapes() {
        let pair = pair_xml(false, Some("cert"), Some("challenge"), None);
        assert_eq!(tag_text(&pair, "paired"), Some("0"));
        assert_eq!(tag_text(&pair, "plaincert"), Some("cert"));
        assert_eq!(tag_text(&pair, "challenge"), Some("challenge"));
        assert!(!pair.contains("<challengeresponse>"));

        let paired = pair_xml(true, None, None, Some("answer"));
        assert_eq!(tag_text(&paired, "paired"), Some("1"));
        assert_eq!(tag_text(&paired, "challengeresponse"), Some("answer"));

        let launch = launch_xml("rtsp://127.0.0.1:48010/session-1");
        assert_eq!(tag_text(&launch, "gamesession"), Some("1"));
        assert_eq!(
            tag_text(&launch, "sessionUrl0"),
            Some("rtsp://127.0.0.1:48010/session-1")
        );

        let error = error_xml(400, "bad <request> & \"quote\"");
        assert!(error.contains("status_code=\"400\""));
        assert!(error.contains("status_message=\"bad &lt;request&gt; &amp; &quot;quote&quot;\""));
        assert!(cancel_xml().contains("status_code=\"200\""));
    }

    #[test]
    fn query_parser_decodes_percent_escapes() {
        let (path, query) =
            parse_query("/pair?uniqueid=dev%201&clientcert=ab%2Fcd&empty=&flag&plus=a+b&bad=%ZZ");
        assert_eq!(path, "/pair");
        assert_eq!(query.get("uniqueid").map(String::as_str), Some("dev 1"));
        assert_eq!(query.get("clientcert").map(String::as_str), Some("ab/cd"));
        assert_eq!(query.get("empty").map(String::as_str), Some(""));
        assert_eq!(query.get("flag").map(String::as_str), Some(""));
        assert_eq!(query.get("plus").map(String::as_str), Some("a b"));
        assert_eq!(query.get("bad").map(String::as_str), Some("%ZZ"));
    }

    #[test]
    fn query_parser_handles_missing_query() {
        let (path, query) = parse_query("/serverinfo");
        assert_eq!(path, "/serverinfo");
        assert!(query.is_empty());

        let (path, query) = parse_query("/serverinfo?");
        assert_eq!(path, "/serverinfo");
        assert!(query.is_empty());
    }
}
