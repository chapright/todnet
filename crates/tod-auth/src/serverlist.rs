//! Remote Settings server list. Matches Go `internal/vpnclient/serverlist.go`:
//! one record per country, `data` envelope, quarantined edges skipped.

use serde::{Deserialize, Serialize};

use crate::endpoints;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Protocol {
    pub name: String,
    pub host: String,
    pub port: i64,
    #[serde(default)]
    pub scheme: Option<String>,
    #[serde(rename = "templateString", default)]
    pub template_string: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub hostname: String,
    pub port: i64,
    #[serde(default)]
    pub quarantined: bool,
    #[serde(default)]
    pub protocols: Vec<Protocol>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct City {
    pub name: String,
    pub code: String,
    #[serde(default)]
    pub servers: Vec<Server>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Country {
    pub name: String,
    pub code: String,
    #[serde(default)]
    pub filter_expression: Option<String>,
    #[serde(default)]
    pub cities: Vec<City>,
}

/// Extract the Firefox version advertised in `FASTLY_SOLVER_USER_AGENT`
/// (single source of truth for Remote Settings `env.version` filtering).
fn advertised_firefox_version() -> &'static str {
    endpoints::FASTLY_SOLVER_USER_AGENT
        .split("Firefox/")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("159.0")
}

/// Compare two version strings using Mozilla's toolkit version ordering
/// (`Services.vc.compare`): dot-separated parts where numeric parts compare
/// numerically, optional pre-release suffix (`a`/`b`/`pre` etc.) sorts
/// before a release part, and missing trailing parts default to `0`.
fn compare_mozilla_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse_part(s: &str) -> (i64, &str, i64, &str) {
        let s = s.trim();
        let num_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let num_a = s[..num_end].parse::<i64>().unwrap_or(0);
        let rest = &s[num_end..];
        if rest.is_empty() {
            return (num_a, "", 0, "");
        }
        let str_end = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let str_a = &rest[..str_end];
        let rest2 = &rest[str_end..];
        let num_b_end = rest2
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest2.len());
        let num_b = rest2[..num_b_end].parse::<i64>().unwrap_or(0);
        let extra = &rest2[num_b_end..];
        (num_a, str_a, num_b, extra)
    }
    fn cmp_str_part(a: &str, b: &str) -> std::cmp::Ordering {
        // In Mozilla versionCompare, an empty string part (release) sorts
        // *after* any non-empty pre-release tag ("a", "b", "pre", ...).
        match (a.is_empty(), b.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => a.cmp(b),
        }
    }
    let pa: Vec<&str> = a.split('.').collect();
    let pb: Vec<&str> = b.split('.').collect();
    let max_len = pa.len().max(pb.len());
    for i in 0..max_len {
        let (na1, sa, na2, ea) = parse_part(pa.get(i).copied().unwrap_or("0"));
        let (nb1, sb, nb2, eb) = parse_part(pb.get(i).copied().unwrap_or("0"));
        let ord = na1
            .cmp(&nb1)
            .then_with(|| cmp_str_part(sa, sb))
            .then_with(|| na2.cmp(&nb2))
            .then_with(|| cmp_str_part(ea, eb));
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// Evaluate the subset of Firefox Remote Settings JEXL `filter_expression`
/// used by `vpn-serverlist`: `env.version|versionCompare("X") <op> 0`.
/// Returns `None` when the expression is unrecognized so the caller can
/// apply a safe fallback instead of silently dropping records.
fn eval_filter_expression(expr: &str, client_version: &str) -> Option<bool> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Some(true);
    }
    let rest = expr.strip_prefix("env.version|versionCompare(")?;
    let (target_raw, after_paren) = rest.split_once(')')?;
    let target = target_raw
        .trim()
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            target_raw
                .trim()
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })?;
    let after = after_paren.trim();
    let (op, rhs_raw) = if let Some(r) = after.strip_prefix(">=") {
        (">=", r)
    } else if let Some(r) = after.strip_prefix("<=") {
        ("<=", r)
    } else if let Some(r) = after.strip_prefix("==") {
        ("==", r)
    } else if let Some(r) = after.strip_prefix("!=") {
        ("!=", r)
    } else if let Some(r) = after.strip_prefix('>') {
        (">", r)
    } else {
        let r = after.strip_prefix('<')?;
        ("<", r)
    };
    let rhs: i32 = rhs_raw.trim().parse().ok()?;
    let cmp = match compare_mozilla_versions(client_version, target) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    Some(match op {
        ">=" => cmp >= rhs,
        "<=" => cmp <= rhs,
        "==" => cmp == rhs,
        "!=" => cmp != rhs,
        ">" => cmp > rhs,
        "<" => cmp < rhs,
        _ => return None,
    })
}

