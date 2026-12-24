fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    hex
}

pub mod brave;
pub mod update;
pub mod date_filter;
pub mod explore;
pub mod links;
pub mod llm;
pub mod rerank;
pub mod storyboard;
pub mod text_parsing;
pub mod youtube_extra;

use anyhow::{anyhow, Context, Result};
use fs2::FileExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, path::PathBuf as StdPathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Video {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    /// Data exata de publicação em ISO 8601, quando consultada (filtro de período).
    #[serde(
        default,
        rename = "publishedAt",
        alias = "published_at",
        skip_serializing_if = "Option::is_none"
    )]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storyboard: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub duration: f64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub query: String,
    #[serde(default)]
    pub queries: Vec<String>,
    pub videos: Vec<Video>,
    #[serde(default)]
    pub scores: BTreeMap<String, f64>,
    #[serde(default, alias = "score_reasons")]
    pub score_reasons: BTreeMap<String, String>,
    #[serde(default, alias = "model_scores")]
    pub model_scores: BTreeMap<String, BTreeMap<String, f64>>,
    #[serde(default, alias = "created_at", with = "iso_millis")]
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub query: String,
    pub count: usize,
    #[serde(default, alias = "created_at", with = "iso_millis")]
    pub created_at: u64,
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Formata milissegundos desde a época como ISO 8601 UTC com fração de segundo.
pub fn iso_from_millis(ms: u64) -> String {
    let secs = ms / 1000;
    let millis = ms % 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Converte uma data ISO 8601 UTC (`YYYY-MM-DDTHH:MM:SS[.fff]Z`) em milissegundos.
pub fn millis_from_iso(value: &str) -> Option<u64> {
    let text = value.trim();
    let text = text.strip_suffix('Z').or_else(|| text.strip_suffix('z'))?;
    let (date, time) = text.split_once('T').or_else(|| text.split_once(' '))?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, fraction) = match time.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (time, None),
    };
    let mut time_parts = clock.split(':');
    let hour: u64 = time_parts.next()?.parse().ok()?;
    let minute: u64 = time_parts.next()?.parse().ok()?;
    let second: u64 = time_parts.next()?.parse().ok()?;
    if time_parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let millis = match fraction {
        Some(fraction) => {
            if fraction.is_empty() || !fraction.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let padded = format!("{fraction:0<3}");
            padded[..3].parse::<u64>().ok()?
        }
        None => 0,
    };
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    Some(days as u64 * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis)
}

