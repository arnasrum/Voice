use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use reqwest::{
    Client, Url,
    header::{ACCEPT, CONTENT_TYPE, LOCATION},
    redirect::Policy,
};
use voice_protocol::LinkPreview;

pub(crate) const PREVIEW_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const MAX_PREVIEW_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FetchedPreview {
    pub(crate) domain: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreviewError {
    InvalidUrl,
    Blocked,
    RedirectLimit,
    Timeout,
    NonHtml,
    Http,
    Network,
    MissingTitle,
}

#[derive(Clone, Debug)]
pub(crate) struct PreviewResponse {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) location: Option<String>,
    pub(crate) body: Vec<u8>,
}

pub(crate) trait PreviewFetcher: Send + Sync {
    fn fetch_once<'a>(
        &'a self,
        url: Url,
    ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>;
}

#[derive(Clone)]
pub(crate) struct PreviewConfig {
    pub(crate) enabled: bool,
    pub(crate) fetcher: Arc<dyn PreviewFetcher>,
}

impl PreviewConfig {
    pub(crate) fn network(enabled: bool) -> Self {
        Self {
            enabled,
            fetcher: Arc::new(NetworkFetcher),
        }
    }

    #[cfg(test)]
    pub(crate) fn disabled() -> Self {
        Self::network(false)
    }

    #[cfg(test)]
    pub(crate) fn with_fetcher(enabled: bool, fetcher: Arc<dyn PreviewFetcher>) -> Self {
        Self { enabled, fetcher }
    }

    pub(crate) async fn fetch(&self, source_url: &str) -> Option<FetchedPreview> {
        if !self.enabled {
            return None;
        }
        fetch_preview(self.fetcher.as_ref(), source_url).await.ok()
    }
}

const MAX_URL_CANDIDATES: usize = 64;
const MAX_TITLE_SCAN_BYTES: usize = MAX_PREVIEW_BODY_BYTES;
const MAX_TITLE_TAGS: usize = 64;

pub(crate) fn extract_first_url(body: &str) -> Option<String> {
    let bytes = body.as_bytes();
    let mut search = 0;
    let mut cached_delimiter = 0;
    let mut candidates = 0;
    while search < body.len() {
        let start = find_next_scheme(bytes, search)?;
        if start > 0 {
            let previous = body[..start].chars().next_back()?;
            if previous.is_ascii_alphanumeric() || previous == '_' {
                search = start + 1;
                continue;
            }
        }
        if candidates >= MAX_URL_CANDIDATES {
            return None;
        }
        candidates += 1;
        let end = if start < cached_delimiter {
            cached_delimiter
        } else {
            let mut end = start;
            for (offset, character) in body[start..].char_indices() {
                if is_url_delimiter(character) {
                    break;
                }
                end = start + offset + character.len_utf8();
            }
            cached_delimiter = end;
            end
        };
        if end > start {
            let candidate = trim_url_punctuation(&body[start..end]);
            if let Ok(url) = Url::parse(candidate)
                && matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
            {
                return Some(candidate.to_owned());
            }
        }
        search = start + 1;
    }
    None
}

fn find_next_scheme(bytes: &[u8], start: usize) -> Option<usize> {
    let last = bytes.len().checked_sub(7)?;
    let mut index = start;
    while index <= last {
        let rest = &bytes[index..];
        if rest[..7].eq_ignore_ascii_case(b"http://")
            || (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn is_url_delimiter(character: char) -> bool {
    character.is_whitespace()
        || character.is_control()
        || matches!(character, '<' | '>' | '"' | '`')
}

fn trim_url_punctuation(candidate: &str) -> &str {
    let mut parens = (0usize, 0usize);
    let mut brackets = (0usize, 0usize);
    let mut braces = (0usize, 0usize);
    for character in candidate.chars() {
        match character {
            '(' => parens.0 += 1,
            ')' => parens.1 += 1,
            '[' => brackets.0 += 1,
            ']' => brackets.1 += 1,
            '{' => braces.0 += 1,
            '}' => braces.1 += 1,
            _ => {}
        }
    }
    let mut end = candidate.len();
    while let Some(last) = candidate[..end].chars().next_back() {
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '`' => true,
            ')' if parens.1 > parens.0 => {
                parens.1 -= 1;
                true
            }
            ']' if brackets.1 > brackets.0 => {
                brackets.1 -= 1;
                true
            }
            '}' if braces.1 > braces.0 => {
                braces.1 -= 1;
                true
            }
            _ => false,
        };
        if !trim {
            break;
        }
        end -= last.len_utf8();
    }
    &candidate[..end]
}

fn find_bytes(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start >= haystack.len() || haystack.len() - start < needle.len() {
        return None;
    }
    (start..=haystack.len() - needle.len()).find(|&index| {
        haystack[index..index + needle.len()]
            .iter()
            .zip(needle)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
    })
}

pub(crate) fn validate_url(url: &Url) -> Result<(), PreviewError> {
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(PreviewError::InvalidUrl);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(PreviewError::Blocked);
    }
    let Some(host) = url.host_str() else {
        return Err(PreviewError::InvalidUrl);
    };
    let raw = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = raw.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(PreviewError::Blocked);
        }
        return Ok(());
    }
    let lower = raw.to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
    {
        return Err(PreviewError::Blocked);
    }
    Ok(())
}

pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let blocked = octets[0] == 0
        || octets[0] == 10
        || octets[0] == 127
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 169 && octets[1] == 254)
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
        || (octets[0] == 192 && octets[1] == 168)
        || (octets[0] == 192 && octets[1] == 88 && octets[2] == 99)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
        || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
        || octets[0] >= 224;
    !blocked
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(ip) = ip.to_ipv4_mapped() {
        return is_public_v4(ip);
    }
    let segments = ip.segments();
    if segments[0] & 0xe000 != 0x2000 {
        return false;
    }
    let blocked = match segments[0] {
        0x2001 => {
            segments[1] == 0x0000
                || segments[1] == 0x0002
                || (0x0010..=0x002f).contains(&segments[1])
                || segments[1] == 0x0db8
        }
        0x2002 | 0x3fff => true,
        _ => false,
    };
    !blocked
}

pub(crate) fn extract_title(html: &str) -> Option<String> {
    let bytes = &html.as_bytes()[..html.len().min(MAX_TITLE_SCAN_BYTES)];
    let mut search = 0;
    let mut open_end_cache = None;
    let mut close_cache = None;
    let mut tags = 0;
    loop {
        if tags >= MAX_TITLE_TAGS {
            return None;
        }
        let title_start = find_bytes(bytes, b"<title", search)?;
        tags += 1;
        let after_name = title_start + 6;
        let boundary = bytes
            .get(after_name)
            .copied()
            .is_some_and(|byte| byte == b'>' || byte.is_ascii_whitespace() || byte == b'/');
        let open_end = match open_end_cache {
            Some(cached) if after_name <= cached => cached,
            _ => {
                let found = find_bytes(bytes, b">", after_name)?;
                open_end_cache = Some(found);
                found
            }
        };
        if !boundary {
            search = title_start + 1;
            continue;
        }
        let close = match close_cache {
            Some(cached) if open_end + 1 <= cached => cached,
            _ => {
                let found = find_bytes(bytes, b"</title", open_end + 1)?;
                close_cache = Some(found);
                found
            }
        };
        let raw = String::from_utf8_lossy(&bytes[open_end + 1..close]);
        let title = normalize_title(&raw);
        if !title.is_empty() {
            return Some(title);
        }
        search = close + 1;
    }
}

fn normalize_title(raw: &str) -> String {
    let without_markup = strip_tags(raw);
    let decoded = decode_entities(&without_markup);
    let cleaned: String = decoded
        .chars()
        .filter(|character| !character.is_control() || character.is_whitespace())
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(200).collect()
}

fn strip_tags(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut in_tag = false;
    for character in input.chars() {
        match character {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => output.push(character),
            _ => {}
        }
    }
    output
}

fn decode_entities(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        rest = &rest[index + 1..];
        let Some(end) = rest.find(';').filter(|end| *end <= 32) else {
            output.push('&');
            continue;
        };
        if let Some(decoded) = decode_entity(&rest[..end]) {
            output.push_str(&decoded);
            rest = &rest[end + 1..];
        } else {
            output.push('&');
        }
    }
    output.push_str(rest);
    output
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        return u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(|character| character.to_string());
    }
    if let Some(decimal) = entity.strip_prefix('#') {
        return decimal
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|character| character.to_string());
    }
    let character = match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{00A0}',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        _ => return None,
    };
    Some(character.to_string())
}

async fn fetch_preview(
    fetcher: &dyn PreviewFetcher,
    source_url: &str,
) -> Result<FetchedPreview, PreviewError> {
    fetch_preview_with_timeout(fetcher, source_url, PREVIEW_TIMEOUT).await
}

async fn fetch_preview_with_timeout(
    fetcher: &dyn PreviewFetcher,
    source_url: &str,
    timeout: Duration,
) -> Result<FetchedPreview, PreviewError> {
    tokio::time::timeout(timeout, fetch_preview_inner(fetcher, source_url))
        .await
        .map_err(|_| PreviewError::Timeout)?
}