/// Apply Remote Settings `filter_expression` per country code:
/// - Explicitly matching records (`Some(true)`) win.
/// - If a country has only unparseable (`None`) records, keep them as a safe
///   fallback.
/// - If a country's only usable record(s) evaluated `Some(false)` (e.g. the
///   matching record was quarantined or missing), keep them as a safe
///   fallback rather than losing the country entirely.
fn apply_filter_expressions(countries: Vec<Country>, client_version: &str) -> Vec<Country> {
    let mut matched_cc = std::collections::HashSet::new();
    let mut unknown_cc = std::collections::HashSet::new();
    let evaluated: Vec<(Country, Option<bool>)> = countries
        .into_iter()
        .map(|c| {
            let verdict = c
                .filter_expression
                .as_deref()
                .map(|expr| eval_filter_expression(expr, client_version))
                .unwrap_or(Some(true));
            let cc = c.code.to_ascii_uppercase();
            match verdict {
                Some(true) => {
                    matched_cc.insert(cc);
                }
                None => {
                    unknown_cc.insert(cc);
                }
                Some(false) => {}
            }
            (c, verdict)
        })
        .collect();

    evaluated
        .into_iter()
        .filter(|(c, verdict)| {
            let cc = c.code.to_ascii_uppercase();
            match verdict {
                Some(true) => true,
                None => !matched_cc.contains(&cc),
                Some(false) => !matched_cc.contains(&cc) && !unknown_cc.contains(&cc),
            }
        })
        .map(|(c, _)| c)
        .collect()
}

#[derive(Debug)]
pub enum FetchOutcome {
    Modified {
        countries: Vec<Country>,
        etag: Option<String>,
    },
    NotModified,
}

pub async fn fetch_server_list() -> anyhow::Result<Vec<Country>> {
    match fetch_server_list_if_modified(None).await? {
        FetchOutcome::Modified { countries, .. } => Ok(countries),
        FetchOutcome::NotModified => anyhow::bail!("server list returned unexpected 304"),
    }
}

pub async fn fetch_server_list_if_modified(
    if_none_match: Option<&str>,
) -> anyhow::Result<FetchOutcome> {
    let url = endpoints::serverlist_url();
    fetch_server_list_at(&url, if_none_match).await
}