pub mod iso_millis {
    use serde::{Deserialize, Deserializer, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Repr {
        Number(u64),
        Text(String),
    }

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::iso_from_millis(*value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        match Repr::deserialize(deserializer)? {
            Repr::Number(value) => Ok(value),
            Repr::Text(text) => super::millis_from_iso(&text)
                .ok_or_else(|| serde::de::Error::custom(format!("Data ISO 8601 inválida: {text}"))),
        }
    }
}

fn write_swift_value(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        Value::Number(v) => out.push_str(&v.to_string()),
        Value::String(v) => out.push_str(&serde_json::to_string(v).unwrap_or_default()),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                write_swift_value(item, indent + 2, out);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            out.push_str("{\n");
            for (index, key) in keys.iter().enumerate() {
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push_str(" : ");
                write_swift_value(&map[*key], indent + 2, out);
                if index + 1 < keys.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
    }
}

/// Formata JSON no estilo do JSONEncoder do Swift: duas espaços, chaves
/// ordenadas, `"chave" : valor` e barras sem escape.
pub fn to_swift_json(value: &impl Serialize) -> Result<String> {
    let value = serde_json::to_value(value)?;
    let mut out = String::new();
    write_swift_value(&value, 0, &mut out);
    out.push('\n');
    Ok(out)
}

pub fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(to_swift_json(value)?.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

pub fn validate_video_id(id: &str) -> Result<()> {
    if id.len() != 11
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(anyhow!("ID de vídeo inválido"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CacheEntry {
    #[serde(alias = "stored_at")]
    stored_at: u64,
    body: String,
}

impl Store {
    pub fn new() -> Result<Self> {
        Ok(Self::at(Self::default_root()?))
    }

    pub fn at(root: impl Into<StdPathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn default_root() -> Result<PathBuf> {
        std::env::var_os("YTKB_SUPPORT_DIR")
            .map(PathBuf::from)
            .or_else(|| dirs::data_dir().map(|p| p.join("YTKB")))
            .context("Diretório de dados indisponível")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn validate_session_id(id: &str) -> Result<()> {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(anyhow!("Identificador de sessão inválido"));
        }
        Ok(())
    }

    pub fn session_path(&self, id: &str) -> Result<PathBuf> {
        Self::validate_session_id(id)?;
        Ok(self.root.join("sessions").join(format!("{id}.json")))
    }

    /// Caminho do pedido de seleção: `requests/<sessão>.json`.
    pub fn request_path(&self, id: &str) -> Result<PathBuf> {
        Self::validate_session_id(id)?;
        Ok(self.root.join("requests").join(format!("{id}.json")))
    }

    /// Progresso salvo pelo YTPicker: `requests/<sessão>.progress.json`.
    pub fn request_progress_path(&self, id: &str) -> Result<PathBuf> {
        Self::validate_session_id(id)?;
        Ok(self
            .root
            .join("requests")
            .join(format!("{id}.progress.json")))
    }

    pub fn video_dir(&self, id: &str) -> Result<PathBuf> {
        validate_video_id(id)?;
        Ok(self.root.join("videos").join(id))
    }

    pub fn video_file(&self, id: &str, name: &str) -> Result<PathBuf> {
        if name.is_empty()
            || name.contains("..")
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        {
            return Err(anyhow!("Nome de arquivo de vídeo inválido"));
        }
        Ok(self.video_dir(id)?.join(name))
    }

    pub fn save_session(&self, session: &Session) -> Result<()> {
        write_json_atomic(&self.session_path(&session.id)?, session)
    }

    pub fn load_session(&self, id: &str) -> Result<Session> {
        Ok(serde_json::from_slice(&fs::read(self.session_path(id)?)?)?)
    }

    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>> {
        let directory = self.root.join("sessions");
        if !directory.is_dir() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<_> = fs::read_dir(&directory)?
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .filter_map(|entry| {
                let path = entry.path();
                let id = path.file_stem()?.to_str()?.to_owned();
                if Self::validate_session_id(&id).is_err() {
                    return None;
                }
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let session: Session = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
                let created_at = if session.created_at == 0 {
                    modified
                } else {
                    session.created_at
                };
                Some(SessionSummary {
                    id,
                    query: session.query,
                    count: session.videos.len(),
                    created_at,
                })
            })
            .collect();
        entries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        entries.truncate(limit);
        Ok(entries)
    }

    fn cache_file(&self, kind: &str, key: &str) -> Result<PathBuf> {
        if kind.is_empty()
            || !kind
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(anyhow!("Tipo de cache inválido"));
        }
        let digest = Sha256::digest(key.as_bytes());
        Ok(self
            .root
            .join("cache")
            .join(kind)
            .join(format!("{}.json", hex_digest(&digest))))
    }

    pub fn cache_get(&self, kind: &str, key: &str, ttl_secs: u64) -> Result<Option<String>> {
        let path = self.cache_file(kind, key)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let entry: CacheEntry = serde_json::from_slice(&bytes)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        if now.saturating_sub(entry.stored_at) > ttl_secs {
            let _ = fs::remove_file(path);
            return Ok(None);
        }
        Ok(Some(entry.body))
    }

    pub fn cache_put(&self, kind: &str, key: &str, body: &str) -> Result<()> {
        let path = self.cache_file(kind, key)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        write_json_atomic(
            &path,
            &CacheEntry {
                stored_at: now,
                body: body.to_owned(),
            },
        )
    }

    pub fn cache_clear(&self) -> Result<usize> {
        let directory = self.root.join("cache");
        if !directory.is_dir() {
            return Ok(0);
        }
        fn count_files(path: &Path) -> usize {
            fs::read_dir(path)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| {
                            if entry.path().is_dir() {
                                count_files(&entry.path())
                            } else {
                                1
                            }
                        })
                        .sum()
                })
                .unwrap_or(0)
        }
        let count = count_files(&directory);
        fs::remove_dir_all(directory)?;
        Ok(count)
    }
}

pub struct Client {
    http: reqwest::Client,
}

fn cache_ttl() -> u64 {
    std::env::var("YTKB_CACHE_TTL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600)
}

fn cache_enabled() -> bool {
    !std::env::var("YTKB_NO_CACHE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

pub(crate) fn file_is_fresh(path: &Path, ttl_secs: u64) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age.as_secs() <= ttl_secs)
}

/// Remove caracteres inadequados de um código de idioma para uso em nome de arquivo.
pub(crate) fn safe_language(code: &str) -> String {
    let cleaned: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "und".into()
    } else {
        cleaned
    }
}

/// Ordem ao escolher entre transcrições salvas: idioma preferido (o áudio
/// original do vídeo), depois português, inglês e os demais.
pub fn transcript_language_rank(language: &str, preferred: Option<&str>) -> u8 {
    if preferred.is_some_and(|preferred| language_matches(language, preferred)) {
        return 0;
    }
    let language = normalize_language(language);
    if language.starts_with("pt") {
        1
    } else if language == "en" || language.starts_with("en-") {
        2
    } else {
        3
    }
}

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/130.0.0.0 Safari/537.36";
const WEB_CLIENT_VERSION: &str = "2.20260101.00.00";

/// Idioma/região para as chamadas InnerTube. Consultas em chinês usam
/// `gl=TW` porque `gl=CN` devolve uma página de erro sem resultados.
fn locale_for_query(query: &str) -> (&'static str, &'static str) {
    if query.chars().any(|c| {
        matches!(
            c as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
        )
    }) {
        ("zh", "TW")
    } else {
        ("pt", "BR")
    }
}

fn build_search_payload(client_version: &str, query: &str, age: Option<&str>) -> Result<Value> {
    let filter = age.map(search_age_filter).transpose()?;
    let (hl, gl) = locale_for_query(query);
    let mut payload = serde_json::json!({
        "context": {
            "client": {
                "clientName": "WEB",
                "clientVersion": client_version,
                "hl": hl,
                "gl": gl
            },
            "user": {"lockedSafetyMode": false}
        },
        "query": query
    });
    if let Some(filter) = filter {
        payload["params"] = Value::String(filter.to_owned());
    }
    Ok(payload)
}

impl Client {
    pub fn new() -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(BROWSER_UA)
                .connect_timeout(std::time::Duration::from_secs(15))
                .timeout(std::time::Duration::from_secs(60))
                .build()?,
        })
    }

    fn page_cache_key(url: &str, params: &[(&str, &str)]) -> String {
        let mut pairs: Vec<_> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        pairs.sort();
        format!("{url}?{}", pairs.join("&"))
    }

    async fn page(&self, url: &str, params: &[(&str, &str)]) -> Result<String> {
        let cache_key = Self::page_cache_key(url, params);
        let store = Store::new().ok();
        if cache_enabled() {
            if let Some(store) = &store {
                if let Ok(Some(body)) = store.cache_get("pages", &cache_key, cache_ttl()) {
                    return Ok(body);
                }
            }
        }
        pace().await?;
        let response = self.http.get(url).query(params).send().await?;
        if response.status().as_u16() == 429 {
            defer_requests(45_000).await?;
            return Err(anyhow!(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
            ));
        }
        let body = response.error_for_status()?.text().await?;
        let _ = note_success().await;
        if cache_enabled() {
            if let Some(store) = &store {
                let _ = store.cache_put("pages", &cache_key, &body);
            }
        }
        Ok(body)
    }

    pub async fn search(&self, query: &str) -> Result<Vec<Video>> {
        self.search_with_age(query, None).await
    }

    pub async fn search_with_age(&self, query: &str, age: Option<&str>) -> Result<Vec<Video>> {
        // Valida o filtro antes de qualquer requisição.
        if let Some(age) = age {
            search_age_filter(age)?;
        }
        match self.search_inner_tube(query, age).await {
            Ok(videos) => return Ok(videos),
            Err(error) if is_block_error(&error) => return Err(error),
            Err(_) => {}
        }
        // Fallback para a página HTML caso o InnerTube mude ou recuse o cliente.
        let mut params = vec![("search_query", query)];
        if let Some(age) = age {
            params.push(("sp", search_age_filter(age)?));
        }
        let html = self
            .page("https://www.youtube.com/results", &params)
            .await?;
        let data = extract_json(&html, "ytInitialData")?;
        let mut videos = Vec::new();
        collect_videos(&data, &mut videos);
        let mut seen = std::collections::HashSet::new();
        videos.retain(|v| seen.insert(v.id.clone()));
        for video in &mut videos {
            if video.origin.is_none() {
                video.origin = Some("youtube".into());
            }
        }
        Ok(videos)
    }

    async fn search_inner_tube(&self, query: &str, age: Option<&str>) -> Result<Vec<Video>> {
        let store = Store::new().ok();
        let version = store
            .as_ref()
            .and_then(|store| fs::read(store.root().join("clients.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|clients| clients["WEB"]["clientVersion"].as_str().map(str::to_owned))
            .unwrap_or_else(|| WEB_CLIENT_VERSION.to_owned());
        let payload = build_search_payload(&version, query, age)?;
        pace().await?;
        let response = self
            .http
            .post("https://www.youtube.com/youtubei/v1/search")
            .query(&[("prettyPrint", "false")])
            .header("Content-Type", "application/json")
            .header("Cookie", "SOCS=CAI")
            .header("Origin", "https://www.youtube.com")
            .header("X-Youtube-Client-Name", "1")
            .header("X-Youtube-Client-Version", &version)
            .header("User-Agent", BROWSER_UA)
            .json(&payload)
            .send()
            .await?;
        if response.status().as_u16() == 429 {
            defer_requests(45_000).await?;
            return Err(anyhow!(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
            ));
        }
        let response = response.error_for_status()?;
        let data: Value = response.json().await?;
        if data.get("error").is_some_and(|error| !error.is_null()) {
            anyhow::bail!("InnerTube recusou a busca: {}", data["error"]);
        }
        let mut videos = Vec::new();
        collect_videos(&data, &mut videos);
        let mut seen = std::collections::HashSet::new();
        videos.retain(|v| seen.insert(v.id.clone()));
        for video in &mut videos {
            if video.origin.is_none() {
                video.origin = Some("youtube".into());
            }
        }
        if videos.is_empty() {
            anyhow::bail!("Busca InnerTube sem resultados");
        }
        let _ = note_success().await;
        Ok(videos)
    }

    pub async fn video(&self, id: &str) -> Result<Video> {
        let details = self.details(id).await?;
        Ok(details.video)
    }

    pub async fn transcript(&self, id: &str) -> Result<Vec<Segment>> {
        validate_id(id)?;
        let store = Store::new().ok();
        if cache_enabled() {
            if let Some(store) = &store {
                if let Some(segments) = store.cached_transcript(id, cache_ttl()) {
                    return Ok(segments);
                }
            }
        }
        let mut found: Option<(String, Vec<Segment>)> = None;
        let mut saw_notrack = false;
        let mut notes: Vec<String> = Vec::new();
        let mut blocked: Option<String> = None;

        // Cadeia HTTP: ANDROID -> player IOS -> painel (get_transcript).
        // Os players escolhem a faixa pelo idioma do áudio original; o painel
        // fica por último porque pode devolver a legenda traduzida conforme o hl.
        match self
            .transcript_player(&load_client("ANDROID"), id, "pt", "BR")
            .await
        {
            TranscriptAttempt::Found { language, segments } => {
                found = Some((language, segments));
            }
            TranscriptAttempt::NoTrack => saw_notrack = true,
            TranscriptAttempt::Next(note) => notes.push(format!("ANDROID: {note}")),
            TranscriptAttempt::Block(message) => blocked = Some(message),
        }
        if found.is_none() && blocked.is_none() {
            match self
                .transcript_player(&load_client("IOS"), id, "pt", "BR")
                .await
            {
                TranscriptAttempt::Found { language, segments } => {
                    found = Some((language, segments));
                }
                TranscriptAttempt::NoTrack => saw_notrack = true,
                TranscriptAttempt::Next(note) => notes.push(format!("IOS: {note}")),
                TranscriptAttempt::Block(message) => blocked = Some(message),
            }
        }
        if found.is_none() && blocked.is_none() {
            match self.transcript_panel(id, "pt", "BR").await {
                TranscriptAttempt::Found { language, segments } => {
                    found = Some((language, segments));
                }
                TranscriptAttempt::NoTrack => saw_notrack = true,
                TranscriptAttempt::Next(note) => notes.push(format!("painel: {note}")),
                TranscriptAttempt::Block(message) => blocked = Some(message),
            }
        }

        if found.is_none() && blocked.is_none() && saw_notrack {
            return Err(anyhow!("Vídeo sem legenda disponível"));
        }

        // Última estratégia (e também a escolhida após bloqueio): o Brave
        // isolado abre /watch e captura o timedtext gerado pelo player.
        if found.is_none() {
            let id_owned = id.to_owned();
            match tokio::task::spawn_blocking(move || crate::brave::transcript(&id_owned)).await {
                Ok(Ok((language, segments))) if !segments.is_empty() => {
                    found = Some((language, segments));
                }
                Ok(Ok(_)) => notes.push("browser: resposta vazia".to_string()),
                Ok(Err(error)) => notes.push(format!("browser: {error:#}")),
                Err(error) => notes.push(format!("browser: {error}")),
            }
        }

        if std::env::var_os("YTKB_DEBUG").is_some() && !notes.is_empty() {
            eprintln!("Transcrição de {id}: {}", notes.join("; "));
        }
        let Some((language, segments)) = found else {
            if let Some(message) = blocked {
                return Err(anyhow!("{message}"));
            }
            if saw_notrack {
                return Err(anyhow!("Vídeo sem legenda disponível"));
            }
            return Err(anyhow!("Vídeo sem legenda disponível"));
        };
        let _ = note_success().await;
        if cache_enabled() {
            if let Some(store) = &store {
                let _ = store.store_transcript(id, &language, &segments);
            }
        }
        Ok(segments)
    }

    async fn transcript_player(
        &self,
        client: &Value,
        id: &str,
        hl: &str,
        gl: &str,
    ) -> TranscriptAttempt {
        let name = client["clientName"].as_str().unwrap_or("WEB").to_owned();
        let version = client["clientVersion"].as_str().unwrap_or("").to_owned();
        let payload = client_payload(client, hl, gl, id);
        if let Err(error) = pace().await {
            return TranscriptAttempt::Next(format!("{error:#}"));
        }
        let response = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player")
            .query(&[("prettyPrint", "false")])
            .header("Content-Type", "application/json")
            .header("Cookie", "SOCS=CAI")
            .header("Origin", "https://www.youtube.com")
            .header("X-Youtube-Client-Name", client_name_id(&name))
            .header("X-Youtube-Client-Version", &version)
            .header("User-Agent", client_user_agent(client))
            .json(&payload)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => return TranscriptAttempt::Next(format!("{error}")),
        };
        let status = response.status();
        if status.as_u16() == 429 {
            let _ = defer_requests(45_000).await;
            return TranscriptAttempt::Block(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
                    .to_string(),
            );
        }
        if status.as_u16() == 400 {
            return TranscriptAttempt::Next(format!("cliente {name} recusado (HTTP 400)"));
        }
        if !status.is_success() {
            return TranscriptAttempt::Next(format!("HTTP {}", status.as_u16()));
        }
        let player: Value = match response.json().await {
            Ok(value) => value,
            Err(error) => return TranscriptAttempt::Next(format!("resposta inválida: {error}")),
        };
        let playability = player["playabilityStatus"]["status"].as_str().unwrap_or("");
        let reason = player["playabilityStatus"]["reason"].as_str().unwrap_or("");
        if playability == "LOGIN_REQUIRED"
            || reason.contains("Sign in to confirm")
            || reason.contains("Faça login para confirmar")
        {
            let _ = defer_requests(45_000).await;
            return TranscriptAttempt::Block(
                "YouTube exige login para acessar esta transcrição (LOGIN_REQUIRED)".to_string(),
            );
        }
        let Ok(tracks) = select_caption_tracks(&player) else {
            return TranscriptAttempt::NoTrack;
        };
        let original = original_audio_language(&player);
        let track = match select_track_with(tracks, original.as_deref()) {
            Ok(track) => track,
            Err(_) => return TranscriptAttempt::NoTrack,
        };
        let language = track["languageCode"].as_str().unwrap_or("und").to_owned();
        let Some(url) = track["baseUrl"].as_str() else {
            return TranscriptAttempt::Next("URL da transcrição ausente".to_string());
        };
        self.fetch_timedtext(url.replace("&fmt=srv3", "").as_str())
            .await
            .map_found(language)
    }

    /// Busca a resposta do player InnerTube de um cliente configurado.
    pub(crate) async fn player_response(
        &self,
        client_name: &str,
        id: &str,
        hl: &str,
        gl: &str,
    ) -> Result<Value> {
        let client = load_client(client_name);
        let name = client["clientName"]
            .as_str()
            .unwrap_or(client_name)
            .to_owned();
        let version = client["clientVersion"].as_str().unwrap_or("").to_owned();
        let payload = client_payload(&client, hl, gl, id);
        pace().await?;
        let response = self
            .http
            .post("https://www.youtube.com/youtubei/v1/player")
            .query(&[("prettyPrint", "false")])
            .header("Content-Type", "application/json")
            .header("Cookie", "SOCS=CAI")
            .header("Origin", "https://www.youtube.com")
            .header("X-Youtube-Client-Name", client_name_id(&name))
            .header("X-Youtube-Client-Version", &version)
            .header("User-Agent", client_user_agent(&client))
            .json(&payload)
            .send()
            .await?;
        let status = response.status();
        if status.as_u16() == 429 {
            let _ = defer_requests(45_000).await;
            return Err(anyhow!(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
            ));
        }
        if !status.is_success() {
            return Err(anyhow!(
                "Player InnerTube retornou HTTP {}",
                status.as_u16()
            ));
        }
        let player: Value = response.json().await?;
        let playability = player["playabilityStatus"]["status"].as_str().unwrap_or("");
        let reason = player["playabilityStatus"]["reason"].as_str().unwrap_or("");
        if playability == "LOGIN_REQUIRED"
            || reason.contains("Sign in to confirm")
            || reason.contains("Faça login para confirmar")
        {
            let _ = defer_requests(45_000).await;
            return Err(anyhow!(
                "YouTube exige login para acessar este conteúdo (LOGIN_REQUIRED)"
            ));
        }
        Ok(player)
    }

    async fn transcript_panel(&self, id: &str, hl: &str, gl: &str) -> TranscriptAttempt {
        let client = load_client("WEB");
        let version = client["clientVersion"]
            .as_str()
            .unwrap_or(WEB_CLIENT_VERSION)
            .to_owned();
        let mut client_context = client.clone();
        client_context["hl"] = json!(hl);
        client_context["gl"] = json!(gl);
        let payload = json!({
            "context": {"client": client_context},
            "params": panel_params(id)
        });
        if let Err(error) = pace().await {
            return TranscriptAttempt::Next(format!("{error:#}"));
        }
        let response = self
            .http
            .post("https://www.youtube.com/youtubei/v1/get_transcript")
            .query(&[("prettyPrint", "false")])
            .header("Content-Type", "application/json")
            .header("Cookie", "SOCS=CAI")
            .header("Origin", "https://www.youtube.com")
            .header("X-Youtube-Client-Name", "1")
            .header("X-Youtube-Client-Version", &version)
            .header("User-Agent", BROWSER_UA)
            .json(&payload)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => return TranscriptAttempt::Next(format!("{error}")),
        };
        let status = response.status();
        if status.as_u16() == 429 {
            let _ = defer_requests(45_000).await;
            return TranscriptAttempt::Block(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
                    .to_string(),
            );
        }
        if status.as_u16() == 400 {
            return TranscriptAttempt::Next("painel recusado (HTTP 400)".to_string());
        }
        if !status.is_success() {
            return TranscriptAttempt::Next(format!("HTTP {}", status.as_u16()));
        }
        let data: Value = match response.json().await {
            Ok(value) => value,
            Err(error) => return TranscriptAttempt::Next(format!("resposta inválida: {error}")),
        };
        let mut segments = Vec::new();
        collect_panel_segments(&data, &mut segments);
        if segments.is_empty() {
            let reason = data["responseContext"]["serviceTrackingParams"]
                .as_array()
                .and_then(|_| data.get("error"))
                .map(Value::to_string)
                .unwrap_or_else(|| "painel sem segmentos".to_string());
            return TranscriptAttempt::Next(reason);
        }
        TranscriptAttempt::Found {
            language: "und".to_string(),
            segments,
        }
    }

    async fn fetch_timedtext(&self, url: &str) -> Result<Vec<Segment>, String> {
        if has_translation_param(url) {
            return Err("faixa traduzida ignorada".to_string());
        }
        if url.contains("exp=xpe") {
            return Err("exige PO token (exp=xpe)".to_string());
        }
        if let Err(error) = pace().await {
            return Err(format!("{error:#}"));
        }
        let response = self
            .http
            .get(url)
            .query(&[("fmt", "json3")])
            .send()
            .await
            .map_err(|error| format!("{error}"))?;
        let status = response.status();
        if status.as_u16() == 429 {
            let _ = defer_requests(45_000).await;
            return Err("bloqueio HTTP 429".to_string());
        }
        if !status.is_success() {
            return Err(format!("timedtext HTTP {}", status.as_u16()));
        }
        let body = response.text().await.map_err(|error| format!("{error}"))?;
        if body.trim().is_empty() {
            return Err("corpo vazio: exige PO token".to_string());
        }
        parse_timedtext_body(&body).map_err(|error| format!("{error:#}"))
    }
}

