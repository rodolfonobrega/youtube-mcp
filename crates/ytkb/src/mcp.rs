//! Servidor MCP (stdio, JSON-RPC 2.0) embutido no `ytkb`.
//!
//! Reserva estritamente o `stdout` para mensagens do protocolo MCP.
//! Nunca expõe caminhos de executáveis, modelos ou destinos arbitrários
//! de escrita como parâmetros de ferramenta.

use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufRead, Write};
use ytcore::{Client, Session, Store};

const PROTOCOL_VERSION: &str = "2024-11-05";

fn tools_schema() -> Value {
    json!([
        {
            "name": "youtube_search",
            "description": "Search YouTube anonymously across languages and save results in a local session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Primary search query." },
                    "q_en": { "type": "string" },
                    "q_pt": { "type": "string" },
                    "q_zh": { "type": "string" },
                    "q_fr": { "type": "string" },
                    "max_age": { "type": "string", "enum": ["dia", "semana", "mes", "ano", "day", "week", "month", "year"] },
                    "from_date": { "type": "string", "description": "Inclusive YYYY-MM-DD lower bound." },
                    "to_date": { "type": "string", "description": "Inclusive YYYY-MM-DD upper bound." },
                    "backend": { "type": "string", "enum": ["http", "brave"], "default": "http" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum videos returned; the complete search remains saved in the session." },
                    "rank": { "type": "boolean", "default": false, "description": "Order returned videos by approximate lexical relevance to the queries before limiting; may miss relevant videos with different wording." },
                    "compact": { "type": "boolean", "default": false, "description": "Return only ID, title, channel, duration, URL and origin for each video." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "youtube_explore",
            "description": "Expand a search session by following related YouTube videos (BFS) to discover differently titled but relevant videos.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string" },
                    "seeds": { "type": "integer", "minimum": 1, "maximum": 20, "default": 5 },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 1 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 60, "description": "Maximum total videos in the session, including existing results; set above the current total to discover more." },
                    "response_limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum videos in the response; does not change the saved session or exploration limit." },
                    "only_new": { "type": "boolean", "default": false, "description": "Return only videos discovered by this call." },
                    "rank": { "type": "boolean", "default": false, "description": "Order returned videos by approximate lexical relevance to the session queries; does not change which videos are saved." },
                    "compact": { "type": "boolean", "default": false, "description": "Return only ID, title, channel, duration, URL and origin for each video." },
                    "backend": { "type": "string", "enum": ["http", "brave"], "default": "http" }
                },
                "required": ["session"]
            }
        },
        {
            "name": "youtube_video",
            "description": "Fetch full metadata, description, chapters, and stats for a YouTube video ID.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }
        },
        {
            "name": "youtube_transcript",
            "description": "Fetch the timestamped transcript for a YouTube video in its original language.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "from": { "type": "string", "description": "Optional start timestamp (e.g. 1:00)." },
                    "to": { "type": "string", "description": "Optional end timestamp (e.g. 5:00)." },
                    "max_segments": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Limit returned segments; use next_offset to continue with the same time range." },
                    "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Skip this many segments within the selected time range." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "youtube_grep",
            "description": "Search inside a video's transcript for matching timestamped snippets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "term": { "type": "string" }
                },
                "required": ["id", "term"]
            }
        },
        {
            "name": "youtube_related",
            "description": "List related videos recommended by YouTube for a given video ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "backend": { "type": "string", "enum": ["http", "brave"], "default": "http" }
                },
                "required": ["id"]
            }
        },
        {
            "name": "youtube_comments",
            "description": "Fetch top comments (or a continuation page) for a YouTube video ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "continuation": { "type": "string" }
                },
                "required": ["id"]
            }
        },
        {
            "name": "youtube_links",
            "description": "Extract external URLs cited in descriptions and transcripts across a session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string" },
                    "min_count": { "type": "integer", "minimum": 1, "default": 1 },
                    "top": { "type": "integer", "minimum": 0, "default": 20 }
                },
                "required": ["session"]
            }
        },
        {
            "name": "youtube_rerank",
            "description": "Rank videos in a session by relevance using local lexical scoring.",
            "inputSchema": {
                "type": "object",
                "properties": { "session": { "type": "string" } },
                "required": ["session"]
            }
        },
        {
            "name": "youtube_pick_start",
            "description": "Open the optional desktop picker (ytpicker) for the user to curate videos in a session. Non-blocking; poll with youtube_pick_status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string" },
                    "message": { "type": "string" }
                },
                "required": ["session"]
            }
        },
        {
            "name": "youtube_pick_status",
            "description": "Check the current status of a picker selection request (waiting, sent, moreRequest, dismissed).",
            "inputSchema": {
                "type": "object",
                "properties": { "session": { "type": "string" } },
                "required": ["session"]
            }
        },
        {
            "name": "youtube_doctor",
            "description": "Check live connectivity against YouTube endpoints (search, details, related, comments, transcript).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "youtube_frame",
            "description": "Capture a video frame as an image so the agent can visually inspect slides, charts, hardware, recipes, diagrams, or screens. Uses YouTube storyboards by default; set sharp=true for a full-resolution browser screenshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "YouTube video ID." },
                    "time": { "type": "string", "description": "Timestamp such as '2:05' or '125'." },
                    "sharp": { "type": "boolean", "default": false, "description": "If true, capture a sharp frame using an isolated Chromium browser." }
                },
                "required": ["id", "time"]
            }
        }
    ])
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    str_arg(args, key).ok_or_else(|| anyhow::anyhow!("Missing required string argument '{key}'"))
}

