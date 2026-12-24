//! Expansão de uma sessão seguindo vídeos relacionados.
//!
//! A expansão é limitada por sementes, profundidade e total de vídeos. Cada
//! vídeo novo guarda a origem (`relacionado a <título>`) para aparecer no
//! seletor. O reranker é aplicado depois, no chamador, para conter a deriva de
//! assunto.

use crate::{Client, Session, Video};
use anyhow::{bail, Result};
use std::collections::HashSet;

pub const MAX_DEPTH: u8 = 4;
const SEED_TITLE_MAX_CHARS: usize = 36;

#[derive(Debug, Clone)]
pub struct ExploreOptions {
    /// Vídeos semente por nível (os primeiros da sessão ou os primeiros novos).
    pub seeds: usize,
    /// Níveis de expansão (1 = relacionados das sementes).
    pub depth: u8,
    /// Máximo de vídeos na sessão após a expansão (0 = sem limite).
    pub limit: usize,
    /// Backend: `http` ou `brave`.
    pub backend: String,
}

impl ExploreOptions {
    pub fn validate(&self) -> Result<()> {
        if self.depth == 0 || self.depth > MAX_DEPTH {
            bail!("Profundidade deve estar entre 1 e {MAX_DEPTH}");
        }
        if self.seeds == 0 {
            bail!("Informe pelo menos uma semente (--seeds)");
        }
        if self.backend != "http" && self.backend != "brave" {
            bail!("Backend inválido: use http ou brave");
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct ExploreOutcome {
    pub added: Vec<Video>,
    pub calls: usize,
    pub errors: Vec<String>,
}

/// Fonte de vídeos relacionados; permite testar a expansão sem rede.
#[allow(async_fn_in_trait)]
pub trait RelatedSource {
    async fn related(&mut self, id: &str) -> Result<Vec<Video>>;
}

pub struct ClientSource<'a> {
    pub client: &'a Client,
    pub backend: &'a str,
}

impl RelatedSource for ClientSource<'_> {
    async fn related(&mut self, id: &str) -> Result<Vec<Video>> {
        if self.backend == "brave" {
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || crate::brave::related(&id)).await?
        } else {
            self.client.related(id).await
        }
    }
}

fn short_title(title: &str) -> String {
    let trimmed = title.trim();
    let mut out: String = trimmed.chars().take(SEED_TITLE_MAX_CHARS).collect();
    if trimmed.chars().count() > SEED_TITLE_MAX_CHARS {
        out.push('…');
    }
    out
}

pub fn origin_for(seed_title: &str) -> String {
    let label = short_title(seed_title);
    if label.is_empty() {
        "relacionado".to_string()
    } else {
        format!("relacionado a {label}")
    }
}

fn merge_related(
    session: &mut Session,
    seed_title: &str,
    related: Vec<Video>,
    limit: usize,
    visited: &mut HashSet<String>,
) -> Vec<Video> {
    let origin = origin_for(seed_title);
    let mut added = Vec::new();
    for mut video in related {
        if limit > 0 && session.videos.len() >= limit {
            break;
        }
        if crate::validate_video_id(&video.id).is_err() || !visited.insert(video.id.clone()) {
            continue;
        }
        video.origin = Some(origin.clone());
        session.videos.push(video.clone());
        added.push(video);
    }
    added
}