enum TranscriptAttempt {
    Found {
        language: String,
        segments: Vec<Segment>,
    },
    NoTrack,
    Next(String),
    Block(String),
}

trait TranscriptAttemptExt {
    fn map_found(self, language: String) -> TranscriptAttempt;
}

impl TranscriptAttemptExt for Result<Vec<Segment>, String> {
    fn map_found(self, language: String) -> TranscriptAttempt {
        match self {
            Ok(segments) if !segments.is_empty() => TranscriptAttempt::Found { language, segments },
            Ok(_) => TranscriptAttempt::Next("timedtext vazio".to_string()),
            Err(note) if note.contains("HTTP 429") => TranscriptAttempt::Block(
                "YouTube limitou as requisições (HTTP 429); aguarde antes de tentar novamente"
                    .to_string(),
            ),
            Err(note) => TranscriptAttempt::Next(note),
        }
    }
}

fn client_name_id(name: &str) -> &'static str {
    match name.to_ascii_uppercase().as_str() {
        "ANDROID" => "3",
        "IOS" => "5",
        "MWEB" => "2",
        _ => "1",
    }
}

fn default_client(name: &str) -> Value {
    match name {
        "ANDROID" => json!({
            "clientName": "ANDROID",
            "clientVersion": "20.10.38",
            "androidSdkVersion": 34
        }),
        "IOS" => json!({
            "clientName": "IOS",
            "clientVersion": "20.10.4",
            "deviceModel": "iPhone16,2"
        }),
        _ => json!({
            "clientName": "WEB",
            "clientVersion": WEB_CLIENT_VERSION
        }),
    }
}

