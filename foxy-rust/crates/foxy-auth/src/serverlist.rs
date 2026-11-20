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
    pub cities: Vec<City>,
}

pub async fn fetch_server_list() -> anyhow::Result<Vec<Country>> {
    let url = endpoints::serverlist_url();
    let client = crate::http_client().map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Application,
            format!("could not create the server-list HTTP client: {e}"),
        );
        e
    })?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_mozilla_vpn_headers(client.get(&url))
    })
    .await
    .map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Application,
            format!("server-list request failed: {e}"),
        );
        e
    })?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Application,
            format!("server-list request returned HTTP {}", status.as_u16()),
        );
        anyhow::bail!("server list returned HTTP {}", status.as_u16());
    }
    let envelope: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Application,
            format!("server-list response was malformed: {e}"),
        );
        anyhow::anyhow!("server list response was malformed: {e}")
    })?;
    let data = envelope
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| {
            foxy_core::log::error_at(
                foxy_core::log::Layer::Application,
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
                for city in &mut c.cities {
                    let before = city.servers.len();
                    city.servers.retain(|s| !s.quarantined);
                    quarantined += before - city.servers.len();
                    city.servers
                        .retain(|s| !s.hostname.trim().is_empty() && (1..=65535).contains(&s.port));
                    city.servers
                        .retain(|s| s.protocols.iter().all(|p| (1..=65535).contains(&p.port)));
                }
                c.cities.retain(|city| !city.servers.is_empty());
                if c.cities.is_empty() {
                    malformed += 1;
                    continue;
                }
                countries.push(c);
            }
            Ok(_) => malformed += 1,
            Err(_) => malformed += 1,
        }
    }
    if malformed > 0 {
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Application,
            format!("server-list contained {malformed} malformed country record(s)"),
        );
    }
    if quarantined > 0 {
        foxy_core::log::debug_at(
            foxy_core::log::Layer::Application,
            format!("server-list removed {quarantined} quarantined edge(s)"),
        );
    }
    if countries.is_empty() {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Application,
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
    foxy_core::log::info_at(
        foxy_core::log::Layer::Application,
        format!(
            "server-list loaded countries={} cities={} servers={}",
            countries.len(),
            city_count,
            server_count
        ),
    );
    Ok(countries)
}