/// Expande a sessão em largura, usando os primeiros `seeds` vídeos de cada
/// nível como sementes. Falhas individuais viram avisos; se todas as chamadas
/// falharem, retorna erro.
pub async fn expand_with<S: RelatedSource>(
    session: &mut Session,
    options: &ExploreOptions,
    source: &mut S,
    mut on_event: impl FnMut(String),
) -> Result<ExploreOutcome> {
    options.validate()?;
    if session.videos.is_empty() {
        bail!("A sessão não tem vídeos para explorar");
    }
    if options.limit > 0 && session.videos.len() >= options.limit {
        on_event(format!(
            "· explore: a sessão já tem {} vídeos (limite {})",
            session.videos.len(),
            options.limit
        ));
        return Ok(ExploreOutcome::default());
    }
    let mut visited: HashSet<String> = session.videos.iter().map(|v| v.id.clone()).collect();
    let mut frontier: Vec<(String, String)> = session
        .videos
        .iter()
        .take(options.seeds)
        .map(|v| (v.id.clone(), v.title.clone()))
        .collect();
    let mut outcome = ExploreOutcome::default();
    for _level in 0..options.depth {
        if frontier.is_empty() {
            break;
        }
        if options.limit > 0 && session.videos.len() >= options.limit {
            break;
        }
        let mut next_frontier = Vec::new();
        for (seed_id, seed_title) in &frontier {
            if options.limit > 0 && session.videos.len() >= options.limit {
                break;
            }
            on_event(format!(
                "· relacionados de {} ({seed_id})",
                short_title(seed_title)
            ));
            outcome.calls += 1;
            match source.related(seed_id).await {
                Ok(related) => {
                    let added =
                        merge_related(session, seed_title, related, options.limit, &mut visited);
                    on_event(format!(
                        "/ relacionados de {seed_id}: {} novos (total {})",
                        added.len(),
                        session.videos.len()
                    ));
                    for video in &added {
                        if next_frontier.len() >= options.seeds {
                            break;
                        }
                        next_frontier.push((video.id.clone(), video.title.clone()));
                    }
                    outcome.added.extend(added);
                }
                Err(error) => {
                    let message = format!("relacionados de {seed_id}: {error:#}");
                    on_event(format!("! {message}"));
                    outcome.errors.push(message);
                }
            }
        }
        frontier = next_frontier;
    }
    if outcome.calls > 0 && outcome.added.is_empty() && outcome.errors.len() == outcome.calls {
        bail!("Não foi possível obter relacionados: {}", outcome.errors[0]);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashMap};
    use std::future::Future;

    fn video(id: &str, title: &str) -> Video {
        Video {
            id: id.to_string(),
            title: title.to_string(),
            channel: "Canal".into(),
            duration: "1:00".into(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            ..Video::default()
        }
    }

    fn session(videos: Vec<Video>) -> Session {
        Session {
            id: "s1".into(),
            query: "rust".into(),
            queries: vec!["rust".into()],
            videos,
            scores: BTreeMap::new(),
            score_reasons: BTreeMap::new(),
            model_scores: BTreeMap::new(),
            created_at: 0,
        }
    }

    fn options(seeds: usize, depth: u8, limit: usize) -> ExploreOptions {
        ExploreOptions {
            seeds,
            depth,
            limit,
            backend: "http".into(),
        }
    }

    #[derive(Default)]
    struct FakeSource {
        map: HashMap<String, Vec<Video>>,
        fail: HashSet<String>,
        calls: Vec<String>,
    }

    impl FakeSource {
        fn with(mut self, id: &str, related: Vec<Video>) -> Self {
            self.map.insert(id.to_string(), related);
            self
        }

        fn failing(mut self, id: &str) -> Self {
            self.fail.insert(id.to_string());
            self
        }
    }

    impl RelatedSource for FakeSource {
        async fn related(&mut self, id: &str) -> Result<Vec<Video>> {
            self.calls.push(id.to_string());
            if self.fail.contains(id) {
                bail!("falhou {id}");
            }
            Ok(self.map.get(id).cloned().unwrap_or_default())
        }
    }

    #[test]
    fn expansao_marca_origem_deduplica_e_ignora_id_invalido() {
        let mut data = session(vec![
            video("aaaaaaaaaaa", "Curso de Rust"),
            video("bbbbbbbbbbb", "Repetido"),
        ]);
        let mut source = FakeSource::default().with(
            "aaaaaaaaaaa",
            vec![
                video("bbbbbbbbbbb", "Repetido"),
                video("ccccccccccc", "Novo relevante"),
                video("ccccccccccc", "Novo relevante"),
                video("curto", "Id inválido"),
            ],
        );
        let mut events = Vec::new();
        let outcome = futures_lite_block_on(expand_with(
            &mut data,
            &options(1, 1, 0),
            &mut source,
            |line| events.push(line),
        ))
        .unwrap();
        assert_eq!(outcome.calls, 1);
        assert_eq!(outcome.added.len(), 1);
        assert_eq!(data.videos.len(), 3);
        assert_eq!(data.videos[2].id, "ccccccccccc");
        assert_eq!(
            data.videos[2].origin.as_deref(),
            Some("relacionado a Curso de Rust")
        );
        assert!(events.iter().any(|line| line.starts_with("· relacionados")));
    }

    #[test]
    fn expansao_respeita_limite_total() {
        let mut data = session(vec![video("aaaaaaaaaaa", "Semente")]);
        let mut source = FakeSource::default().with(
            "aaaaaaaaaaa",
            vec![
                video("bbbbbbbbbbb", "Um"),
                video("ccccccccccc", "Dois"),
                video("ddddddddddd", "Três"),
            ],
        );
        let outcome = futures_lite_block_on(expand_with(
            &mut data,
            &options(1, 1, 3),
            &mut source,
            |_| {},
        ))
        .unwrap();
        assert_eq!(outcome.added.len(), 2);
        assert_eq!(data.videos.len(), 3);
    }

    #[test]
    fn limite_ja_atingido_nao_consulta_fonte() {
        let mut data = session(vec![
            video("aaaaaaaaaaa", "Um"),
            video("bbbbbbbbbbb", "Dois"),
        ]);
        let mut source = FakeSource::default();
        let outcome = futures_lite_block_on(expand_with(
            &mut data,
            &options(2, 2, 2),
            &mut source,
            |_| {},
        ))
        .unwrap();
        assert_eq!(outcome.calls, 0);
        assert!(outcome.added.is_empty());
        assert!(source.calls.is_empty());
        assert_eq!(data.videos.len(), 2);
    }

    #[test]
    fn profundidade_dois_usa_os_novos_como_sementes() {
        let mut data = session(vec![video("aaaaaaaaaaa", "Raiz")]);
        let mut source = FakeSource::default()
            .with("aaaaaaaaaaa", vec![video("bbbbbbbbbbb", "Filho B")])
            .with("bbbbbbbbbbb", vec![video("ccccccccccc", "Neto C")]);
        let outcome = futures_lite_block_on(expand_with(
            &mut data,
            &options(1, 2, 0),
            &mut source,
            |_| {},
        ))
        .unwrap();
        assert_eq!(source.calls, vec!["aaaaaaaaaaa", "bbbbbbbbbbb"]);
        assert_eq!(outcome.added.len(), 2);
        assert_eq!(
            data.videos[2].origin.as_deref(),
            Some("relacionado a Filho B")
        );
    }

    #[test]
    fn falha_parcial_continua_e_falha_total_retorna_erro() {
        let mut data = session(vec![
            video("aaaaaaaaaaa", "Um"),
            video("bbbbbbbbbbb", "Dois"),
        ]);
        let mut source = FakeSource::default()
            .failing("aaaaaaaaaaa")
            .with("bbbbbbbbbbb", vec![video("ccccccccccc", "Novo")]);
        let outcome = futures_lite_block_on(expand_with(
            &mut data,
            &options(2, 1, 0),
            &mut source,
            |_| {},
        ))
        .unwrap();
        assert_eq!(outcome.added.len(), 1);
        assert_eq!(outcome.errors.len(), 1);
        assert_eq!(outcome.calls, 2);

        let mut data = session(vec![video("aaaaaaaaaaa", "Um")]);
        let mut source = FakeSource::default().failing("aaaaaaaaaaa");
        let error = futures_lite_block_on(expand_with(
            &mut data,
            &options(1, 1, 0),
            &mut source,
            |_| {},
        ))
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("Não foi possível obter relacionados"));
    }

    #[test]
    fn validacao_rejeita_opcoes_invalidas() {
        assert!(options(1, 0, 0).validate().is_err());
        assert!(options(1, 5, 0).validate().is_err());
        assert!(options(0, 1, 0).validate().is_err());
        let mut invalid = options(1, 1, 0);
        invalid.backend = "outro".into();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn origem_trunca_titulo_longo() {
        let title = "Um título muito comprido para caber no chip de origem do cartão";
        let origin = origin_for(title);
        assert!(origin.starts_with("relacionado a Um título"));
        assert!(origin.ends_with('…'));
        assert!(origin.chars().count() <= "relacionado a ".len() + SEED_TITLE_MAX_CHARS + 1);
        assert_eq!(origin_for("  "), "relacionado");
    }

    fn futures_lite_block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }
}