async fn fetch_preview_inner(
    fetcher: &dyn PreviewFetcher,
    source_url: &str,
) -> Result<FetchedPreview, PreviewError> {
    let mut url = Url::parse(source_url).map_err(|_| PreviewError::InvalidUrl)?;
    validate_url(&url)?;
    let mut redirects = 0;
    loop {
        let response = fetcher.fetch_once(url.clone()).await?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if redirects >= 3 {
                return Err(PreviewError::RedirectLimit);
            }
            let location = response
                .location
                .as_deref()
                .ok_or(PreviewError::InvalidUrl)?;
            let next = url.join(location).map_err(|_| PreviewError::InvalidUrl)?;
            validate_url(&next)?;
            url = next;
            redirects += 1;
            continue;
        }
        if !(200..=299).contains(&response.status) {
            return Err(PreviewError::Http);
        }
        let content_type = response
            .content_type
            .as_deref()
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(content_type.as_str(), "text/html" | "application/xhtml+xml") {
            return Err(PreviewError::NonHtml);
        }
        let body = &response.body[..response.body.len().min(MAX_PREVIEW_BODY_BYTES)];
        let html = String::from_utf8_lossy(body);
        let title = extract_title(&html).ok_or(PreviewError::MissingTitle)?;
        let domain = url.host_str().ok_or(PreviewError::InvalidUrl)?.to_owned();
        return Ok(FetchedPreview { domain, title });
    }
}

pub(crate) fn preview_from_fetch(source_url: String, fetched: FetchedPreview) -> LinkPreview {
    LinkPreview {
        url: source_url,
        domain: fetched.domain,
        title: fetched.title,
    }
}

pub(crate) struct NetworkFetcher;

impl PreviewFetcher for NetworkFetcher {
    fn fetch_once<'a>(
        &'a self,
        url: Url,
    ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>> {
        Box::pin(async move {
            validate_url(&url)?;
            let host = url.host_str().ok_or(PreviewError::InvalidUrl)?.to_owned();
            let port = url
                .port_or_known_default()
                .ok_or(PreviewError::InvalidUrl)?;
            let host_raw = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(&host);
            let is_ip = host_raw.parse::<IpAddr>().is_ok();
            let resolver = if is_ip {
                None
            } else {
                Some(resolve_public_host(host_raw, port).await?)
            };
            let mut builder = Client::builder()
                .redirect(Policy::none())
                .no_proxy()
                .connect_timeout(PREVIEW_TIMEOUT)
                .timeout(PREVIEW_TIMEOUT)
                .user_agent("VoiceLinkPreview/1.0");
            if let Some(ip) = resolver {
                builder = builder.resolve(&host, SocketAddr::new(ip, port));
            }
            let client = builder.build().map_err(|_| PreviewError::Network)?;
            let mut response = client
                .get(url)
                .header(ACCEPT, "text/html,application/xhtml+xml")
                .send()
                .await
                .map_err(map_reqwest_error)?;
            let status = response.status().as_u16();
            let content_type = header_string(response.headers(), CONTENT_TYPE);
            let location = header_string(response.headers(), LOCATION);
            let mut body = Vec::new();
            if (200..=299).contains(&status) {
                while let Some(chunk) = response.chunk().await.map_err(map_reqwest_error)? {
                    let remaining = MAX_PREVIEW_BODY_BYTES - body.len();
                    if remaining == 0 {
                        break;
                    }
                    if chunk.len() > remaining {
                        body.extend_from_slice(&chunk[..remaining]);
                        break;
                    }
                    body.extend_from_slice(&chunk);
                }
            }
            Ok(PreviewResponse {
                status,
                content_type,
                location,
                body,
            })
        })
    }
}

async fn resolve_public_host(host: &str, port: u16) -> Result<IpAddr, PreviewError> {
    let addresses = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| PreviewError::Network)?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(PreviewError::Network);
    }
    let mut selected = None;
    for address in addresses {
        if !is_public_ip(address.ip()) {
            return Err(PreviewError::Blocked);
        }
        if selected.is_none() {
            selected = Some(address.ip());
        }
    }
    selected.ok_or(PreviewError::Network)
}

fn map_reqwest_error(error: reqwest::Error) -> PreviewError {
    if error.is_timeout() {
        PreviewError::Timeout
    } else {
        PreviewError::Network
    }
}