fn validate_backend(backend: &str) -> Result<&str> {
    match backend {
        "http" | "brave" => Ok(backend),
        _ => anyhow::bail!("Invalid backend '{backend}'; use 'http' or 'brave'"),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn explore_limit_message(initial_total: usize, limit: usize) -> Option<String> {
    if initial_total < limit {
        None
    } else if initial_total >= 200 {
        Some(format!("Session already contains {initial_total} videos; the MCP limit cannot exceed 200. Start a smaller search session to explore."))
    } else {
        Some(format!("Session already contains {initial_total} videos, reaching the total limit of {limit}; set limit above {initial_total} to explore."))
    }
}

fn response_videos(
    videos: &[ytcore::Video],
    queries: &[String],
    args: &Value,
    limit_key: &str,
) -> Vec<Value> {
    let selected: Vec<ytcore::Video> = if args.get("rank").and_then(Value::as_bool).unwrap_or(false)
    {
        ytcore::rerank::lexical_rank_queries(queries, videos)
            .into_iter()
            .map(|r| r.video)
            .collect()
    } else {
        videos.to_vec()
    };
    let limit = args
        .get(limit_key)
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 200) as usize)
        .unwrap_or(selected.len());
    let compact = args
        .get("compact")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    selected.into_iter().take(limit).map(|v| {
        if compact {
            json!({"id": v.id, "title": v.title, "channel": v.channel, "duration": v.duration, "url": v.url, "origin": v.origin})
        } else {
            serde_json::to_value(v).expect("Video serialization is infallible")
        }
    }).collect()
}

fn paginate_segments<T>(segments: Vec<T>, args: &Value) -> (Vec<T>, usize, Option<usize>) {
    let total = segments.len();
    let offset = args
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(total as u64) as usize;
    let limit = args
        .get("max_segments")
        .and_then(Value::as_u64)
        .map(|n| n.clamp(1, 1000) as usize)
        .unwrap_or(total);
    let page: Vec<T> = segments.into_iter().skip(offset).take(limit).collect();
    let next = offset + page.len();
    (page, total, (next < total).then_some(next))
}