/// Lê o cliente de `clients.json`, completando com os padrões quando faltar.
fn load_client(name: &str) -> Value {
    let mut client = default_client(name);
    let stored = Store::new()
        .ok()
        .and_then(|store| fs::read(store.root().join("clients.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|clients| clients.get(name).cloned());
    if let (Some(base), Some(overrides)) = (
        client.as_object_mut(),
        stored.as_ref().and_then(Value::as_object),
    ) {
        for (key, value) in overrides {
            if key == "name" || key == "headerName" || key == "headerId" {
                continue;
            }
            base.insert(key.clone(), value.clone());
        }
    }
    client
}

fn client_payload(client: &Value, hl: &str, gl: &str, video_id: &str) -> Value {
    let mut context = client.clone();
    context["hl"] = json!(hl);
    context["gl"] = json!(gl);
    json!({
        "context": {"client": context},
        "videoId": video_id
    })
}

fn client_user_agent(client: &Value) -> String {
    let name = client["clientName"].as_str().unwrap_or("WEB");
    let version = client["clientVersion"].as_str().unwrap_or("");
    match name {
        "ANDROID" => format!("com.google.android.youtube/{version} (Linux; U; Android 14) gzip"),
        "IOS" => {
            format!("com.google.ios.youtube/{version} (iPhone16,2; U; CPU iOS 17_0 like Mac OS X;)")
        }
        _ => BROWSER_UA.to_string(),
    }
}

/// `params` do painel de transcrição: protobuf `{149: {1: videoId, 3: 2}}`.
fn panel_params(video_id: &str) -> String {
    use base64::Engine;
    let mut inner = Vec::with_capacity(2 + video_id.len() + 2);
    inner.push(0x0A);
    inner.push(video_id.len() as u8);
    inner.extend_from_slice(video_id.as_bytes());
    inner.push(0x18);
    inner.push(0x02);
    let mut outer = Vec::with_capacity(inner.len() + 3);
    outer.extend_from_slice(&[0xAA, 0x09, inner.len() as u8]);
    outer.extend_from_slice(&inner);
    base64::engine::general_purpose::STANDARD.encode(outer)
}

fn original_audio_language(player: &Value) -> Option<String> {
    for key in ["originalAudioLanguage", "defaultAudioLanguage"] {
        if let Some(language) = player["videoDetails"][key]
            .as_str()
            .filter(|language| !language.is_empty())
        {
            return Some(language.to_string());
        }
    }
    let list = &player["captions"]["playerCaptionsTracklistRenderer"];
    if let Some(tracks) = list["audioTracks"].as_array() {
        let index = list["defaultAudioTrackIndex"]
            .as_u64()
            .map(|value| value as usize)
            .unwrap_or(0);
        if let Some(language) = tracks
            .get(index)
            .and_then(|track| track["audioTrackId"].as_str())
            .and_then(|track_id| track_id.split('.').next())
            .filter(|language| !language.is_empty())
        {
            return Some(language.to_string());
        }
    }
    if let Some(language) = translation_source_language(list) {
        return Some(language);
    }
    // Muitos players (ex.: ANDROID) omitem `originalAudioLanguage` e não
    // preenchem `audioTracks`; a legenda ASR é gerada do áudio falado e revela
    // o idioma original. Sem isso, vídeos com traduções manuais cairiam na
    // faixa em português/rótulo do player, que é traduzida.
    let caption_tracks = list["captionTracks"].as_array()?;
    if let Some(language) = caption_tracks
        .iter()
        .find(|track| {
            track["kind"]
                .as_str()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("asr"))
        })
        .and_then(|track| track["languageCode"].as_str())
        .filter(|language| !language.is_empty())
    {
        return Some(language.to_string());
    }
    metadata_language_hint(player, caption_tracks)
}

/// `defaultTranslationSourceTrackIndices` aponta para a faixa usada como
/// origem das traduções; quando existe, é uma boa indicação do idioma original.
fn translation_source_language(list: &Value) -> Option<String> {
    let tracks = list["captionTracks"].as_array()?;
    let index = match &list["defaultTranslationSourceTrackIndices"] {
        Value::Array(items) => items.first()?.as_u64()?,
        Value::Number(value) => value.as_u64()?,
        _ => return None,
    };
    tracks
        .get(index as usize)?
        .get("languageCode")?
        .as_str()
        .filter(|language| !language.is_empty())
        .map(str::to_owned)
}

fn whatlang_for_youtube_language(code: &str) -> Option<whatlang::Lang> {
    use whatlang::Lang;
    let base = normalize_language(code);
    let base = base.split('-').next().unwrap_or("");
    Some(match base {
        "en" => Lang::Eng,
        "es" => Lang::Spa,
        "pt" => Lang::Por,
        "fr" => Lang::Fra,
        "de" => Lang::Deu,
        "it" => Lang::Ita,
        "nl" => Lang::Nld,
        "pl" => Lang::Pol,
        "ro" => Lang::Ron,
        "ru" => Lang::Rus,
        "uk" => Lang::Ukr,
        "cs" => Lang::Ces,
        "sv" => Lang::Swe,
        "da" => Lang::Dan,
        "no" => Lang::Nob,
        "fi" => Lang::Fin,
        "hu" => Lang::Hun,
        "tr" => Lang::Tur,
        "ar" => Lang::Ara,
        "fa" => Lang::Pes,
        "he" => Lang::Heb,
        "el" => Lang::Ell,
        "hi" => Lang::Hin,
        "bn" => Lang::Ben,
        "ta" => Lang::Tam,
        "te" => Lang::Tel,
        "ja" => Lang::Jpn,
        "ko" => Lang::Kor,
        "zh" => Lang::Cmn,
        "vi" => Lang::Vie,
        "th" => Lang::Tha,
        "id" => Lang::Ind,
        "tl" => Lang::Tgl,
        _ => return None,
    })
}

/// Último recurso quando o player não informa idioma original nem tem ASR:
/// detecta o idioma pelo título e descrição, restringindo aos idiomas que
/// realmente possuem faixa de legenda. Evita cair numa tradução manual.
fn metadata_language_hint(player: &Value, tracks: &[Value]) -> Option<String> {
    let mut allowed = Vec::new();
    for track in tracks {
        let Some(code) = track["languageCode"].as_str() else {
            continue;
        };
        if let Some(language) = whatlang_for_youtube_language(code) {
            if !allowed.contains(&language) {
                allowed.push(language);
            }
        }
    }
    if allowed.len() < 2 {
        return None;
    }
    let title = player["videoDetails"]["title"].as_str().unwrap_or("");
    let description = player["videoDetails"]["shortDescription"]
        .as_str()
        .unwrap_or("");
    let mut text = String::new();
    for _ in 0..2 {
        if !title.is_empty() {
            text.push_str(title);
            text.push_str(". ");
        }
    }
    for token in description.split_whitespace() {
        if !token.contains("://") && !token.starts_with("www.") && !token.starts_with('@') {
            text.push_str(token);
            text.push(' ');
        }
    }
    let detector = whatlang::Detector::with_allowlist(allowed);
    let info = detector.detect(&text)?;
    if info.confidence() < 0.35 {
        return None;
    }
    let detected = info.lang();
    tracks
        .iter()
        .find(|track| {
            track["languageCode"]
                .as_str()
                .and_then(whatlang_for_youtube_language)
                == Some(detected)
        })
        .and_then(|track| track["languageCode"].as_str())
        .map(str::to_owned)
}

fn collect_panel_segments(value: &Value, out: &mut Vec<Segment>) {
    match value {
        Value::Object(map) => {
            if let Some(renderer) = map.get("transcriptSegmentRenderer") {
                let start_ms = renderer["startMs"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| renderer["startMs"].as_f64())
                    .unwrap_or(0.0);
                let end_ms = renderer["endMs"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| renderer["endMs"].as_f64())
                    .unwrap_or(start_ms);
                let text = renderer["snippets"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| {
                                item["snippet"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| text(&item["snippet"]))
                            })
                            .collect::<String>()
                    })
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or_else(|| text(&renderer["snippet"]));
                if !text.trim().is_empty() {
                    out.push(Segment {
                        start: start_ms / 1000.0,
                        duration: ((end_ms - start_ms).max(0.0)) / 1000.0,
                        text: text.trim().to_string(),
                    });
                }
            }
            for (key, child) in map {
                if key == "transcriptSegmentRenderer" {
                    continue;
                }
                collect_panel_segments(child, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_panel_segments(item, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn parse_timedtext_body(body: &str) -> Result<Vec<Segment>> {
    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return Err(anyhow!("Transcrição vazia"));
    }
    if trimmed.starts_with('{') {
        parse_caption_json(trimmed)
    } else {
        parse_caption_xml(trimmed)
    }
}

pub(crate) fn is_block_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    text.contains("HTTP 429")
        || text.contains("LOGIN_REQUIRED")
        || text.contains("pausa de proteção")
}

#[derive(Serialize, Deserialize)]
struct StoredTranscript {
    language: String,
    segments: Vec<Segment>,
}

impl Store {
    fn video_language_hint(&self, id: &str) -> Option<String> {
        let path = self.video_file(id, "details.json").ok()?;
        let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        value
            .get("video")
            .and_then(|video| video.get("language"))
            .or_else(|| value.get("language"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn cached_transcript(&self, id: &str, ttl_secs: u64) -> Option<Vec<Segment>> {
        let dir = self.video_dir(id).ok()?;
        let preferred = self.video_language_hint(id);
        let mut candidates: Vec<_> = fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                name.starts_with("transcript.") && name.ends_with(".json")
            })
            .collect();
        candidates.sort_by_key(|path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let language = name
                .strip_prefix("transcript.")
                .and_then(|name| name.strip_suffix(".json"))
                .unwrap_or("");
            transcript_language_rank(language, preferred.as_deref())
        });
        for path in candidates {
            if !file_is_fresh(&path, ttl_secs) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            if let Ok(stored) = serde_json::from_slice::<StoredTranscript>(&bytes) {
                return Some(stored.segments);
            }
            if let Ok(segments) = serde_json::from_slice::<Vec<Segment>>(&bytes) {
                return Some(segments);
            }
        }
        None
    }

    fn store_transcript(&self, id: &str, language: &str, segments: &[Segment]) -> Result<()> {
        let name = format!("transcript.{}.json", safe_language(language));
        let path = self.video_file(id, &name)?;
        write_json_atomic(
            &path,
            &StoredTranscript {
                language: language.to_owned(),
                segments: segments.to_vec(),
            },
        )
    }
}

fn select_caption_tracks(player: &Value) -> Result<&Vec<Value>> {
    player["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"]
        .as_array()
        .ok_or_else(|| anyhow!("Transcrição indisponível"))
}

#[allow(dead_code)]
fn select_track(tracks: &[Value]) -> Result<&Value> {
    select_track_with(tracks, None)
}

fn has_translation_param(url: &str) -> bool {
    url.split('?').nth(1).is_some_and(|query| {
        query.split('&').any(|pair| {
            let key = pair.split('=').next().unwrap_or(pair);
            key.eq_ignore_ascii_case("tlang")
        })
    })
}

fn track_is_translated(track: &Value) -> bool {
    track["baseUrl"].as_str().is_some_and(has_translation_param)
        || track["vssId"]
            .as_str()
            .is_some_and(|id| id.contains(".tlang") || id.contains("tlang."))
}

fn normalize_language(code: &str) -> String {
    code.trim().replace('_', "-").to_ascii_lowercase()
}

fn language_matches(track_code: &str, target: &str) -> bool {
    let track = normalize_language(track_code);
    let target = normalize_language(target);
    if track.is_empty() || target.is_empty() {
        return false;
    }
    track == target
        || track.starts_with(&format!("{target}-"))
        || target.starts_with(&format!("{track}-"))
}

/// Prefere uma faixa no idioma do áudio original (manual antes de ASR), para
/// não devolver uma legenda traduzida quando o vídeo tem ASR no idioma falado
/// e traduções manuais em outros idiomas. Faixas com `tlang` são descartadas.
/// Sem faixa no idioma original, cai para manual em português, inglês ou a
/// primeira disponível.
fn select_track_with<'a>(tracks: &'a [Value], original: Option<&str>) -> Result<&'a Value> {
    if tracks.is_empty() {
        return Err(anyhow!("Transcrição indisponível"));
    }
    let usable: Vec<&Value> = tracks
        .iter()
        .filter(|track| !track_is_translated(track))
        .collect();
    if usable.is_empty() {
        return Err(anyhow!("Apenas legendas traduzidas disponíveis"));
    }
    let is_manual = |track: &&Value| {
        let kind = track["kind"].as_str().unwrap_or("");
        kind.is_empty() || !kind.eq_ignore_ascii_case("asr")
    };
    if let Some(original) = original {
        let mut matching: Vec<&Value> = usable
            .iter()
            .copied()
            .filter(|track| {
                language_matches(track["languageCode"].as_str().unwrap_or(""), original)
            })
            .collect();
        if !matching.is_empty() {
            matching.sort_by_key(|track| !is_manual(track));
            return Ok(matching[0]);
        }
    }
    let manual: Vec<&Value> = usable.iter().copied().filter(is_manual).collect();
    let pool: Vec<&Value> = if manual.is_empty() { usable } else { manual };
    pool.iter()
        .find(|t| t["languageCode"].as_str().unwrap_or("").starts_with("pt"))
        .or_else(|| pool.iter().find(|t| t["languageCode"] == "en"))
        .or_else(|| pool.first())
        .copied()
        .ok_or_else(|| anyhow!("Transcrição indisponível"))
}

fn parse_caption_json(body: &str) -> Result<Vec<Segment>> {
    let json: Value = serde_json::from_str(body).context("Resposta de transcrição inválida")?;
    let mut result = Vec::new();
    if let Some(events) = json["events"].as_array() {
        for event in events {
            let text = event["segs"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|s| s["utf8"].as_str())
                        .collect::<String>()
                })
                .unwrap_or_default();
            if !text.trim().is_empty() {
                result.push(Segment {
                    start: event["tStartMs"].as_f64().unwrap_or(0.0) / 1000.0,
                    duration: event["dDurationMs"].as_f64().unwrap_or(0.0) / 1000.0,
                    text: text.trim().into(),
                });
            }
        }
    }
    if result.is_empty() {
        return Err(anyhow!("Transcrição vazia"));
    }
    Ok(result)
}