fn header_string(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};

    #[derive(Default)]
    struct MockFetcher {
        responses: HashMap<String, Result<PreviewResponse, PreviewError>>,
        calls: Mutex<Vec<String>>,
        delay: Option<Duration>,
    }

    impl PreviewFetcher for MockFetcher {
        fn fetch_once<'a>(
            &'a self,
            url: Url,
        ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>
        {
            Box::pin(async move {
                self.calls.lock().unwrap().push(url.to_string());
                if let Some(delay) = self.delay {
                    tokio::time::sleep(delay).await;
                }
                self.responses
                    .get(url.as_str())
                    .cloned()
                    .unwrap_or(Err(PreviewError::Network))
            })
        }
    }

    fn response(status: u16, content_type: &str, body: &str) -> PreviewResponse {
        PreviewResponse {
            status,
            content_type: Some(content_type.to_owned()),
            location: None,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn extracts_first_http_url_and_trims_punctuation() {
        assert_eq!(
            extract_first_url("see (https://example.com/path). and http://second.test").as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(
            extract_first_url("https://example.com/a_(b), next").as_deref(),
            Some("https://example.com/a_(b)")
        );
        assert_eq!(
            extract_first_url("xhttps://ignored.test and http://kept.test!").as_deref(),
            Some("http://kept.test")
        );
        assert_eq!(
            extract_first_url("no link or ftp://example.com").as_deref(),
            None
        );
        assert_eq!(
            extract_first_url("&#x20;https://example.com").as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn blocks_private_and_metadata_destinations() {
        for url in [
            "file:///etc/passwd",
            "http://user:pass@example.com",
            "http://127.0.0.1",
            "http://10.0.0.1",
            "http://172.16.0.1",
            "http://192.168.1.1",
            "http://169.254.169.254",
            "http://100.100.100.200",
            "http://224.0.0.1",
            "http://[::1]",
            "http://[fe80::1]",
            "http://[fd00:ec2::254]",
            "http://[ff02::1]",
            "http://localhost",
            "http://printer.local",
        ] {
            assert!(
                validate_url(&Url::parse(url).unwrap()).is_err(),
                "{url} must be blocked"
            );
        }
        assert!(validate_url(&Url::parse("https://93.184.216.34/path").unwrap()).is_ok());
        assert!(validate_url(&Url::parse("https://example.com").unwrap()).is_ok());
        for ip in [
            "0.0.0.0",
            "100.64.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "240.0.0.1",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} must be blocked");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} must be public");
        }
    }

    #[test]
    fn title_normalization_strips_markup_decodes_entities_and_caps_length() {
        assert_eq!(
            extract_title("<html><title>  Hello <b>World</b> &amp; Friends&#33;  </title></html>")
                .as_deref(),
            Some("Hello World & Friends!")
        );
        assert_eq!(
            extract_title("<TITLE>Line\n\tOne &lt;3 &#x1F600;</TITLE>").as_deref(),
            Some("Line One <3 😀")
        );
        let long = format!("<title>{}</title>", "x".repeat(250));
        assert_eq!(extract_title(&long).unwrap().chars().count(), 200);
        assert_eq!(extract_title("<html><body>no title</body></html>"), None);
        assert_eq!(extract_title("<title>   </title>"), None);
    }

    #[test]
    fn pathological_punctuation_and_unclosed_titles_stay_capped() {
        let punctuation = format!("https://example.com/{}", ")".repeat(20_000));
        assert_eq!(
            extract_first_url(&punctuation).as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(extract_first_url(&"http:// ".repeat(20_000)), None);
        assert_eq!(extract_title(&"<title".repeat(20_000)), None);
        assert_eq!(extract_title(&"<titlex>".repeat(20_000)), None);
        assert_eq!(extract_title(&"<title>".repeat(20_000)), None);
    }

    #[tokio::test]
    async fn fetch_uses_mock_transport_redirects_and_limits() {
        let mut fetcher = MockFetcher::default();
        fetcher.responses.insert(
            "https://example.com/start".into(),
            Ok(PreviewResponse {
                status: 302,
                content_type: None,
                location: Some("/next".into()),
                body: Vec::new(),
            }),
        );
        fetcher.responses.insert(
            "https://example.com/next".into(),
            Ok(PreviewResponse {
                status: 301,
                content_type: None,
                location: Some("https://final.example/path".into()),
                body: Vec::new(),
            }),
        );
        fetcher.responses.insert(
            "https://final.example/path".into(),
            Ok(response(
                200,
                "text/html; charset=utf-8",
                "<title>Final</title>",
            )),
        );
        let preview = fetch_preview(&fetcher, "https://example.com/start")
            .await
            .unwrap();
        assert_eq!(preview.domain, "final.example");
        assert_eq!(preview.title, "Final");
        assert_eq!(fetcher.calls.lock().unwrap().len(), 3);

        let mut loop_fetcher = MockFetcher::default();
        for host in [
            "a.example",
            "b.example",
            "c.example",
            "d.example",
            "e.example",
        ] {
            let target = match host {
                "a.example" => "https://b.example",
                "b.example" => "https://c.example",
                "c.example" => "https://d.example",
                _ => "https://e.example",
            };
            let mut redirect = PreviewResponse {
                status: 302,
                content_type: None,
                location: Some(target.into()),
                body: Vec::new(),
            };
            if host == "e.example" {
                redirect.status = 200;
                redirect.location = None;
                redirect.content_type = Some("text/html".into());
                redirect.body = b"<title>Nope</title>".to_vec();
            }
            loop_fetcher
                .responses
                .insert(format!("https://{host}/"), Ok(redirect));
        }
        let error = fetch_preview(&loop_fetcher, "https://a.example/")
            .await
            .unwrap_err();
        assert_eq!(error, PreviewError::RedirectLimit);

        let blocked = MockFetcher::default();
        let error = fetch_preview(&blocked, "http://127.0.0.1/")
            .await
            .unwrap_err();
        assert_eq!(error, PreviewError::Blocked);
        assert!(blocked.calls.lock().unwrap().is_empty());

        let mut redirect_blocked = MockFetcher::default();
        redirect_blocked.responses.insert(
            "https://example.com/".into(),
            Ok(PreviewResponse {
                status: 302,
                content_type: None,
                location: Some("http://169.254.169.254/latest/meta-data".into()),
                body: Vec::new(),
            }),
        );
        let error = fetch_preview(&redirect_blocked, "https://example.com/")
            .await
            .unwrap_err();
        assert_eq!(error, PreviewError::Blocked);
        assert_eq!(redirect_blocked.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn fetch_enforces_html_cap_timeout_and_missing_title() {
        let mut fetcher = MockFetcher::default();
        fetcher.responses.insert(
            "https://example.com/json".into(),
            Ok(response(200, "application/json", "{\"title\":\"x\"}")),
        );
        fetcher.responses.insert(
            "https://example.com/missing".into(),
            Ok(response(200, "text/html", "<p>no title</p>")),
        );
        fetcher.responses.insert(
            "https://example.com/404".into(),
            Ok(response(404, "text/html", "<title>x</title>")),
        );
        let mut huge = "<title>Early</title>".to_owned();
        huge.push_str(&"a".repeat(MAX_PREVIEW_BODY_BYTES + 100));
        fetcher.responses.insert(
            "https://example.com/huge-early".into(),
            Ok(response(200, "text/html", &huge)),
        );
        let mut late = "a".repeat(MAX_PREVIEW_BODY_BYTES);
        late.push_str("<title>Late</title>");
        fetcher.responses.insert(
            "https://example.com/huge-late".into(),
            Ok(response(200, "text/html", &late)),
        );

        assert_eq!(
            fetch_preview(&fetcher, "https://example.com/json")
                .await
                .unwrap_err(),
            PreviewError::NonHtml
        );
        assert_eq!(
            fetch_preview(&fetcher, "https://example.com/missing")
                .await
                .unwrap_err(),
            PreviewError::MissingTitle
        );
        assert_eq!(
            fetch_preview(&fetcher, "https://example.com/404")
                .await
                .unwrap_err(),
            PreviewError::Http
        );
        assert_eq!(
            fetch_preview(&fetcher, "https://example.com/huge-early")
                .await
                .unwrap()
                .title,
            "Early"
        );
        assert_eq!(
            fetch_preview(&fetcher, "https://example.com/huge-late")
                .await
                .unwrap_err(),
            PreviewError::MissingTitle
        );

        let slow = MockFetcher {
            delay: Some(Duration::from_millis(200)),
            ..MockFetcher::default()
        };
        let error =
            fetch_preview_with_timeout(&slow, "https://example.com/", Duration::from_millis(10))
                .await
                .unwrap_err();
        assert_eq!(error, PreviewError::Timeout);
    }

    #[tokio::test]
    async fn disabled_config_does_not_fetch() {
        let config = PreviewConfig::disabled();
        assert_eq!(config.fetch("https://example.com/").await, None);
    }

    #[test]
    fn preview_metadata_keeps_source_url_and_final_domain() {
        let preview = preview_from_fetch(
            "https://source.example/page".into(),
            FetchedPreview {
                domain: "final.example".into(),
                title: "Title".into(),
            },
        );
        assert_eq!(preview.url, "https://source.example/page");
        assert_eq!(preview.domain, "final.example");
        assert_eq!(preview.title, "Title");
    }
}