async fn call_tool(name: &str, args: &Value, client: &Client) -> Result<Value> {
    let store = Store::at(Store::default_root()?);
    match name {
        "youtube_search" => {
            let query = req_str(args, "query")?;
            let backend = validate_backend(str_arg(args, "backend").unwrap_or("http"))?;
            let max_age = str_arg(args, "max_age").map(str::to_owned);
            let mut queries = vec![query.to_owned()];
            for k in ["q_en", "q_pt", "q_zh", "q_fr"] {
                if let Some(q) = str_arg(args, k) {
                    if !queries.iter().any(|x| x == q) {
                        queries.push(q.to_owned());
                    }
                }
            }
            let from = str_arg(args, "from_date");
            let to = str_arg(args, "to_date");
            if let Some(d) = from {
                if !ytcore::date_filter::valid_iso_date(d) {
                    anyhow::bail!("Invalid from_date '{d}'; expected YYYY-MM-DD");
                }
            }
            if let Some(d) = to {
                if !ytcore::date_filter::valid_iso_date(d) {
                    anyhow::bail!("Invalid to_date '{d}'; expected YYYY-MM-DD");
                }
            }
            if let (Some(f), Some(t)) = (from, to) {
                if f > t {
                    anyhow::bail!("Invalid date range: from_date '{f}' is after to_date '{t}'");
                }
            }

            let mut seen = HashSet::new();
            let mut videos = Vec::new();
            for q in &queries {
                let batch = if backend == "brave" {
                    let q_owned = q.clone();
                    let age = max_age.clone();
                    tokio::task::spawn_blocking(move || {
                        ytcore::brave::search_with_age(&q_owned, age.as_deref())
                    })
                    .await??
                } else {
                    client.search_with_age(q, max_age.as_deref()).await?
                };
                for mut v in batch {
                    if seen.insert(v.id.clone()) {
                        v.origin = Some(backend.to_owned());
                        videos.push(v);
                    }
                }
            }
            if from.is_some() || to.is_some() {
                let mut filtered = Vec::new();
                for mut v in videos {
                    if let Ok(details) = client.details(&v.id).await {
                        v.published_at = details.video.published_at.clone();
                    }
                    if let Some(day) = v
                        .published_at
                        .as_deref()
                        .and_then(ytcore::date_filter::published_date)
                    {
                        let after_ok = from.map(|f| day >= f).unwrap_or(true);
                        let before_ok = to.map(|t| day <= t).unwrap_or(true);
                        if after_ok && before_ok {
                            filtered.push(v);
                        }
                    }
                }
                videos = filtered;
            }
            let ts = now_ms();
            let id = format!("{ts}-{}", std::process::id());
            let session = Session {
                id: id.clone(),
                created_at: ts,
                query: query.to_owned(),
                queries,
                videos: videos.clone(),
                scores: BTreeMap::new(),
                score_reasons: BTreeMap::new(),
                model_scores: BTreeMap::new(),
            };
            store.save_session(&session)?;
            let total = videos.len();
            let returned = response_videos(&videos, &session.queries, args, "limit");
            Ok(json!({ "id": id, "count": returned.len(), "total": total, "videos": returned }))
        }
        "youtube_explore" => {
            let session_id = req_str(args, "session")?;
            Store::validate_session_id(session_id)?;
            let seeds = args
                .get("seeds")
                .and_then(Value::as_u64)
                .unwrap_or(5)
                .clamp(1, 20) as usize;
            let depth = args
                .get("depth")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 4) as u8;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(60)
                .clamp(1, 200) as usize;
            let backend = validate_backend(str_arg(args, "backend").unwrap_or("http"))?;
            let mut session = store.load_session(session_id)?;
            let initial_total = session.videos.len();
            let opts = ytcore::explore::ExploreOptions {
                seeds,
                depth,
                limit,
                backend: backend.to_owned(),
            };
            let mut source = ytcore::explore::ClientSource { client, backend };
            let outcome =
                ytcore::explore::expand_with(&mut session, &opts, &mut source, |_| {}).await?;
            store.save_session(&session)?;
            let only_new = args
                .get("only_new")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let candidates = if only_new {
                &outcome.added
            } else {
                &session.videos
            };
            let returned = response_videos(candidates, &session.queries, args, "response_limit");
            Ok(json!({
                "session": session_id,
                "added": outcome.added.len(),
                "total": session.videos.len(),
                "calls": outcome.calls,
                "initial_total": initial_total,
                "limit": limit,
                "reason": if initial_total >= limit { Some("limit_reached") } else { None },
                "message": explore_limit_message(initial_total, limit),
                "errors": outcome.errors,
                "returned": returned.len(),
                "videos": returned
            }))
        }
        "youtube_video" => {
            let id = req_str(args, "id")?;
            ytcore::validate_video_id(id)?;
            Ok(serde_json::to_value(client.details(id).await?)?)
        }
        "youtube_transcript" => {
            let id = req_str(args, "id")?;
            ytcore::validate_video_id(id)?;
            let from = str_arg(args, "from")
                .map(ytcore::links::parse_time)
                .transpose()?
                .unwrap_or(0.0);
            let to = str_arg(args, "to")
                .map(ytcore::links::parse_time)
                .transpose()?
                .unwrap_or(f64::INFINITY);
            if to < from {
                anyhow::bail!("End timestamp must be greater than or equal to start timestamp");
            }
            let segments: Vec<_> = client
                .transcript(id)
                .await?
                .into_iter()
                .filter(|s| s.start <= to && s.start + s.duration >= from)
                .collect();
            let (selected, total, next_offset) = paginate_segments(segments, args);
            Ok(
                json!({ "id": id, "count": selected.len(), "total": total, "next_offset": next_offset, "segments": selected, "caption_origin": "unknown", "notice": "Captions may contain errors. Verify prices, numbers, and other important details against the original audio at the indicated timestamps." }),
            )
        }
        "youtube_grep" => {
            let id = req_str(args, "id")?;
            ytcore::validate_video_id(id)?;
            let term = req_str(args, "term")?.to_lowercase();
            let matches: Vec<_> = client
                .transcript(id)
                .await?
                .into_iter()
                .filter(|s| s.text.to_lowercase().contains(&term))
                .collect();
            Ok(
                json!({ "id": id, "term": term, "count": matches.len(), "matches": matches, "caption_origin": "unknown", "notice": "Captions may contain errors. Verify prices, numbers, and other important details against the original audio at the indicated timestamps." }),
            )
        }
        "youtube_related" => {
            let id = req_str(args, "id")?;
            ytcore::validate_video_id(id)?;
            let backend = validate_backend(str_arg(args, "backend").unwrap_or("http"))?;
            let videos = if backend == "brave" {
                let owned = id.to_owned();
                tokio::task::spawn_blocking(move || ytcore::brave::related(&owned)).await??
            } else {
                client.related(id).await?
            };
            Ok(json!({ "id": id, "count": videos.len(), "videos": videos }))
        }
        "youtube_comments" => {
            let id = req_str(args, "id")?;
            ytcore::validate_video_id(id)?;
            let page = client
                .comments_page(id, str_arg(args, "continuation"))
                .await?;
            Ok(serde_json::to_value(page)?)
        }
        "youtube_links" => {
            let session_id = req_str(args, "session")?;
            Store::validate_session_id(session_id)?;
            let min_count = args
                .get("min_count")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1) as usize;
            let top = args.get("top").and_then(Value::as_u64).unwrap_or(20) as usize;
            let data = store.load_session(session_id)?;
            let mut texts = Vec::new();
            for video in data.videos {
                if let Ok(detail) = client.details(&video.id).await {
                    texts.push((video.id.clone(), detail.description));
                }
                if let Ok(segments) = client.transcript(&video.id).await {
                    let joined = segments
                        .into_iter()
                        .map(|s| s.text)
                        .collect::<Vec<_>>()
                        .join(" ");
                    texts.push((video.id.clone(), joined));
                }
            }
            let refs: Vec<_> = texts
                .iter()
                .map(|(id, t)| (id.as_str(), t.as_str()))
                .collect();
            Ok(serde_json::to_value(ytcore::links::extract(
                &refs, min_count, top,
            ))?)
        }
        "youtube_rerank" => {
            let session_id = req_str(args, "session")?;
            Store::validate_session_id(session_id)?;
            let mut session = store.load_session(session_id)?;
            let mut queries = session.queries.clone();
            if !session.query.trim().is_empty() && !queries.contains(&session.query) {
                queries.insert(0, session.query.clone());
            }
            let ranked = ytcore::rerank::lexical_rank_queries(&queries, &session.videos);
            session.videos = ranked.iter().map(|i| i.video.clone()).collect();
            session.scores = ranked
                .iter()
                .map(|i| (i.video.id.clone(), i.score))
                .collect();
            session.score_reasons = ranked
                .iter()
                .filter_map(|i| i.reason.as_ref().map(|r| (i.video.id.clone(), r.clone())))
                .collect();
            session.model_scores.clear();
            store.save_session(&session)?;
            Ok(json!({ "session": session_id, "ranked": ranked }))
        }
        "youtube_pick_start" => {
            let session_id = req_str(args, "session")?;
            Store::validate_session_id(session_id)?;
            let session = store.load_session(session_id)?;
            let message = str_arg(args, "message").unwrap_or("Escolha os vídeos sobre o assunto");
            let req_path = store.request_path(session_id)?;
            let payload = crate::build_request_payload(&store, session_id, message, &session)?;
            ytcore::write_json_atomic(&req_path, &payload)?;
            if std::env::var_os("YTKB_NO_OPEN").is_none() {
                let _ = crate::open_picker(session_id);
            }
            Ok(json!({ "status": "waiting", "session": session_id }))
        }
        "youtube_pick_status" => {
            let session_id = req_str(args, "session")?;
            Store::validate_session_id(session_id)?;
            let req_path = store.request_path(session_id)?;
            if !req_path.exists() {
                return Ok(json!({ "status": "none", "session": session_id }));
            }
            let data: Value = serde_json::from_slice(&std::fs::read(&req_path)?)?;
            let state = data
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("waiting");
            if state == "waiting" {
                Ok(json!({ "status": "waiting", "session": session_id }))
            } else {
                Ok(crate::deliver_request(&data))
            }
        }
        "youtube_doctor" => {
            let id = "jNQXAC9IVRw";
            let checks = [
                (
                    "search",
                    client.search("YouTube").await.map(|v| !v.is_empty()),
                ),
                (
                    "details",
                    client.details(id).await.map(|v| !v.video.title.is_empty()),
                ),
                ("related", client.related(id).await.map(|v| !v.is_empty())),
                ("comments", client.comments(id).await.map(|v| !v.is_empty())),
                (
                    "transcript",
                    client.transcript(id).await.map(|v| !v.is_empty()),
                ),
            ];
            let mut ok = true;
            let mut out = Vec::new();
            for (check, res) in checks {
                match res {
                    Ok(true) => out.push(json!({ "check": check, "ok": true })),
                    Ok(false) => {
                        ok = false;
                        out.push(json!({ "check": check, "ok": false, "error": "empty" }));
                    }
                    Err(e) => {
                        ok = false;
                        out.push(json!({ "check": check, "ok": false, "error": format!("{e:#}") }));
                    }
                }
            }
            let update = match Store::default_root() {
                Ok(root) => Some(
                    ytcore::update::check_for_updates(
                        &root,
                        ytcore::update::DEFAULT_REPO,
                        env!("CARGO_PKG_VERSION"),
                        false,
                    )
                    .await,
                ),
                Err(_) => None,
            };
            Ok(json!({ "ok": ok, "checks": out, "update": update }))
        }
        other => anyhow::bail!("Unknown tool: {other}"),
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn write_msg(stdout: &mut impl Write, msg: &Value) -> io::Result<()> {
    let line = serde_json::to_string(msg).map_err(io::Error::other)?;
    stdout.write_all(line.as_bytes())?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

pub async fn serve(client: &Client) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                write_msg(&mut stdout, &err)?;
                continue;
            }
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        if id.is_none() {
            continue;
        }
        let id = id.unwrap();
        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "youtube-mcp", "version": env!("CARGO_PKG_VERSION") }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools_schema() }
            }),
            "tools/call" => {
                let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if tool == "youtube_frame" {
                    let frame_res: Result<(String, f64, bool, Vec<u8>)> = async {
                        let vid = req_str(&args, "id")?.to_owned();
                        ytcore::validate_video_id(&vid)?;
                        let time_str = req_str(&args, "time")?;
                        let seconds = ytcore::links::parse_time(time_str)?;
                        let sharp = args.get("sharp").and_then(Value::as_bool).unwrap_or(false);
                        let png = if sharp {
                            let v = vid.clone();
                            tokio::task::spawn_blocking(move || ytcore::brave::frame(&v, seconds))
                                .await??
                        } else {
                            let tmp_path = std::env::temp_dir().join(format!(
                                "ytkb-mcp-frame-{}-{}-{}.png",
                                vid,
                                seconds as u64,
                                now_ms()
                            ));
                            let res = client.storyboard_frame(&vid, seconds, &tmp_path).await;
                            let bytes = std::fs::read(&tmp_path);
                            let _ = std::fs::remove_file(&tmp_path);
                            res?;
                            bytes?
                        };
                        Ok((vid, seconds, sharp, png))
                    }
                    .await;
                    match frame_res {
                        Ok((vid, seconds, sharp, png)) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [
                                    { "type": "image", "data": encode_base64(&png), "mimeType": "image/png" },
                                    { "type": "text", "text": format!("Frame from {vid} at {seconds:.1}s (sharp={sharp})") }
                                ],
                                "isError": false
                            }
                        }),
                        Err(e) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": format!("{e:#}") }],
                                "isError": true
                            }
                        }),
                    }
                } else {
                    match call_tool(tool, &args, client).await {
                        Ok(value) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": serde_json::to_string_pretty(&value).unwrap_or_default() }],
                                "structuredContent": value,
                                "isError": false
                            }
                        }),
                        Err(e) => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "content": [{ "type": "text", "text": format!("{e:#}") }],
                                "isError": true
                            }
                        }),
                    }
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };
        write_msg(&mut stdout, &response)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explore_limit_explains_when_no_requests_can_be_made() {
        assert_eq!(explore_limit_message(59, 60), None);
        assert!(explore_limit_message(60, 60).unwrap().contains("above 60"));
        assert!(explore_limit_message(63, 60).unwrap().contains("above 63"));
        assert!(explore_limit_message(200, 200)
            .unwrap()
            .contains("cannot exceed 200"));
    }

    #[test]
    fn compact_ranked_results_are_limited_without_losing_source_videos() {
        let videos = vec![
            ytcore::Video {
                id: "aaaaaaaaaaa".into(),
                title: "Notícias de política".into(),
                description: Some("x".repeat(10000)),
                ..Default::default()
            },
            ytcore::Video {
                id: "bbbbbbbbbbb".into(),
                title: "Impressora térmica para etiquetas".into(),
                description: Some("long description".into()),
                ..Default::default()
            },
        ];
        let args = json!({"rank": true, "compact": true, "limit": 1});
        let result = response_videos(&videos, &["impressora térmica".into()], &args, "limit");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["id"], "bbbbbbbbbbb");
        assert!(result[0].get("description").is_none());
        assert_eq!(videos.len(), 2);
        let original_order = response_videos(&videos, &[], &json!({}), "limit");
        assert_eq!(original_order.len(), 2);
        assert_eq!(original_order[0]["id"], "aaaaaaaaaaa");
        assert!(original_order[0].get("description").is_some());
    }

    #[test]
    fn transcript_pages_do_not_skip_or_repeat_segments() {
        let (first, total, next) =
            paginate_segments(vec![0, 1, 2, 3, 4], &json!({"max_segments": 2}));
        assert_eq!((first, total, next), (vec![0, 1], 5, Some(2)));
        let (second, _, next) = paginate_segments(
            vec![0, 1, 2, 3, 4],
            &json!({"max_segments": 2, "offset": 2}),
        );
        assert_eq!((second, next), (vec![2, 3], Some(4)));
        let (last, _, next) = paginate_segments(
            vec![0, 1, 2, 3, 4],
            &json!({"max_segments": 2, "offset": 4}),
        );
        assert_eq!((last, next), (vec![4], None));
    }

    #[test]
    fn tools_schema_never_exposes_exec_or_output_paths() {
        let tools = tools_schema();
        let list = tools.as_array().unwrap();
        assert!(list.len() >= 10);
        for tool in list {
            let props = tool["inputSchema"]["properties"].as_object().unwrap();
            for forbidden in [
                "server",
                "model",
                "output",
                "exec",
                "command",
                "path",
                "browser_path",
            ] {
                assert!(
                    !props.contains_key(forbidden),
                    "tool {} must not expose {forbidden}",
                    tool["name"]
                );
            }
        }
    }
}
