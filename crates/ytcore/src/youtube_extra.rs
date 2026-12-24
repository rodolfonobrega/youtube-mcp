use super::{
    cache_enabled, cache_ttl, defer_requests, extract_json, file_is_fresh, pace, string, text,
    validate_id, write_json_atomic, Client, Store, Video,
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDetails {
    pub video: Video,
    pub description: String,
    #[serde(alias = "channel_id")]
    pub channel_id: String,
    pub views: String,
    pub published: String,
    pub keywords: Vec<String>,
    #[serde(alias = "is_live")]
    pub is_live: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentPage {
    pub comments: Vec<Comment>,
    pub continuation: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub text: String,
    pub published: String,
    pub likes: String,
}

impl Client {
    /// Consulta a data exata de publicação de um vídeo (ISO 8601) usando o
    /// cache de detalhes, o player InnerTube WEB e, por fim, a página do vídeo.
    pub async fn published_at(&self, id: &str) -> Result<String> {
        validate_id(id)?;
        let store = Store::new().ok();
        let details_path = store
            .as_ref()
            .and_then(|store| store.video_file(id, "details.json").ok());
        if cache_enabled() {
            if let Some(path) = &details_path {
                if file_is_fresh(path, cache_ttl()) {
                    if let Ok(bytes) = std::fs::read(path) {
                        if let Ok(details) = serde_json::from_slice::<VideoDetails>(&bytes) {
                            for candidate in [
                                Some(details.published.as_str()),
                                details.video.published_at.as_deref(),
                                details.video.published.as_deref(),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                if crate::date_filter::published_date(candidate).is_some() {
                                    return Ok(candidate.to_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
        match self.player_response("WEB", id, "pt", "BR").await {
            Ok(player) => {
                if let Some(published) = published_from_player(&player) {
                    return Ok(published);
                }
            }
            Err(error) if crate::is_block_error(&error) => return Err(error),
            Err(_) => {}
        }
        let details = self.details(id).await?;
        for candidate in [
            Some(details.published.as_str()),
            details.video.published_at.as_deref(),
            details.video.published.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if crate::date_filter::published_date(candidate).is_some() {
                return Ok(candidate.to_owned());
            }
        }
        Err(anyhow!("Data de publicação indisponível para o vídeo {id}"))
    }

    pub async fn details(&self, id: &str) -> Result<VideoDetails> {
        validate_id(id)?;
        let store = Store::new().ok();
        let details_path = store
            .as_ref()
            .and_then(|store| store.video_file(id, "details.json").ok());
        if cache_enabled() {
            if let Some(path) = &details_path {
                if file_is_fresh(path, cache_ttl()) {
                    if let Ok(bytes) = std::fs::read(path) {
                        if let Ok(details) = serde_json::from_slice::<VideoDetails>(&bytes) {
                            return Ok(details);
                        }
                    }
                }
            }
        }
        let html = self
            .page("https://www.youtube.com/watch", &[("v", id)])
            .await?;
        let p = extract_json(&html, "ytInitialPlayerResponse")?;
        let v = &p["videoDetails"];
        if !v.is_object() {
            return Err(anyhow!(
                "Vídeo indisponível: {}",
                p["playabilityStatus"]["reason"]
                    .as_str()
                    .unwrap_or("motivo desconhecido")
            ));
        }
        let description = string(&v["shortDescription"]);
        let published = string(&p["microformat"]["playerMicroformatRenderer"]["publishDate"]);
        let chapters = parse_chapters(&description);
        let views = string(&v["viewCount"]);
        let mut storyboard = crate::storyboard::spec_from_player(&p);
        if storyboard.is_none() {
            if let Ok(remote) = self.player_response("ANDROID", id, "pt", "BR").await {
                storyboard = crate::storyboard::spec_from_player(&remote);
            }
        }
        let details = VideoDetails {
            video: Video {
                id: id.into(),
                title: string(&v["title"]),
                channel: string(&v["author"]),
                duration: string(&v["lengthSeconds"]),
                url: format!("https://www.youtube.com/watch?v={id}"),
                thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                published: (!published.is_empty()).then(|| published.clone()),
                published_at: (!published.is_empty()).then(|| published.clone()),
                description: (!description.is_empty()).then(|| description.clone()),
                language: v["defaultAudioLanguage"]
                    .as_str()
                    .map(str::to_owned)
                    .filter(|lang| !lang.is_empty()),
                origin: Some("youtube".into()),
                views: (!views.is_empty()).then(|| views.clone()),
                storyboard,
                chapters,
            },
            description,
            channel_id: string(&v["channelId"]),
            views,
            published,
            keywords: v["keywords"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            is_live: v["isLiveContent"].as_bool().unwrap_or(false),
        };
        if cache_enabled() {
            if let Some(path) = &details_path {
                let _ = write_json_atomic(path, &details);
            }
        }
        Ok(details)
    }
    pub async fn related(&self, id: &str) -> Result<Vec<Video>> {
        validate_id(id)?;
        let html = self
            .page("https://www.youtube.com/watch", &[("v", id)])
            .await?;
        let data = extract_json(&html, "ytInitialData")?;
        let mut out = Vec::new();
        collect_related(&data, &mut out);
        let mut seen = std::collections::HashSet::new();
        out.retain(|v| v.id != id && seen.insert(v.id.clone()));
        Ok(out)
    }
    pub async fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        Ok(self.comments_page(id, None).await?.comments)
    }
    pub async fn comments_page(&self, id: &str, continuation: Option<&str>) -> Result<CommentPage> {
        validate_id(id)?;
        let store = Store::new().ok();
        let comments_path = store
            .as_ref()
            .and_then(|store| store.video_file(id, "comments.json").ok());
        if continuation.is_none() && cache_enabled() {
            if let Some(path) = &comments_path {
                if file_is_fresh(path, cache_ttl()) {
                    if let Ok(bytes) = std::fs::read(path) {
                        if let Ok(page) = serde_json::from_slice::<CommentPage>(&bytes) {
                            return Ok(page);
                        }
                    }
                }
            }
        }
        let html = self
            .page("https://www.youtube.com/watch", &[("v", id)])
            .await?;
        let data = extract_json(&html, "ytInitialData")?;
        let token = match continuation {
            Some(t) => t.to_owned(),
            None => find_comment_token(&data).context("Comentários indisponíveis")?,
        };
        let key = regex::Regex::new(r#""INNERTUBE_API_KEY"\s*:\s*"([^"]+)""#)?
            .captures(&html)
            .and_then(|c| c.get(1))
            .context("Cliente YouTube indisponível")?
            .as_str();
        let ver = regex::Regex::new(r#""INNERTUBE_CLIENT_VERSION"\s*:\s*"([^"]+)""#)?
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or("2.20260101.00.00");
        pace().await?;
        let r=self.http.post("https://www.youtube.com/youtubei/v1/next").query(&[("key",key)]).json(&serde_json::json!({"context":{"client":{"clientName":"WEB","clientVersion":ver,"hl":"pt","gl":"BR"}},"continuation":token})).send().await?;
        if r.status().as_u16() == 429 {
            defer_requests(45000).await?;
            return Err(anyhow!("YouTube limitou as requisições"));
        }
        let data: Value = r.error_for_status()?.json().await?;
        let _ = super::note_success().await;
        let mut out = Vec::new();
        collect_comments(&data, &mut out);
        if out.is_empty() {
            return Err(anyhow!(
                "Não foi possível interpretar os comentários do YouTube"
            ));
        }
        let page = CommentPage {
            comments: out,
            continuation: find_next_page(&data),
        };
        if continuation.is_none() && cache_enabled() {
            if let Some(path) = &comments_path {
                let _ = write_json_atomic(path, &page);
            }
        }
        Ok(page)
    }
}
fn published_from_player(player: &Value) -> Option<String> {
    let microformat = &player["microformat"]["playerMicroformatRenderer"];
    [&microformat["publishDate"], &microformat["uploadDate"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|value| crate::date_filter::published_date(value).is_some())
        .map(str::to_owned)
}

/// Extrai capítulos de linhas da descrição no formato `0:00 Título`.
pub(crate) fn parse_chapters(description: &str) -> Vec<crate::Chapter> {
    let mut chapters = Vec::new();
    for line in description.lines() {
        let line = line.trim();
        let mut parts = line.splitn(2, char::is_whitespace);
        let Some(stamp) = parts.next() else { continue };
        let title = parts
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches(['-', '–', '—', ':', '.', ')'])
            .trim();
        if title.is_empty() || !stamp.contains(':') {
            continue;
        }
        let Ok(start) = crate::links::parse_time(stamp) else {
            continue;
        };
        if chapters
            .last()
            .is_some_and(|c: &crate::Chapter| start <= c.start)
        {
            continue;
        }
        chapters.push(crate::Chapter {
            start,
            title: title.to_string(),
        });
    }
    if chapters.len() < 2 {
        Vec::new()
    } else {
        chapters
    }
}

pub(crate) fn collect_related(v: &Value, out: &mut Vec<Video>) {
    match v {
        Value::Object(m) => {
            if let Some(x) = m.get("lockupViewModel") {
                let id = string(&x["contentId"]);
                if id.len() == 11 {
                    let meta = &x["metadata"]["lockupMetadataViewModel"];
                    out.push(Video {
                        id: id.clone(),
                        url: format!("https://www.youtube.com/watch?v={id}"),
                        title: string(&meta["title"]["content"]),
                        channel: string(
                            &meta["metadata"]["contentMetadataViewModel"]["metadataRows"][0]
                                ["metadataParts"][0]["text"]["content"],
                        ),
                        duration: string(
                            &x["contentImage"]["thumbnailViewModel"]["overlays"][0]
                                ["thumbnailBottomOverlayViewModel"]["badges"][0]
                                ["thumbnailBadgeViewModel"]["text"],
                        ),
                        ..Default::default()
                    });
                }
            }
            if let Some(v) = m
                .get("compactVideoRenderer")
                .or_else(|| m.get("videoRenderer"))
            {
                let id = string(&v["videoId"]);
                if !id.is_empty() {
                    out.push(Video {
                        id: id.clone(),
                        url: format!("https://www.youtube.com/watch?v={id}"),
                        title: text(&v["title"]),
                        channel: text(&v["shortBylineText"])
                            .chars()
                            .chain(text(&v["ownerText"]).chars())
                            .collect(),
                        duration: text(&v["lengthText"]),
                        ..Default::default()
                    });
                }
            }
            for x in m.values() {
                collect_related(x, out)
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_related(x, out)
            }
        }
        _ => {}
    }
}
fn find_comment_token(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            if m.get("targetId")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("comments-section"))
            {
                if let Some(t) = find_token(v) {
                    return Some(t);
                }
            }
            m.values().find_map(find_comment_token)
        }
        Value::Array(a) => a.iter().find_map(find_comment_token),
        _ => None,
    }
}
fn find_token(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => m
            .get("continuationCommand")
            .and_then(|x| x["token"].as_str())
            .map(str::to_owned)
            .or_else(|| m.values().find_map(find_token)),
        Value::Array(a) => a.iter().find_map(find_token),
        _ => None,
    }
}
fn collect_comments(v: &Value, out: &mut Vec<Comment>) {
    match v {
        Value::Object(m) => {
            if let Some(c) = m.get("commentEntityPayload") {
                let p = &c["properties"];
                let toolbar = &c["toolbar"];
                let likes = [
                    &toolbar["likeCountNotliked"],
                    &toolbar["likeCountLiked"],
                    &toolbar["likeCount"],
                ]
                .iter()
                .map(|value| string(value))
                .find(|value| !value.is_empty())
                .unwrap_or_default();
                out.push(Comment {
                    id: string(&p["commentId"]),
                    author: string(&c["author"]["displayName"]),
                    text: string(&p["content"]["content"]),
                    published: string(&p["publishedTime"]),
                    likes,
                });
            }
            if let Some(c) = m.get("commentRenderer") {
                out.push(Comment {
                    id: string(&c["commentId"]),
                    author: text(&c["authorText"]),
                    text: text(&c["contentText"]),
                    published: text(&c["publishedTimeText"]),
                    likes: text(&c["voteCount"]),
                });
            }
            for x in m.values() {
                collect_comments(x, out)
            }
        }
        Value::Array(a) => {
            for x in a {
                collect_comments(x, out)
            }
        }
        _ => {}
    }
}
fn find_next_page(v: &Value) -> Option<String> {
    match v {
        Value::Object(map) => {
            if let Some(item) = map.get("continuationItemRenderer") {
                return find_token(item);
            }
            map.values().find_map(find_next_page)
        }
        Value::Array(items) => items.iter().rev().find_map(find_next_page),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_related_and_comments() {
        let v = serde_json::json!({"compactVideoRenderer":{"videoId":"abcdefghijk","title":{"simpleText":"Teste"}},"commentRenderer":{"commentId":"c1","contentText":{"simpleText":"bom"}}});
        let mut r = vec![];
        collect_related(&v, &mut r);
        assert_eq!(r[0].title, "Teste");
        let mut c = vec![];
        collect_comments(&v, &mut c);
        assert_eq!(c[0].text, "bom");
    }

    #[test]
    fn extrai_data_de_publicacao_do_player() {
        let player = serde_json::json!({
            "microformat": {"playerMicroformatRenderer": {
                "publishDate": "2024-01-31T23:30:00-08:00",
                "uploadDate": "2024-02-01T00:00:00-08:00"
            }}
        });
        assert_eq!(
            published_from_player(&player).as_deref(),
            Some("2024-01-31T23:30:00-08:00")
        );
        let upload_only = serde_json::json!({
            "microformat": {"playerMicroformatRenderer": {
                "uploadDate": "2024-02-01"
            }}
        });
        assert_eq!(
            published_from_player(&upload_only).as_deref(),
            Some("2024-02-01")
        );
        assert!(published_from_player(&serde_json::json!({})).is_none());
    }

    #[test]
    fn comentario_moderno_extrai_likes() {
        let v = serde_json::json!({
            "commentEntityPayload": {
                "properties": {"commentId": "c1", "content": {"content": "olá"}, "publishedTime": "há 1 dia"},
                "author": {"displayName": "Ana"},
                "toolbar": {"likeCountNotliked": "42", "likeCountLiked": "43"}
            }
        });
        let mut c = vec![];
        collect_comments(&v, &mut c);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].likes, "42");
        assert_eq!(c[0].author, "Ana");
        assert_eq!(c[0].published, "há 1 dia");
        assert_eq!(c[0].text, "olá");
    }

    #[test]
    fn comentario_moderno_usa_like_curtido_como_fallback() {
        let v = serde_json::json!({
            "commentEntityPayload": {
                "properties": {"commentId": "c1"},
                "toolbar": {"likeCountLiked": "7"}
            }
        });
        let mut c = vec![];
        collect_comments(&v, &mut c);
        assert_eq!(c[0].likes, "7");
    }

    #[test]
    fn comentario_classico_extrai_votos() {
        let v = serde_json::json!({
            "commentRenderer": {
                "commentId": "c1",
                "authorText": {"simpleText": "Bia"},
                "contentText": {"runs": [{"text": "ótimo"}]},
                "publishedTimeText": {"simpleText": "há 2 horas"},
                "voteCount": {"simpleText": "10"}
            }
        });
        let mut c = vec![];
        collect_comments(&v, &mut c);
        assert_eq!(c[0].author, "Bia");
        assert_eq!(c[0].text, "ótimo");
        assert_eq!(c[0].likes, "10");
    }

    #[test]
    fn comentario_moderno_sem_toolbar_fica_com_likes_vazio() {
        let v = serde_json::json!({
            "commentEntityPayload": {"properties": {"commentId": "c1", "content": {"content": "x"}}}
        });
        let mut c = vec![];
        collect_comments(&v, &mut c);
        assert_eq!(c[0].likes, "");
    }

    #[test]
    fn relacionados_lockup_extrai_campos() {
        let v = serde_json::json!({
            "lockupViewModel": {
                "contentId": "abcdefghijk",
                "metadata": {
                    "lockupMetadataViewModel": {
                        "title": {"content": "Título lockup"},
                        "metadata": {
                            "contentMetadataViewModel": {
                                "metadataRows": [{"metadataParts": [{"text": {"content": "Canal X"}}]}]
                            }
                        }
                    }
                },
                "contentImage": {
                    "thumbnailViewModel": {
                        "overlays": [{"thumbnailBottomOverlayViewModel": {"badges": [{"thumbnailBadgeViewModel": {"text": "5:00"}}]}}]
                    }
                }
            }
        });
        let mut r = vec![];
        collect_related(&v, &mut r);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].id, "abcdefghijk");
        assert_eq!(r[0].title, "Título lockup");
        assert_eq!(r[0].channel, "Canal X");
        assert_eq!(r[0].duration, "5:00");
    }

    #[test]
    fn relacionados_ignoram_id_curto() {
        let v = serde_json::json!({"lockupViewModel": {"contentId": "curto"}});
        let mut r = vec![];
        collect_related(&v, &mut r);
        assert!(r.is_empty());
    }

    #[test]
    fn relacionados_video_renderer_combina_canal() {
        let v = serde_json::json!({
            "videoRenderer": {
                "videoId": "abcdefghijk",
                "title": {"simpleText": "Vídeo"},
                "ownerText": {"simpleText": "Canal"},
                "lengthText": {"simpleText": "3:21"}
            }
        });
        let mut r = vec![];
        collect_related(&v, &mut r);
        assert_eq!(r[0].channel, "Canal");
        assert_eq!(r[0].duration, "3:21");
    }

    #[test]
    fn token_de_comentarios_exige_secao_correta() {
        let v = serde_json::json!({
            "continuationItemRenderer": {"continuationCommand": {"token": "tok"}},
            "targetId": "comments-section"
        });
        assert_eq!(find_comment_token(&v), Some("tok".into()));
    }

    #[test]
    fn token_de_comentarios_ignora_outra_secao() {
        let v = serde_json::json!({
            "targetId": "outra-secao",
            "continuationItemRenderer": {"continuationCommand": {"token": "tok"}}
        });
        assert_eq!(find_comment_token(&v), None);
    }

    #[test]
    fn proxima_pagina_encontra_token() {
        let v = serde_json::json!({
            "a": [{"continuationItemRenderer": {"continuationCommand": {"token": "prox"}}}]
        });
        assert_eq!(find_next_page(&v), Some("prox".into()));
    }

    #[test]
    fn proxima_pagina_sem_token_retorna_none() {
        assert_eq!(find_next_page(&serde_json::json!({})), None);
    }

    #[test]
    fn capitulos_sao_extraidos_da_descricao() {
        let chapters = parse_chapters("0:00 Intro\n1:30 - Parte um\n3:05:10 Fim");
        assert_eq!(chapters.len(), 3);
        assert_eq!(chapters[0].start, 0.0);
        assert_eq!(chapters[1].title, "Parte um");
        assert_eq!(chapters[2].start, 11110.0);
    }

    #[test]
    fn capitulos_ignoram_linhas_sem_formato_ou_fora_de_ordem() {
        assert!(parse_chapters("0:00 sozinho").is_empty());
        let chapters = parse_chapters("0:00 A\n5:00 B\n2:00 C\nsem tempo");
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[1].title, "B");
    }
}