fn parse_caption_xml(xml: &str) -> Result<Vec<Segment>> {
    use quick_xml::{events::Event, Reader};
    let mut reader = Reader::from_str(xml);
    let mut segment: Option<Segment> = None;
    let mut result = Vec::new();
    loop {
        match reader.read_event()? {
            Event::Start(tag) if tag.name().as_ref() == "text" => {
                let mut start = 0.0;
                let mut duration = 0.0;
                for attribute in tag.attributes() {
                    let attribute = attribute?;
                    let value = attribute.unescape_value()?;
                    if attribute.key.as_ref() == "start" {
                        start = value.parse().unwrap_or(0.0);
                    }
                    if attribute.key.as_ref() == "dur" {
                        duration = value.parse().unwrap_or(0.0);
                    }
                }
                segment = Some(Segment {
                    start,
                    duration,
                    text: String::new(),
                });
            }
            Event::Text(text) => {
                if let Some(current) = &mut segment {
                    current.text.push_str(&text);
                }
            }
            Event::CData(text) => {
                if let Some(current) = &mut segment {
                    current.text.push_str(&text);
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(current) = &mut segment {
                    let entity = format!("&{};", reference.as_ref());
                    current.text.push_str(&quick_xml::escape::unescape(&entity)?);
                }
            }
            Event::End(tag) if tag.name().as_ref() == "text" => {
                if let Some(current) = segment.take() {
                    result.push(current);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if result.is_empty() {
        return Err(anyhow!(
            "O YouTube não retornou os dados da transcrição para este vídeo"
        ));
    }
    Ok(result)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default = "default_pace_min", alias = "pace_min_ms")]
    pub pace_min_ms: u64,
    #[serde(default = "default_pace_jitter", alias = "pace_jitter_ms")]
    pub pace_jitter_ms: u64,
    #[serde(default = "default_backoff_initial", alias = "backoff_initial_ms")]
    pub backoff_initial_ms: u64,
    #[serde(default = "default_backoff_max", alias = "backoff_max_ms")]
    pub backoff_max_ms: u64,
    #[serde(default = "default_breaker_after", alias = "breaker_after")]
    pub breaker_after: u32,
    #[serde(default = "default_breaker_ms", alias = "breaker_ms")]
    pub breaker_ms: u64,
    #[serde(default = "default_concurrency", alias = "concurrency")]
    pub concurrency: u32,
}
fn default_pace_min() -> u64 {
    500
}
fn default_pace_jitter() -> u64 {
    1000
}
fn default_backoff_initial() -> u64 {
    45_000
}
fn default_backoff_max() -> u64 {
    86_400_000
}
fn default_breaker_after() -> u32 {
    3
}
fn default_breaker_ms() -> u64 {
    900_000
}
fn default_concurrency() -> u32 {
    2
}
impl Default for Config {
    fn default() -> Self {
        Self {
            pace_min_ms: default_pace_min(),
            pace_jitter_ms: default_pace_jitter(),
            backoff_initial_ms: default_backoff_initial(),
            backoff_max_ms: default_backoff_max(),
            breaker_after: default_breaker_after(),
            breaker_ms: default_breaker_ms(),
            concurrency: default_concurrency(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PacerState {
    #[serde(default, alias = "next_allowed_ms")]
    pub next_allowed_ms: u64,
    #[serde(default, alias = "backoff_ms")]
    pub backoff_ms: u64,
    #[serde(default, alias = "consecutive_blocks")]
    pub consecutive_blocks: u32,
    #[serde(default, alias = "breaker_until_ms")]
    pub breaker_until_ms: u64,
}

fn ensure_pacer_files(root: &Path) -> Result<Config> {
    fs::create_dir_all(root)?;
    let config_path = root.join("config.json");
    let config = if config_path.is_file() {
        serde_json::from_slice(&fs::read(&config_path)?).unwrap_or_default()
    } else {
        let config = Config::default();
        let _ = write_json_atomic(&config_path, &config);
        config
    };
    let clients_path = root.join("clients.json");
    if !clients_path.exists() {
        let _ = write_json_atomic(
            &clients_path,
            &serde_json::json!({
                "ANDROID": {"clientName": "ANDROID", "clientVersion": "20.10.38", "androidSdkVersion": 34},
                "IOS": {"clientName": "IOS", "clientVersion": "20.10.4", "deviceModel": "iPhone16,2"},
                "WEB": {"clientName": "WEB", "clientVersion": "2.20260101.00.00"}
            }),
        );
    }
    Ok(config)
}

fn read_pacer_state(path: &Path) -> PacerState {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn with_pacer_lock<T>(root: &Path, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let state_dir = root.join("state");
    fs::create_dir_all(&state_dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state_dir.join("pacer.lock"))?;
    lock.lock_exclusive()?;
    let result = f(&state_dir);
    let _ = FileExt::unlock(&lock);
    result
}

pub(crate) fn pace_block(root: &Path) -> Result<()> {
    let config = ensure_pacer_files(root)?;
    let override_delay = std::env::var("YTKB_PACE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    let jitter = std::env::var("YTKB_PACE_JITTER_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(config.pace_jitter_ms);
    let base = override_delay.unwrap_or(config.pace_min_ms);
    let jitter_value = if jitter == 0 {
        0
    } else {
        now_millis() % (jitter + 1)
    };
    let delay = base.saturating_add(jitter_value);
    let (scheduled, now) = with_pacer_lock(root, |state_dir| {
        let state_path = state_dir.join("pacer.json");
        let mut state = read_pacer_state(&state_path);
        let now = now_millis();
        if state.breaker_until_ms > now {
            let remaining = (state.breaker_until_ms - now).div_ceil(1000);
            return Err(anyhow!(
                "Muitas requisições bloqueadas; pausa de proteção ativa por {remaining} s"
            ));
        }
        let scheduled = now.max(state.next_allowed_ms);
        state.next_allowed_ms = scheduled.saturating_add(delay);
        let _ = write_json_atomic(&state_path, &state);
        Ok((scheduled, now))
    })?;
    let wait = scheduled.saturating_sub(now);
    if wait > 0 {
        std::thread::sleep(Duration::from_millis(wait));
    }
    Ok(())
}

pub(crate) fn record_block(root: &Path) -> Result<()> {
    let config = ensure_pacer_files(root)?;
    let initial = std::env::var("YTKB_BACKOFF_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(config.backoff_initial_ms);
    with_pacer_lock(root, |state_dir| {
        let state_path = state_dir.join("pacer.json");
        let mut state = read_pacer_state(&state_path);
        let now = now_millis();
        state.consecutive_blocks = state.consecutive_blocks.saturating_add(1);
        state.backoff_ms = if state.backoff_ms == 0 {
            initial
        } else {
            state
                .backoff_ms
                .saturating_mul(2)
                .min(config.backoff_max_ms)
        };
        if state.consecutive_blocks >= config.breaker_after {
            state.breaker_until_ms = now.saturating_add(config.breaker_ms);
        }
        state.next_allowed_ms = state
            .next_allowed_ms
            .max(now.saturating_add(state.backoff_ms));
        write_json_atomic(&state_path, &state)
    })
}

pub(crate) fn record_success(root: &Path) -> Result<()> {
    ensure_pacer_files(root)?;
    with_pacer_lock(root, |state_dir| {
        let state_path = state_dir.join("pacer.json");
        let mut state = read_pacer_state(&state_path);
        state.consecutive_blocks = 0;
        state.backoff_ms = 0;
        write_json_atomic(&state_path, &state)
    })
}

async fn pace() -> Result<()> {
    let root = Store::new()?.root().to_owned();
    tokio::task::spawn_blocking(move || pace_block(&root)).await??;
    Ok(())
}

async fn defer_requests(_delay: u64) -> Result<()> {
    let root = Store::new()?.root().to_owned();
    tokio::task::spawn_blocking(move || record_block(&root)).await??;
    Ok(())
}

pub(crate) async fn note_success() -> Result<()> {
    let root = Store::new()?.root().to_owned();
    tokio::task::spawn_blocking(move || record_success(&root)).await??;
    Ok(())
}

fn validate_id(id: &str) -> Result<()> {
    validate_video_id(id)
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn text(v: &Value) -> String {
    v["simpleText"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            v["runs"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x["text"].as_str())
                        .collect::<String>()
                })
                .unwrap_or_default()
        })
}

fn extract_json(html: &str, name: &str) -> Result<Value> {
    let re = Regex::new(&format!(r#"(?:var\s+)?{}\s*=\s*"#, regex::escape(name)))?;
    let start = re
        .find(html)
        .ok_or_else(|| anyhow!("Dados do YouTube não encontrados"))?
        .end();
    let mut de = serde_json::Deserializer::from_str(&html[start..]);
    Ok(Value::deserialize(&mut de)?)
}

fn collect_videos(value: &Value, out: &mut Vec<Video>) {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get("videoRenderer") {
                let id = string(&v["videoId"]);
                if !id.is_empty() {
                    let thumbnail = v["thumbnail"]["thumbnails"]
                        .as_array()
                        .and_then(|items| items.last())
                        .and_then(|item| item["url"].as_str())
                        .map(str::to_owned);
                    let published = {
                        let value = text(&v["publishedTimeText"]);
                        if value.is_empty() {
                            None
                        } else {
                            Some(value)
                        }
                    };
                    let description = v["detailedMetadataSnippets"]
                        .as_array()
                        .and_then(|items| items.first())
                        .map(|item| text(&item["snippetText"]))
                        .filter(|value| !value.is_empty());
                    let views = {
                        let value = text(&v["viewCountText"]);
                        let value = if value.is_empty() {
                            text(&v["shortViewCountText"])
                        } else {
                            value
                        };
                        (!value.is_empty()).then_some(value)
                    };
                    out.push(Video {
                        url: format!("https://www.youtube.com/watch?v={id}"),
                        id,
                        title: text(&v["title"]),
                        channel: text(&v["ownerText"]),
                        duration: text(&v["lengthText"]),
                        thumbnail,
                        published,
                        published_at: None,
                        description,
                        language: None,
                        origin: None,
                        views,
                        storyboard: None,
                        chapters: Vec::new(),
                    });
                }
            }
            for v in map.values() {
                collect_videos(v, out);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect_videos(v, out);
            }
        }
        _ => {}
    }
}

pub fn search_age_filter(age: &str) -> Result<&'static str> {
    match age {
        "day" | "dia" => Ok("EgIIAg=="),
        "week" | "semana" => Ok("EgIIAw=="),
        "month" | "mes" | "mês" => Ok("EgIIBA=="),
        "year" | "ano" => Ok("EgIIBQ=="),
        _ => Err(anyhow!("Idade inválida: use dia, semana, mes ou ano")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_embedded_json() {
        assert_eq!(
            extract_json("var ytInitialData = {\"x\":1};", "ytInitialData").unwrap()["x"],
            1
        );
    }

    #[test]
    fn rejects_invalid_id() {
        assert!(validate_id("../").is_err());
    }

    #[test]
    fn parses_search_video() {
        let value = serde_json::json!({
            "videoRenderer": {
                "videoId": "abcdefghijk",
                "title": {"runs": [{"text": "Olá"}]},
                "ownerText": {"simpleText": "Canal"},
                "publishedTimeText": {"simpleText": "há 2 dias"},
                "thumbnail": {"thumbnails": [{"url": "https://img/1.jpg"}, {"url": "https://img/2.jpg"}]},
                "detailedMetadataSnippets": [{"snippetText": {"runs": [{"text": "Resumo"}]}}]
            }
        });
        let mut results = vec![];
        collect_videos(&value, &mut results);
        assert_eq!(results[0].title, "Olá");
        assert_eq!(results[0].channel, "Canal");
        assert_eq!(results[0].published.as_deref(), Some("há 2 dias"));
        assert_eq!(results[0].thumbnail.as_deref(), Some("https://img/2.jpg"));
        assert_eq!(results[0].description.as_deref(), Some("Resumo"));
    }

    #[test]
    fn collect_videos_ignores_items_without_id() {
        let value = serde_json::json!({"videoRenderer": {"title": {"simpleText": "Sem id"}}});
        let mut results = vec![];
        collect_videos(&value, &mut results);
        assert!(results.is_empty());
    }

    #[test]
    fn collect_videos_handles_missing_optional_fields() {
        let value = serde_json::json!({"videoRenderer": {"videoId": "abcdefghijk"}});
        let mut results = vec![];
        collect_videos(&value, &mut results);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "");
        assert!(results[0].thumbnail.is_none());
        assert!(results[0].published.is_none());
        assert!(results[0].description.is_none());
        assert_eq!(
            results[0].url,
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
    }

    #[test]
    fn collect_videos_finds_nested_renderers() {
        let value = serde_json::json!({"a": [{"b": {"videoRenderer": {"videoId": "aaaaaaaaaaa"}}}], "videoRenderer": {"videoId": "bbbbbbbbbbb"}});
        let mut results = vec![];
        collect_videos(&value, &mut results);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn extract_json_reports_missing_data() {
        assert!(extract_json("var ytInitialData = null;", "ytInitialData").is_ok());
        assert!(extract_json("nada aqui", "ytInitialData").is_err());
    }

    #[test]
    fn extract_json_rejects_invalid_json() {
        assert!(extract_json("ytInitialData = {quebrado};", "ytInitialData").is_err());
    }

    #[test]
    fn extract_json_handles_plain_assignment() {
        let value = extract_json("ytInitialData = {\"ok\":true};", "ytInitialData").unwrap();
        assert_eq!(value["ok"], true);
    }

    #[test]
    fn validate_video_id_accepts_standard_ids() {
        assert!(validate_video_id("jNQXAC9IVRw").is_ok());
        assert!(validate_video_id("abc-DEF_123").is_ok());
    }

    #[test]
    fn validate_video_id_rejects_bad_shapes() {
        assert!(validate_video_id("curto").is_err());
        assert!(validate_video_id("abcdefghijk!").is_err());
        assert!(validate_video_id("").is_err());
    }

    #[test]
    fn text_extracts_simple_and_runs() {
        assert_eq!(text(&serde_json::json!({"simpleText": "Oi"})), "Oi");
        assert_eq!(
            text(&serde_json::json!({"runs": [{"text": "A"}, {"text": "B"}]})),
            "AB"
        );
        assert_eq!(text(&serde_json::json!({})), "");
    }
}

#[cfg(test)]
mod caption_json_tests {
    use super::*;

    #[test]
    fn parses_timed_segments_and_ignores_empty_events() {
        let result = parse_caption_json(r#"{"events":[{"tStartMs":1500,"dDurationMs":2500,"segs":[{"utf8":"olá "},{"utf8":"mundo"}]},{"tStartMs":5000}]}"#).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "olá mundo");
        assert_eq!(result[0].start, 1.5);
        assert_eq!(result[0].duration, 2.5);
    }

    #[test]
    fn rejects_empty_transcript() {
        assert!(parse_caption_json(r#"{"events":[]}"#).is_err());
    }

    #[test]
    fn rejects_invalid_caption_json() {
        assert!(parse_caption_json("{quebrado").is_err());
    }

    #[test]
    fn caption_json_defaults_missing_timing() {
        let result = parse_caption_json(r#"{"events":[{"segs":[{"utf8":"texto"}]}]}"#).unwrap();
        assert_eq!(result[0].start, 0.0);
        assert_eq!(result[0].duration, 0.0);
        assert_eq!(result[0].text, "texto");
    }

    #[test]
    fn caption_json_ignores_whitespace_only_events() {
        let result = parse_caption_json(
            r#"{"events":[{"segs":[{"utf8":"   "}]},{"segs":[{"utf8":"ok"}]}]}"#,
        )
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].text, "ok");
    }

    #[test]
    fn caption_json_trims_segment_text() {
        let result = parse_caption_json(r#"{"events":[{"segs":[{"utf8":"  olá  "}]}]}"#).unwrap();
        assert_eq!(result[0].text, "olá");
    }

    #[test]
    fn parses_caption_xml_segments() {
        let xml = r#"<transcript><text start="1.5" dur="2.5">Olá &amp; mundo</text><text start="4" dur="1">Fim</text></transcript>"#;
        let result = parse_caption_xml(xml).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].start, 1.5);
        assert_eq!(result[0].duration, 2.5);
        assert_eq!(result[0].text, "Olá & mundo");
        assert_eq!(result[1].text, "Fim");
    }

    #[test]
    fn caption_preserves_character_references_and_literal_cdata() {
        let xml = "<text>A&#32;&lt;B&gt;<![CDATA[&amp;]]></text>";
        assert_eq!(parse_caption_xml(xml).unwrap()[0].text, "A <B>&amp;");
        assert!(parse_caption_xml("<text>&unknown;</text>").is_err());
    }

    #[test]
    fn digests_keep_leading_zeroes_and_lowercase_hex() {
        assert_eq!(hex_digest(&[0, 1, 15, 255]), "00010fff");
    }

    #[test]
    fn caption_xml_rejects_empty_document() {
        assert!(parse_caption_xml("<transcript></transcript>").is_err());
    }

    #[test]
    fn select_track_prefers_portuguese() {
        let tracks = serde_json::json!([
            {"languageCode": "en", "name": "English"},
            {"languageCode": "pt-BR", "name": "Português"}
        ]);
        let selected = select_track(tracks.as_array().unwrap()).unwrap();
        assert_eq!(selected["languageCode"], "pt-BR");
    }

    #[test]
    fn select_track_falls_back_to_english() {
        let tracks = serde_json::json!([
            {"languageCode": "es"},
            {"languageCode": "en"}
        ]);
        let selected = select_track(tracks.as_array().unwrap()).unwrap();
        assert_eq!(selected["languageCode"], "en");
    }

    #[test]
    fn select_track_falls_back_to_first() {
        let tracks = serde_json::json!([{"languageCode": "ja"}]);
        assert_eq!(
            select_track(tracks.as_array().unwrap()).unwrap()["languageCode"],
            "ja"
        );
    }

    #[test]
    fn select_track_rejects_empty_list() {
        assert!(select_track(&[]).is_err());
    }

    #[test]
    fn select_caption_tracks_rejects_missing_section() {
        assert!(select_caption_tracks(&serde_json::json!({})).is_err());
    }
}

#[cfg(test)]
mod age_filter_tests {
    use super::{build_search_payload, search_age_filter};

    #[test]
    fn valid_periods_and_rejection() {
        assert_eq!(search_age_filter("dia").unwrap(), "EgIIAg==");
        assert_eq!(search_age_filter("week").unwrap(), "EgIIAw==");
        assert_eq!(search_age_filter("mes").unwrap(), "EgIIBA==");
        assert_eq!(search_age_filter("year").unwrap(), "EgIIBQ==");
        assert!(search_age_filter("anything").is_err());
    }

    #[test]
    fn accepts_portuguese_aliases() {
        assert_eq!(search_age_filter("mês").unwrap(), "EgIIBA==");
        assert_eq!(search_age_filter("semana").unwrap(), "EgIIAw==");
        assert_eq!(search_age_filter("ano").unwrap(), "EgIIBQ==");
        assert_eq!(search_age_filter("day").unwrap(), "EgIIAg==");
    }

    #[test]
    fn rejects_age_with_descriptive_error() {
        let error = search_age_filter("século").unwrap_err().to_string();
        assert!(error.contains("Idade inválida"));
    }

    #[test]
    fn age_filter_is_case_sensitive_by_contract() {
        assert!(search_age_filter("Day").is_err());
    }

    #[test]
    fn inner_tube_search_payload_uses_web_client_and_date_params() {
        let payload = build_search_payload("2.20260101.00.00", "rust", Some("dia")).unwrap();
        assert_eq!(payload["context"]["client"]["clientName"], "WEB");
        assert_eq!(
            payload["context"]["client"]["clientVersion"],
            "2.20260101.00.00"
        );
        assert_eq!(payload["query"], "rust");
        assert_eq!(payload["params"], "EgIIAg==");
        assert!(
            build_search_payload("v", "rust", Some("semana")).unwrap()["params"]
                .as_str()
                .unwrap()
                .starts_with("EgII")
        );
    }

    #[test]
    fn inner_tube_search_payload_omits_params_without_age() {
        let payload = build_search_payload("v", "rust", None).unwrap();
        assert!(payload.get("params").is_none());
        assert_eq!(payload["context"]["client"]["hl"], "pt");
        assert_eq!(payload["context"]["client"]["gl"], "BR");
    }

    #[test]
    fn inner_tube_search_payload_rejects_invalid_age() {
        assert!(build_search_payload("v", "rust", Some("século")).is_err());
    }
}

#[cfg(test)]
mod json_format_tests {
    use super::*;

    #[test]
    fn swift_json_sorts_keys_and_spaces_colons() {
        let value = serde_json::json!({"b": 1, "a": "x"});
        let text = to_swift_json(&value).unwrap();
        assert_eq!(text, "{\n  \"a\" : \"x\",\n  \"b\" : 1\n}\n");
    }

    #[test]
    fn swift_json_keeps_slashes_unescaped() {
        let value = serde_json::json!({"url": "https://example.com/a"});
        assert!(to_swift_json(&value)
            .unwrap()
            .contains("https://example.com/a"));
    }

    #[test]
    fn swift_json_formats_nested_arrays_and_objects() {
        let value = serde_json::json!({"items": [{"x": 1}, true], "empty": []});
        let text = to_swift_json(&value).unwrap();
        assert!(text.contains("  \"empty\" : [],"));
        assert!(text.contains("      \"x\" : 1"));
        assert!(text.contains("    true"));
    }

    #[test]
    fn swift_json_preserves_unicode() {
        let value = serde_json::json!({"t": "ação 🎬"});
        assert!(to_swift_json(&value).unwrap().contains("ação 🎬"));
    }

    #[test]
    fn swift_json_formats_empty_object_and_null() {
        assert_eq!(to_swift_json(&serde_json::json!({})).unwrap(), "{}\n");
        assert_eq!(to_swift_json(&serde_json::json!(null)).unwrap(), "null\n");
    }

    #[test]
    fn write_json_atomic_creates_parent_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/data.json");
        write_json_atomic(&path, &serde_json::json!({"z": 1, "a": [1, 2]})).unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(parsed["z"], 1);
        assert_eq!(parsed["a"][1], 2);
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn write_json_atomic_overwrites_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        write_json_atomic(&path, &serde_json::json!({"n": 1})).unwrap();
        write_json_atomic(&path, &serde_json::json!({"n": 2})).unwrap();
        let parsed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(parsed["n"], 2);
    }

    #[test]
    fn write_json_atomic_uses_swift_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        write_json_atomic(&path, &serde_json::json!({"b": 1, "a": 2})).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"a\" : 2"));
        assert!(text.find("\"a\"").unwrap() < text.find("\"b\"").unwrap());
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    #[test]
    fn rejects_bad_session_ids() {
        assert!(Store::validate_session_id("../x").is_err());
        assert!(Store::validate_session_id("").is_err());
        assert!(Store::validate_session_id("a b").is_err());
        assert!(Store::validate_session_id("abc-1_2").is_ok());
    }

    #[test]
    fn session_path_cannot_escape_root() {
        let store = Store::at(std::env::temp_dir());
        assert!(store.session_path("../evil").is_err());
        assert!(store
            .session_path("ok")
            .unwrap()
            .ends_with("sessions/ok.json"));
    }

    #[test]
    fn request_and_progress_paths_validate_identifier() {
        let store = Store::at(std::env::temp_dir());
        assert!(store.request_path("a/b").is_err());
        assert!(store.request_progress_path("../x").is_err());
        assert!(store
            .request_path("s1")
            .unwrap()
            .ends_with("requests/s1.json"));
        assert!(store
            .request_progress_path("s1")
            .unwrap()
            .ends_with("requests/s1.progress.json"));
    }

    #[test]
    fn video_paths_validate_id_and_name() {
        let store = Store::at("raiz");
        assert!(store.video_dir("../x").is_err());
        assert!(store.video_file("jNQXAC9IVRw", "../details.json").is_err());
        assert!(store.video_file("jNQXAC9IVRw", "sub/details.json").is_err());
        assert!(store
            .video_file("jNQXAC9IVRw", "details.json")
            .unwrap()
            .ends_with("videos/jNQXAC9IVRw/details.json"));
    }

    #[test]
    fn session_roundtrip_with_new_fields() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        let mut scores = BTreeMap::new();
        scores.insert("abc".to_string(), 0.75);
        let mut reasons = BTreeMap::new();
        reasons.insert("abc".to_string(), "pouca relação".to_string());
        let session = Session {
            id: "s1".into(),
            query: "teste".into(),
            queries: vec!["teste".into(), "test".into()],
            videos: vec![Video {
                id: "abc".into(),
                title: "Vídeo".into(),
                ..Default::default()
            }],
            scores,
            score_reasons: reasons,
            model_scores: BTreeMap::new(),
            created_at: 42,
        };
        store.save_session(&session).unwrap();
        let loaded = store.load_session("s1").unwrap();
        assert_eq!(loaded.queries, vec!["teste", "test"]);
        assert_eq!(loaded.scores["abc"], 0.75);
        assert_eq!(loaded.score_reasons["abc"], "pouca relação");
        assert_eq!(loaded.created_at, 42);
    }

    #[test]
    fn loading_missing_session_fails() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Store::at(dir.path()).load_session("naoexiste").is_err());
    }

    #[test]
    fn missing_sessions_directory_lists_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Store::at(dir.path()).list_sessions(10).unwrap().is_empty());
    }

    #[test]
    fn list_sessions_sorts_newest_first_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        for (id, created) in [("a", 1), ("b", 3), ("c", 2)] {
            store
                .save_session(&Session {
                    id: id.into(),
                    query: id.into(),
                    queries: vec![],
                    videos: vec![],
                    scores: BTreeMap::new(),
                    score_reasons: BTreeMap::new(),
                    model_scores: BTreeMap::new(),
                    created_at: created,
                })
                .unwrap();
        }
        let listed = store.list_sessions(2).unwrap();
        assert_eq!(
            listed.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["b", "c"]
        );
        assert_eq!(listed[0].count, 0);
    }

    #[test]
    fn list_sessions_skips_corrupt_and_foreign_files() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(sessions.join("bad.json"), "{quebrado").unwrap();
        fs::write(sessions.join("not-json.txt"), "x").unwrap();
        fs::write(sessions.join("in valid.json"), "{}").unwrap();
        fs::write(
            sessions.join("ok.json"),
            r#"{"id":"ok","query":"q","videos":[]}"#,
        )
        .unwrap();
        let listed = Store::at(dir.path()).list_sessions(10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "ok");
        assert!(listed[0].created_at > 0);
    }

    #[test]
    fn list_sessions_breaks_ties_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        for id in ["b", "a"] {
            store
                .save_session(&Session {
                    id: id.into(),
                    query: id.into(),
                    queries: vec![],
                    videos: vec![],
                    scores: BTreeMap::new(),
                    score_reasons: BTreeMap::new(),
                    model_scores: BTreeMap::new(),
                    created_at: 10,
                })
                .unwrap();
        }
        let listed = store.list_sessions(10).unwrap();
        assert_eq!(listed[0].id, "a");
        assert_eq!(listed[1].id, "b");
    }

    #[test]
    fn cache_put_get_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        assert_eq!(store.cache_get("pages", "k", 3600).unwrap(), None);
        store.cache_put("pages", "k", "corpo").unwrap();
        assert_eq!(
            store.cache_get("pages", "k", 3600).unwrap().as_deref(),
            Some("corpo")
        );
    }

    #[test]
    fn cache_expires_entries() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        store.cache_put("pages", "k", "corpo").unwrap();
        let path = store.cache_file("pages", "k").unwrap();
        let mut entry: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        entry["storedAt"] = serde_json::json!(0);
        fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert_eq!(store.cache_get("pages", "k", 1).unwrap(), None);
        assert!(!path.exists());
    }

    #[test]
    fn cache_rejects_unsafe_kind() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        assert!(store.cache_put("../x", "k", "v").is_err());
        assert!(store.cache_get("pages/x", "k", 10).is_err());
        assert!(store.cache_get("", "k", 10).is_err());
    }

    #[test]
    fn cache_clear_is_recursive_and_reports_count() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        assert_eq!(store.cache_clear().unwrap(), 0);
        store.cache_put("pages", "a", "1").unwrap();
        store.cache_put("transcripts", "b", "2").unwrap();
        assert_eq!(store.cache_clear().unwrap(), 2);
        assert!(!dir.path().join("cache").exists());
    }

    #[test]
    fn store_root_accessor_matches_constructor() {
        let store = Store::at("algum/caminho");
        assert_eq!(store.root(), std::path::Path::new("algum/caminho"));
    }
}

