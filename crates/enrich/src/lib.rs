//! IGDB metadata & cover-art client (BUILD_SPEC §13).
//!
//! IGDB is Twitch-owned, so it needs a free Twitch developer app for OAuth
//! (client-credentials flow). This crate is pure HTTP: given credentials it
//! fetches a token, resolves a game's cover by name, and downloads image bytes.
//! Caching (don't refetch), local art storage, and DB writes are the caller's
//! job — enrichment must be async, non-blocking, and degrade gracefully to a
//! placeholder when unreachable (§13), all of which the app layer handles.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

/// Twitch/IGDB OAuth credentials. Read from local config/env by the caller —
/// never hard-coded (§13).
#[derive(Debug, Clone, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
}

/// A resolved cover: IGDB game id + the image id used to build an art URL.
#[derive(Debug, Clone)]
pub struct Cover {
    pub igdb_id: i64,
    pub image_id: String,
}

fn agent() -> Result<ureq::Agent, String> {
    let connector = native_tls::TlsConnector::new().map_err(|e| format!("tls init: {e}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(connector))
        .timeout(Duration::from_secs(15))
        .build())
}

/// Exchange client credentials for an app access token (client-credentials flow).
pub fn fetch_token(creds: &Credentials) -> Result<String, String> {
    #[derive(Deserialize)]
    struct TokenResp {
        access_token: String,
    }

    let url = format!(
        "https://id.twitch.tv/oauth2/token?client_id={}&client_secret={}&grant_type=client_credentials",
        urlencode(&creds.client_id),
        urlencode(&creds.client_secret),
    );
    let resp = agent()?
        .post(&url)
        .call()
        .map_err(|e| format!("token request: {e}"))?;
    let parsed: TokenResp = resp
        .into_json()
        .map_err(|e| format!("token parse: {e}"))?;
    Ok(parsed.access_token)
}

/// Resolve a game's cover art by name. Returns `Ok(None)` if IGDB has no match.
pub fn resolve_cover(
    creds: &Credentials,
    token: &str,
    name: &str,
) -> Result<Option<Cover>, String> {
    #[derive(Deserialize)]
    struct CoverField {
        image_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct GameRow {
        id: i64,
        cover: Option<CoverField>,
    }

    // Apicalypse query body. `search` ranks by relevance; we take the top hit.
    let body = format!(
        "search \"{}\"; fields id,name,cover.image_id; limit 1;",
        name.replace('"', " ")
    );

    let resp = agent()?
        .post("https://api.igdb.com/v4/games")
        .set("Client-ID", &creds.client_id)
        .set("Authorization", &format!("Bearer {token}"))
        .send_string(&body)
        .map_err(|e| format!("igdb query: {e}"))?;

    let rows: Vec<GameRow> = resp.into_json().map_err(|e| format!("igdb parse: {e}"))?;
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    match row.cover.and_then(|c| c.image_id) {
        Some(image_id) => Ok(Some(Cover {
            igdb_id: row.id,
            image_id,
        })),
        None => Ok(None),
    }
}

/// The public cover-art URL for an image id at "cover_big" size (264×374).
pub fn cover_url(image_id: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/t_cover_big/{image_id}.jpg")
}

/// Download the bytes at `url` (used for cover images).
pub fn download(url: &str) -> Result<Vec<u8>, String> {
    let resp = agent()?
        .get(url)
        .call()
        .map_err(|e| format!("download {url}: {e}"))?;
    let mut buf = Vec::new();
    use std::io::Read;
    resp.into_reader()
        .take(16 * 1024 * 1024) // 16 MB cap — cover art is tiny; guard runaways.
        .read_to_end(&mut buf)
        .map_err(|e| format!("read body: {e}"))?;
    Ok(buf)
}

/// Minimal percent-encoding for the few characters that can appear in a Twitch
/// client id/secret when placed in a query string.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_url_is_well_formed() {
        assert_eq!(
            cover_url("co1abc"),
            "https://images.igdb.com/igdb/image/upload/t_cover_big/co1abc.jpg"
        );
    }

    #[test]
    fn urlencode_escapes_reserved() {
        assert_eq!(urlencode("abcABC123-_.~"), "abcABC123-_.~");
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
    }
}