async fn fetch_server_list_at(
    url: &str,
    if_none_match: Option<&str>,
) -> anyhow::Result<FetchOutcome> {
    let client = crate::http_client().map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Application,
            format!("could not create the server-list HTTP client: {e}"),
        );
        e
    })?;
    let if_none_match = if_none_match
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let resp = crate::fastly::send_with_challenge(url, || {
        let mut req = endpoints::apply_mozilla_vpn_headers(client.get(url));
        if let Some(etag) = if_none_match.as_deref() {
            req = req.header("If-None-Match", etag);
        }
        req
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Application,
            format!("server-list request failed: {e}"),
        );
        e
    })?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        tod_core::log::debug_at(
            tod_core::log::Layer::Application,
            "server-list unchanged (HTTP 304 Not Modified)",
        );
        return Ok(FetchOutcome::NotModified);
    }
    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        tod_core::log::error_at(
            tod_core::log::Layer::Application,
            format!("server-list request returned HTTP {}", status.as_u16()),
        );
        anyhow::bail!("server list returned HTTP {}", status.as_u16());
    }
    let envelope: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Application,
            format!("server-list response was malformed: {e}"),
        );
        anyhow::anyhow!("server list response was malformed: {e}")
    })?;
    let data = envelope
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| {
            tod_core::log::error_at(
                tod_core::log::Layer::Application,
                "server-list response did not contain a data array",
            );
            anyhow::anyhow!("server list response did not contain a data array")
        })?;

    let mut countries = Vec::new();
    let mut malformed = 0usize;
    let mut quarantined = 0usize;
    for raw in data {
        match serde_json::from_value::<Country>(raw.clone()) {
            Ok(mut c) if !c.code.is_empty() && !c.cities.is_empty() => {
                // Strip quarantined edges so they can never be dialled. Also
                // drop records with an unusable port or no hostname: a bad
                // record used to survive until connect failed at dial time.
                let mut country_quarantined = 0usize;
                // Normalize upstream typo ("Recomended Location/City").
                if c.name.contains("Recomended") {
                    c.name = c.name.replace("Recomended", "Recommended");
                }
                for city in &mut c.cities {
                    if city.name.contains("Recomended") {
                        city.name = city.name.replace("Recomended", "Recommended");
                    }
                    let before = city.servers.len();
                    city.servers.retain(|s| !s.quarantined);
                    let removed = before - city.servers.len();
                    quarantined += removed;
                    country_quarantined += removed;
                    city.servers
                        .retain(|s| !s.hostname.trim().is_empty() && (1..=65535).contains(&s.port));
                    city.servers
                        .retain(|s| s.protocols.iter().all(|p| (1..=65535).contains(&p.port)));
                }
                c.cities.retain(|city| !city.servers.is_empty());
                if c.cities.is_empty() {
                    // A country emptied solely by quarantined servers is
                    // valid (just temporarily unavailable), not malformed.
                    if country_quarantined == 0 {
                        malformed += 1;
                    }
                    continue;
                }
                countries.push(c);
            }
            Ok(_) => malformed += 1,
            Err(_) => malformed += 1,
        }
    }
    if malformed > 0 {
        tod_core::log::warn_at(
            tod_core::log::Layer::Application,
            format!("server-list contained {malformed} malformed country record(s)"),
        );
    }
    if quarantined > 0 {
        tod_core::log::debug_at(
            tod_core::log::Layer::Application,
            format!("server-list removed {quarantined} quarantined edge(s)"),
        );
    }
    let countries = apply_filter_expressions(countries, advertised_firefox_version());
    if countries.is_empty() {
        tod_core::log::error_at(
            tod_core::log::Layer::Application,
            "server-list contained no usable countries",
        );
        anyhow::bail!("server list was empty");
    }
    let city_count: usize = countries.iter().map(|c| c.cities.len()).sum();
    let server_count: usize = countries
        .iter()
        .flat_map(|c| c.cities.iter())
        .map(|city| city.servers.len())
        .sum();
    tod_core::log::info_at(
        tod_core::log::Layer::Application,
        format!(
            "server-list loaded countries={} cities={} servers={}",
            countries.len(),
            city_count,
            server_count
        ),
    );
    Ok(FetchOutcome::Modified { countries, etag })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_country(code: &str, name: &str, host: &str, filter: Option<&str>) -> Country {
        Country {
            name: name.to_string(),
            code: code.to_string(),
            filter_expression: filter.map(str::to_string),
            cities: vec![City {
                name: name.to_string(),
                code: code.to_string(),
                servers: vec![Server {
                    hostname: host.to_string(),
                    port: 2499,
                    quarantined: false,
                    protocols: Vec::new(),
                }],
            }],
        }
    }

    #[test]
    fn mozilla_version_compare_orders_prereleases_before_releases() {
        use std::cmp::Ordering;
        assert_eq!(
            compare_mozilla_versions("151.0a1", "151.0a2"),
            Ordering::Less
        );
        assert_eq!(
            compare_mozilla_versions("151.0a2", "151.0b1"),
            Ordering::Less
        );
        assert_eq!(compare_mozilla_versions("151.0b1", "151.0"), Ordering::Less);
        assert_eq!(compare_mozilla_versions("151.0", "151.0.1"), Ordering::Less);
        assert_eq!(
            compare_mozilla_versions("159.0", "151.0a1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_mozilla_versions("151.0", "151.0.0"),
            Ordering::Equal
        );
    }

    #[test]
    fn filter_expression_selects_matching_us_endpoint() {
        let records = vec![
            mock_country(
                "US",
                "CatchAll Anycast",
                "p.m1.fastly-masque.net",
                Some(r#"env.version|versionCompare("151.0a1") < 0"#),
            ),
            mock_country(
                "US",
                "United States",
                "us.m1.fastly-masque.net",
                Some(r#"env.version|versionCompare("151.0a1") >= 0"#),
            ),
        ];

        let modern = apply_filter_expressions(records.clone(), "159.0");
        assert_eq!(modern.len(), 1);
        assert_eq!(
            modern[0].cities[0].servers[0].hostname,
            "us.m1.fastly-masque.net"
        );

        let legacy = apply_filter_expressions(records, "150.0");
        assert_eq!(legacy.len(), 1);
        assert_eq!(
            legacy[0].cities[0].servers[0].hostname,
            "p.m1.fastly-masque.net"
        );
    }

    #[test]
    fn filter_expression_keeps_safe_fallback_when_unparseable_or_only_option() {
        let unknown = vec![mock_country(
            "US",
            "Unknown Expr",
            "fallback.example.net",
            Some("env.channel == 'nightly'"),
        )];
        let kept = apply_filter_expressions(unknown, "159.0");
        assert_eq!(kept.len(), 1);
        assert_eq!(
            kept[0].cities[0].servers[0].hostname,
            "fallback.example.net"
        );

        // If the >= 0 record is absent, the < 0 record survives as fallback.
        let only_legacy = vec![mock_country(
            "US",
            "CatchAll Anycast",
            "p.m1.fastly-masque.net",
            Some(r#"env.version|versionCompare("151.0a1") < 0"#),
        )];
        let fallback = apply_filter_expressions(only_legacy, "159.0");
        assert_eq!(fallback.len(), 1);
        assert_eq!(
            fallback[0].cities[0].servers[0].hostname,
            "p.m1.fastly-masque.net"
        );
    }

    #[tokio::test]
    async fn server_list_sends_if_none_match_handles_304_and_excludes_quarantined() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = serde_json::json!({
            "data": [
                {
                    "code": "MY",
                    "name": "Malaysia",
                    "cities": [{
                        "code": "KUL",
                        "name": "Malaysia",
                        "servers": [{ "hostname": "kul98.example", "port": 2499, "quarantined": true }]
                    }]
                },
                {
                    "code": "DE",
                    "name": "Germany",
                    "cities": [{
                        "code": "MUC",
                        "name": "Germany",
                        "servers": [{ "hostname": "muc139.example", "port": 2499, "quarantined": false }]
                    }]
                }
            ]
        })
        .to_string();
        let server = tokio::spawn(async move {
            // Request 1: 200 OK with ETag
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf1 = [0u8; 2048];
            let _ = s1.read(&mut buf1).await;
            let r1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s1.write_all(r1.as_bytes()).await;

            // Request 2: assert If-None-Match header and reply 304
            let (mut s2, _) = listener.accept().await.unwrap();
            let mut buf2 = [0u8; 2048];
            let n2 = s2.read(&mut buf2).await.unwrap();
            let req2 = String::from_utf8_lossy(&buf2[..n2]).to_ascii_lowercase();
            assert!(
                req2.contains("if-none-match: \"v1\""),
                "expected If-None-Match header, got: {req2}"
            );
            let _ = s2
                .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n")
                .await;
        });

        let url = format!("http://{addr}/records");
        let first = fetch_server_list_at(&url, None).await.unwrap();
        let etag = match first {
            FetchOutcome::Modified { countries, etag } => {
                assert_eq!(etag.as_deref(), Some("\"v1\""));
                assert_eq!(countries.len(), 1);
                assert_eq!(countries[0].code, "DE");
                etag
            }
            FetchOutcome::NotModified => panic!("expected 200 Modified"),
        };

        let second = fetch_server_list_at(&url, etag.as_deref()).await.unwrap();
        assert!(matches!(second, FetchOutcome::NotModified));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn server_list_fixes_upstream_recomended_typo() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = serde_json::json!({
            "data": [{
                "code": "REC",
                "name": "Recomended Location",
                "cities": [{
                    "code": "REC",
                    "name": "Recomended City",
                    "servers": [{ "hostname": "p.m1.example", "port": 2499, "quarantined": false }]
                }]
            }]
        })
        .to_string();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let r = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(r.as_bytes()).await;
        });
        let url = format!("http://{addr}/records");
        match fetch_server_list_at(&url, None).await.unwrap() {
            FetchOutcome::Modified { countries, .. } => {
                assert_eq!(countries[0].name, "Recommended Location");
                assert_eq!(countries[0].cities[0].name, "Recommended City");
            }
            FetchOutcome::NotModified => panic!("expected 200 Modified"),
        }
        server.await.unwrap();
    }
}