#[cfg(test)]
mod pacer_tests {
    use super::*;

    #[test]
    fn config_defaults_match_spec() {
        let c = Config::default();
        assert_eq!(c.pace_min_ms, 500);
        assert_eq!(c.pace_jitter_ms, 1000);
        assert_eq!(c.backoff_initial_ms, 45_000);
        assert_eq!(c.backoff_max_ms, 86_400_000);
        assert_eq!(c.breaker_after, 3);
        assert_eq!(c.breaker_ms, 900_000);
        assert_eq!(c.concurrency, 2);
    }

    #[test]
    fn ensure_pacer_files_creates_config_and_clients() {
        let dir = tempfile::tempdir().unwrap();
        let config = ensure_pacer_files(dir.path()).unwrap();
        assert_eq!(config.pace_min_ms, 500);
        assert!(dir.path().join("config.json").is_file());
        let clients: Value =
            serde_json::from_slice(&fs::read(dir.path().join("clients.json")).unwrap()).unwrap();
        assert!(clients["ANDROID"]["clientVersion"].is_string());
        assert!(clients["IOS"]["clientName"].is_string());
    }

    #[test]
    fn ensure_pacer_files_keeps_edited_config() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.json"),
            r#"{"pace_min_ms":10,"pace_jitter_ms":0}"#,
        )
        .unwrap();
        let config = ensure_pacer_files(dir.path()).unwrap();
        assert_eq!(config.pace_min_ms, 10);
        assert_eq!(config.pace_jitter_ms, 0);
        assert_eq!(config.breaker_after, 3);
    }

    #[test]
    fn overlapping_pace_block_schedules_next_slot() {
        let dir = tempfile::tempdir().unwrap();
        ensure_pacer_files(dir.path()).unwrap();
        let state_path = dir.path().join("state/pacer.json");
        fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        let past = now_millis().saturating_sub(10_000);
        write_json_atomic(
            &state_path,
            &PacerState {
                next_allowed_ms: past,
                ..Default::default()
            },
        )
        .unwrap();
        pace_block(dir.path()).unwrap();
        let state = read_pacer_state(&state_path);
        assert!(state.next_allowed_ms > now_millis());
    }

    #[test]
    fn breaker_blocks_until_deadline() {
        let dir = tempfile::tempdir().unwrap();
        ensure_pacer_files(dir.path()).unwrap();
        let state_path = dir.path().join("state/pacer.json");
        fs::create_dir_all(state_path.parent().unwrap()).unwrap();
        write_json_atomic(
            &state_path,
            &PacerState {
                breaker_until_ms: now_millis() + 60_000,
                ..Default::default()
            },
        )
        .unwrap();
        let error = pace_block(dir.path()).unwrap_err().to_string();
        assert!(error.contains("pausa de proteção"));
    }

    #[test]
    fn record_block_doubles_backoff_and_trips_breaker() {
        let dir = tempfile::tempdir().unwrap();
        ensure_pacer_files(dir.path()).unwrap();
        let state_path = dir.path().join("state/pacer.json");
        record_block(dir.path()).unwrap();
        let first = read_pacer_state(&state_path);
        assert_eq!(first.backoff_ms, 45_000);
        assert_eq!(first.consecutive_blocks, 1);
        assert_eq!(first.breaker_until_ms, 0);
        record_block(dir.path()).unwrap();
        let second = read_pacer_state(&state_path);
        assert_eq!(second.backoff_ms, 90_000);
        assert_eq!(second.consecutive_blocks, 2);
        assert_eq!(second.breaker_until_ms, 0);
        record_block(dir.path()).unwrap();
        let third = read_pacer_state(&state_path);
        assert_eq!(third.consecutive_blocks, 3);
        assert!(third.breaker_until_ms > now_millis());
    }

    #[test]
    fn record_block_caps_backoff() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("config.json"),
            r#"{"backoff_initial_ms":10,"backoff_max_ms":25}"#,
        )
        .unwrap();
        record_block(dir.path()).unwrap();
        record_block(dir.path()).unwrap();
        record_block(dir.path()).unwrap();
        let state = read_pacer_state(&dir.path().join("state/pacer.json"));
        assert_eq!(state.backoff_ms, 25);
    }

    #[test]
    fn record_success_resets_blocks_and_backoff() {
        let dir = tempfile::tempdir().unwrap();
        ensure_pacer_files(dir.path()).unwrap();
        record_block(dir.path()).unwrap();
        record_success(dir.path()).unwrap();
        let state = read_pacer_state(&dir.path().join("state/pacer.json"));
        assert_eq!(state.consecutive_blocks, 0);
        assert_eq!(state.backoff_ms, 0);
    }

    #[test]
    fn pacer_state_is_valid_swift_json() {
        let dir = tempfile::tempdir().unwrap();
        record_block(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join("state/pacer.json")).unwrap();
        assert!(text.contains("\"backoffMs\" : 45000"));
        assert!(text.contains("\"consecutiveBlocks\" : 1"));
    }

    #[test]
    fn corrupt_pacer_state_falls_back_to_default() {
        let dir = tempfile::tempdir().unwrap();
        ensure_pacer_files(dir.path()).unwrap();
        fs::create_dir_all(dir.path().join("state")).unwrap();
        fs::write(dir.path().join("state/pacer.json"), "quebrado").unwrap();
        let state = read_pacer_state(&dir.path().join("state/pacer.json"));
        assert_eq!(state.next_allowed_ms, 0);
        assert_eq!(state.consecutive_blocks, 0);
    }
}

#[cfg(test)]
mod transcript_tests {
    use super::*;
    use base64::Engine;

    #[test]
    fn panel_params_encodes_protobuf_149() {
        let encoded = panel_params("jNQXAC9IVRw");
        assert_eq!(encoded, "qgkPCgtqTlFYQUM5SVZSdxgC");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&encoded)
            .unwrap();
        let mut expected = vec![0xAA, 0x09, 0x0F, 0x0A, 0x0B];
        expected.extend_from_slice(b"jNQXAC9IVRw");
        expected.extend_from_slice(&[0x18, 0x02]);
        assert_eq!(decoded, expected);
    }

    #[test]
    fn collect_panel_segments_extracts_initial_segments() {
        let data = json!({
            "actions": [{
                "updateEngagementPanelAction": {
                    "content": {
                        "transcriptRenderer": {
                            "content": {
                                "transcriptSearchPanelRenderer": {
                                    "body": {
                                        "transcriptSegmentListRenderer": {
                                            "initialSegments": [
                                                {"transcriptSegmentRenderer": {
                                                    "startMs": "1500",
                                                    "endMs": "4000",
                                                    "snippets": [{"snippet": "Olá "}, {"snippet": "mundo"}]
                                                }},
                                                {"transcriptSegmentRenderer": {
                                                    "startMs": "4000",
                                                    "endMs": "5000",
                                                    "snippets": [{"snippet": "  "}]
                                                }}
                                            ]
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        });
        let mut segments = Vec::new();
        collect_panel_segments(&data, &mut segments);
        assert_eq!(segments.len(), 1);
        assert!((segments[0].start - 1.5).abs() < 1e-9);
        assert!((segments[0].duration - 2.5).abs() < 1e-9);
        assert_eq!(segments[0].text, "Olá mundo");
    }

    #[test]
    fn collect_panel_segments_accepts_runs_and_empty_panel() {
        let data = json!({
            "nested": {"transcriptSegmentRenderer": {
                "startMs": 250,
                "snippets": [{"snippet": {"runs": [{"text": "Oi"}]}}]
            }}
        });
        let mut segments = Vec::new();
        collect_panel_segments(&data, &mut segments);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Oi");
        assert!((segments[0].start - 0.25).abs() < 1e-9);
        assert!((segments[0].duration - 0.0).abs() < 1e-9);
        let mut empty = Vec::new();
        collect_panel_segments(&json!({}), &mut empty);
        assert!(empty.is_empty());
    }

    #[test]
    fn select_track_prefers_manual_and_original_language() {
        let tracks = json!([
            {"languageCode": "pt", "kind": "asr", "baseUrl": "pt-asr"},
            {"languageCode": "en", "kind": "asr", "baseUrl": "en-asr"},
            {"languageCode": "de", "baseUrl": "de-manual"},
            {"languageCode": "en", "baseUrl": "en-manual"}
        ]);
        let tracks = tracks.as_array().unwrap();
        let selected = select_track_with(tracks, Some("de")).unwrap();
        assert_eq!(selected["baseUrl"], "de-manual");
        let selected = select_track_with(tracks, Some("en")).unwrap();
        assert_eq!(selected["baseUrl"], "en-manual");
        let selected = select_track_with(tracks, None).unwrap();
        assert_eq!(selected["baseUrl"], "en-manual");
        let only_asr = json!([
            {"languageCode": "en", "kind": "asr", "baseUrl": "en-asr"},
            {"languageCode": "pt", "kind": "asr", "baseUrl": "pt-asr"}
        ]);
        assert_eq!(
            select_track_with(only_asr.as_array().unwrap(), Some("pt")).unwrap()["baseUrl"],
            "pt-asr"
        );
    }

    #[test]
    fn select_track_prefers_original_audio_even_over_manual_translation() {
        // Vídeo falado em inglês com ASR em inglês e legenda manual traduzida
        // para português: a transcrição deve ser a original (ASR), não a traduzida.
        let tracks = json!([
            {"languageCode": "pt", "baseUrl": "https://x/timedtext?lang=pt"},
            {"languageCode": "en", "kind": "asr", "baseUrl": "https://x/timedtext?lang=en&kind=asr"},
            {"languageCode": "es", "baseUrl": "https://x/timedtext?lang=es"}
        ]);
        let selected = select_track_with(tracks.as_array().unwrap(), Some("en")).unwrap();
        assert_eq!(selected["baseUrl"], "https://x/timedtext?lang=en&kind=asr");
        // Entre faixas no idioma original, a manual tem prioridade sobre a ASR.
        let both = json!([
            {"languageCode": "en", "kind": "asr", "baseUrl": "https://x/timedtext?lang=en&kind=asr"},
            {"languageCode": "en", "baseUrl": "https://x/timedtext?lang=en"}
        ]);
        let selected = select_track_with(both.as_array().unwrap(), Some("en")).unwrap();
        assert_eq!(selected["baseUrl"], "https://x/timedtext?lang=en");
    }

    #[test]
    fn select_track_matches_original_subtag_and_ignores_translations() {
        let tracks = json!([
            {"languageCode": "pt-BR", "baseUrl": "https://x/timedtext?lang=pt-BR&tlang=pt-BR"},
            {"languageCode": "en", "kind": "asr", "baseUrl": "https://x/timedtext?lang=en&kind=asr"},
            {"languageCode": "pt", "baseUrl": "https://x/timedtext?lang=pt"}
        ]);
        let selected = select_track_with(tracks.as_array().unwrap(), Some("en-US")).unwrap();
        assert_eq!(selected["languageCode"], "en");
        let selected = select_track_with(tracks.as_array().unwrap(), Some("pt-BR")).unwrap();
        // A faixa pt-BR com tlang é traduzida e deve ser descartada; sobra pt.
        assert_eq!(selected["languageCode"], "pt");
        let only_translated = json!([
            {"languageCode": "en", "baseUrl": "https://x/timedtext?lang=en&tlang=pt"}
        ]);
        assert!(select_track_with(only_translated.as_array().unwrap(), Some("en")).is_err());
    }

    #[test]
    fn transcript_language_rank_prefers_original_audio() {
        assert_eq!(transcript_language_rank("en", Some("en")), 0);
        assert_eq!(transcript_language_rank("pt-BR", Some("en")), 1);
        assert_eq!(transcript_language_rank("und", Some("en")), 3);
        assert_eq!(transcript_language_rank("pt", None), 1);
        assert_eq!(transcript_language_rank("en", None), 2);
        assert_eq!(transcript_language_rank("ja", None), 3);
    }

    #[test]
    fn cached_transcript_prefers_language_of_original_audio() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path());
        let details = store.video_file("jNQXAC9IVRw", "details.json").unwrap();
        fs::create_dir_all(details.parent().unwrap()).unwrap();
        write_json_atomic(
            &details,
            &json!({"video": {"id": "jNQXAC9IVRw", "language": "en"}}),
        )
        .unwrap();
        store
            .store_transcript(
                "jNQXAC9IVRw",
                "pt-BR",
                &[Segment {
                    start: 0.0,
                    duration: 1.0,
                    text: "traduzida".into(),
                }],
            )
            .unwrap();
        store
            .store_transcript(
                "jNQXAC9IVRw",
                "en",
                &[Segment {
                    start: 0.0,
                    duration: 1.0,
                    text: "original".into(),
                }],
            )
            .unwrap();
        let cached = store.cached_transcript("jNQXAC9IVRw", 3600).unwrap();
        assert_eq!(cached[0].text, "original");
    }

    #[test]
    fn original_audio_language_reads_audio_track_and_video_details() {
        let player = json!({
            "videoDetails": {"originalAudioLanguage": "es"},
            "captions": {"playerCaptionsTracklistRenderer": {
                "defaultAudioTrackIndex": 1,
                "audioTracks": [{"audioTrackId": "en.4"}, {"audioTrackId": "pt-BR.3"}]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("es"));
        let player = json!({
            "captions": {"playerCaptionsTracklistRenderer": {
                "defaultAudioTrackIndex": 1,
                "audioTracks": [{"audioTrackId": "en.4"}, {"audioTrackId": "fr-FR.3"}]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("fr-FR"));
        assert_eq!(original_audio_language(&json!({})), None);
        // Sem metadados de áudio, usa o idioma da legenda automática (ASR).
        let player = json!({
            "captions": {"playerCaptionsTracklistRenderer": {
                "audioTracks": [{"captionTrackIndices": [0, 1, 2]}],
                "captionTracks": [
                    {"languageCode": "pt-BR"},
                    {"languageCode": "en", "kind": "asr"},
                    {"languageCode": "de-DE"}
                ]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("en"));
        // Metadados explícitos têm prioridade sobre a legenda ASR.
        let player = json!({
            "videoDetails": {"defaultAudioLanguage": "ja"},
            "captions": {"playerCaptionsTracklistRenderer": {
                "captionTracks": [{"languageCode": "en", "kind": "asr"}]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("ja"));
        // Sem metadados/ASR, usa `defaultTranslationSourceTrackIndices`.
        let player = json!({
            "captions": {"playerCaptionsTracklistRenderer": {
                "defaultTranslationSourceTrackIndices": [1],
                "captionTracks": [
                    {"languageCode": "pt-BR"},
                    {"languageCode": "en"},
                    {"languageCode": "en-US", "kind": "asr"}
                ]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("en"));
        // Sem nenhuma pista direta, detecta o idioma pelo título/descrição.
        let player = json!({
            "videoDetails": {
                "title": "Luis Fonsi - Despacito ft. Daddy Yankee",
                "shortDescription": "\"Despacito\" disponible ya en todas las plataformas digitales. Sigue a Luis Fonsi en las redes sociales. Escucha lo mejor de Luis Fonsi disponible en todas las plataformas."
            },
            "captions": {"playerCaptionsTracklistRenderer": {
                "captionTracks": [
                    {"languageCode": "en"},
                    {"languageCode": "es"},
                    {"languageCode": "ja"}
                ]
            }}
        });
        assert_eq!(original_audio_language(&player).as_deref(), Some("es"));
    }

    #[test]
    fn locale_for_query_switches_chinese_to_taiwan() {
        assert_eq!(locale_for_query("rust tutorial"), ("pt", "BR"));
        assert_eq!(locale_for_query("教程"), ("zh", "TW"));
        assert_eq!(locale_for_query("rust 教程"), ("zh", "TW"));
    }

    #[test]
    fn client_payload_merges_client_context_and_handles_unknown_storage() {
        let client = load_client("ANDROID");
        assert_eq!(client["clientName"], "ANDROID");
        assert_eq!(client["androidSdkVersion"], 34);
        assert!(client.get("name").is_none());
        let payload = client_payload(&client, "pt", "BR", "jNQXAC9IVRw");
        assert_eq!(payload["context"]["client"]["hl"], "pt");
        assert_eq!(payload["context"]["client"]["gl"], "BR");
        assert_eq!(payload["videoId"], "jNQXAC9IVRw");
        assert_eq!(client_name_id("IOS"), "5");
        assert_eq!(client_name_id("ANDROID"), "3");
        assert_eq!(client_name_id("WEB"), "1");
        assert!(client_user_agent(&client).starts_with("com.google.android.youtube/"));
    }

    #[test]
    fn parse_timedtext_body_accepts_json_and_xml_and_rejects_empty() {
        let json_body = r#"{"events":[{"tStartMs":0,"dDurationMs":1000,"segs":[{"utf8":"oi"}]}]}"#;
        assert_eq!(parse_timedtext_body(json_body).unwrap()[0].text, "oi");
        let xml = r#"<transcript><text start="1" dur="2">olá</text></transcript>"#;
        assert_eq!(parse_timedtext_body(xml).unwrap()[0].start, 1.0);
        assert!(parse_timedtext_body("   ").is_err());
    }

    #[test]
    fn language_from_timedtext_url_reads_lang() {
        assert_eq!(
            crate::brave::language_from_timedtext_url(
                "https://www.youtube.com/api/timedtext?v=x&lang=pt-BR&fmt=json3"
            ),
            "pt-BR"
        );
        assert_eq!(
            crate::brave::language_from_timedtext_url("https://x/timedtext?v=x"),
            "und"
        );
    }
}
