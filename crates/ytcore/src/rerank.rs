//! Cliente para um llama-server local em modo reranking.
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::time::Duration;

use crate::Video;

pub fn find_server() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("YTKB_LLAMA_SERVER").map(std::path::PathBuf::from) {
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let path = dir.join(if cfg!(windows) {
                "llama-server.exe"
            } else {
                "llama-server"
            });
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("llama-server.exe")));
    if let Some(path) = exe_dir {
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let path = std::path::PathBuf::from(local).join("Microsoft/WinGet/Links/llama-server.exe");
        if path.is_file() {
            return Some(path);
        }
    }
    let root = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)?
        .join(".cache/lm-studio/extensions/backends");
    let mut dirs: Vec<_> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.reverse();
    dirs.into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("llama.cpp-win-x86_64-avx2-"))
        })
        .map(|p| p.join("llama-server.exe"))
        .find(|p| p.is_file())
}

/// Alternativa local simples quando o servidor não está disponível.
pub fn lexical_rank(query: &str, videos: &[Video]) -> Vec<RankedVideo> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut values: Vec<_> = videos
        .iter()
        .enumerate()
        .map(|(i, video)| {
            let doc = format!("{} {}", video.title, video.channel).to_lowercase();
            let score = if words.is_empty() {
                0.0
            } else {
                words.iter().filter(|w| doc.contains(**w)).count() as f64 / words.len() as f64
            };
            (i, score)
        })
        .collect();
    values.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    values
        .into_iter()
        .map(|(i, score)| RankedVideo {
            video: videos[i].clone(),
            score,
            reason: if score < 0.05 {
                Some("pouca relação".into())
            } else {
                None
            },
        })
        .collect()
}

/// Combina as consultas de uma sessão pela maior nota, usando a média como
/// desempate e mantendo notas baixas ou ausentes no fim da lista.
pub fn combine_queries(
    _query_names: &[String],
    per_query: &[Vec<(usize, f64)>],
    videos: &[Video],
) -> (
    Vec<RankedVideo>,
    Vec<std::collections::BTreeMap<String, f64>>,
    Vec<f64>,
) {
    let mut maxima: Vec<Option<f64>> = vec![None; videos.len()];
    let mut sums = vec![0.0f64; videos.len()];
    let mut counts = vec![0usize; videos.len()];
    let mut maps: Vec<std::collections::BTreeMap<String, f64>> = Vec::new();
    for scores in per_query {
        let mut map = std::collections::BTreeMap::new();
        for &(index, score) in scores {
            if index >= videos.len() {
                continue;
            }
            map.insert(videos[index].id.clone(), score);
            maxima[index] = Some(maxima[index].map_or(score, |m| m.max(score)));
            sums[index] += score;
            counts[index] += 1;
        }
        maps.push(map);
    }
    let mut rows: Vec<(usize, f64, f64, Option<String>, u8)> = videos
        .iter()
        .enumerate()
        .map(|(i, _video)| match maxima[i] {
            None => (i, 0.0, 0.0, Some("sem nota do modelo".to_string()), 2),
            Some(score) => {
                let average = sums[i] / counts[i].max(1) as f64;
                let (reason, group) = if score < 0.05 {
                    (Some("pouca relação".to_string()), 1)
                } else {
                    (None, 0)
                };
                (i, score, average, reason, group)
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        a.4.cmp(&b.4)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| videos[a.0].id.cmp(&videos[b.0].id))
    });
    let mut averages = vec![0.0; videos.len()];
    for &(i, _, average, _, _) in &rows {
        averages[i] = average;
    }
    let ranked = rows
        .into_iter()
        .map(|(i, score, _, reason, _)| RankedVideo {
            video: videos[i].clone(),
            score,
            reason,
        })
        .collect();
    (ranked, maps, averages)
}

/// Combina várias consultas usando apenas sinais textuais (sem modelo).
pub fn lexical_rank_queries(queries: &[String], videos: &[Video]) -> Vec<RankedVideo> {
    if queries.is_empty() {
        return lexical_rank("", videos);
    }
    let per_query: Vec<Vec<(usize, f64)>> = queries
        .iter()
        .map(|query| {
            let ranked = lexical_rank(query, videos);
            let index_by_id: std::collections::HashMap<&str, usize> = videos
                .iter()
                .enumerate()
                .map(|(i, v)| (v.id.as_str(), i))
                .collect();
            ranked
                .into_iter()
                .filter_map(|r| index_by_id.get(r.video.id.as_str()).map(|&i| (i, r.score)))
                .collect()
        })
        .collect();
    combine_queries(queries, &per_query, videos).0
}

/// Mantém o servidor apenas durante a operação e encerra-o ao sair.
pub struct LocalServer {
    child: std::process::Child,
    pub port: u16,
    #[cfg(windows)]
    _job: Job,
}
impl LocalServer {
    pub async fn start(executable: &std::path::Path, model: &std::path::Path) -> Result<Self> {
        if !model.is_file() {
            bail!("Modelo GGUF não encontrado em {}", model.display());
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let mut command = std::process::Command::new(executable);
        command
            .args(["--model"])
            .arg(model)
            .args([
                "--rerank",
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-c",
                "8192",
                "-b",
                "8192",
                "-ub",
                "8192",
                "-np",
                "1",
                "-ngl",
                "99",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        #[allow(unused_mut)]
        let mut child = command
            .spawn()
            .context("Não foi possível iniciar llama-server")?;
        #[cfg(windows)]
        let job = match Job::new(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let mut server = Self {
            child,
            port,
            #[cfg(windows)]
            _job: job,
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        for _ in 0..120 {
            if server.child.try_wait()?.is_some() {
                bail!("llama-server encerrou durante a inicialização");
            }
            if let Ok(response) = client
                .get(format!("http://127.0.0.1:{port}/health"))
                .send()
                .await
            {
                if response.status().is_success() {
                    return Ok(server);
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        bail!("Tempo esgotado ao iniciar llama-server")
    }
}

#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Job {
    fn new(child: &std::process::Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, child.as_raw_handle() as _) == 0
            {
                let err = std::io::Error::last_os_error();
                CloseHandle(handle);
                return Err(err.into());
            }
            Ok(Self(handle))
        }
    }
}
#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

const MODEL_URL: &str = "https://huggingface.co/ggml-org/Qwen3-Reranker-0.6B-Q8_0-GGUF/resolve/main/qwen3-reranker-0.6b-q8_0.gguf";
const MODEL_HASH: &str = "22c9979ce4fbcdc5acdc310c6641c32797eff1aa980b8f7a2db8a8ea23429a48";

fn valid_model(path: &std::path::Path) -> Result<bool> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(crate::hex_digest(&hash.finalize()) == MODEL_HASH)
}

/// Obtém o modelo oficial em arquivo temporário e só o instala após verificar SHA-256.
pub async fn ensure_model(directory: &std::path::Path) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join("qwen3-reranker-0.6b-q8_0.gguf");
    if valid_model(&path)? {
        return Ok(path);
    }
    let mut response = reqwest::Client::new()
        .get(MODEL_URL)
        .send()
        .await?
        .error_for_status()?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    while let Some(chunk) = response.chunk().await? {
        temp.write_all(&chunk)?;
    }
    temp.flush()?;
    if !valid_model(temp.path())? {
        bail!("O modelo baixado falhou na verificação SHA-256");
    }
    temp.persist(&path)?;
    Ok(path)
}
impl Drop for LocalServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedVideo {
    pub video: Video,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    results: Vec<Score>,
}
#[derive(Deserialize)]
struct Score {
    index: usize,
    relevance_score: f64,
}

pub fn build_document(video: &Video) -> String {
    let mut document = format!(
        "{}\nCanal: {}\nDuração: {}",
        video.title, video.channel, video.duration
    );
    if let Some(description) = video.description.as_deref() {
        let excerpt: String = description.trim().chars().take(600).collect();
        if !excerpt.is_empty() {
            document.push('\n');
            document.push_str(&excerpt);
        }
    }
    document
}

async fn fetch_scores(port: u16, query: &str, videos: &[Video]) -> Result<Vec<(usize, f64)>> {
    if query.trim().is_empty() {
        bail!("A consulta de classificação está vazia");
    }
    let documents: Vec<String> = videos.iter().map(build_document).collect();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()?;
    let response: Response = client
        .post(format!("http://127.0.0.1:{port}/v1/rerank"))
        .json(&serde_json::json!({"query": query, "documents": documents, "top_n": videos.len()}))
        .send()
        .await
        .context("Não foi possível acessar o llama-server local")?
        .error_for_status()
        .context("O llama-server recusou a classificação")?
        .json()
        .await
        .context("Resposta inválida do llama-server")?;
    validate_scores(videos, response)
}

fn validate_scores(videos: &[Video], response: Response) -> Result<Vec<(usize, f64)>> {
    let mut seen = vec![false; videos.len()];
    let mut ranked = Vec::with_capacity(videos.len());
    for item in response.results {
        if item.index >= videos.len() || seen[item.index] || !item.relevance_score.is_finite() {
            bail!("Índices ou notas inválidos na resposta do classificador");
        }
        seen[item.index] = true;
        ranked.push((item.index, item.relevance_score));
    }
    if ranked.len() != videos.len() {
        bail!("O classificador não retornou todos os vídeos");
    }
    Ok(ranked)
}

/// Consulta somente um servidor local para evitar enviar pesquisas a terceiros.
pub async fn rerank(port: u16, query: &str, videos: &[Video]) -> Result<Vec<RankedVideo>> {
    if videos.is_empty() {
        return Ok(Vec::new());
    }
    let scores = fetch_scores(port, query, videos).await?;
    Ok(combine_queries(&[query.to_string()], &[scores], videos).0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RerankResult {
    pub ranked: Vec<RankedVideo>,
    pub scores: std::collections::BTreeMap<String, f64>,
    pub score_reasons: std::collections::BTreeMap<String, String>,
    pub model_scores: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f64>>,
}

/// Executa o classificador para todas as consultas da sessão e mantém o cache
/// de notas por (consulta, vídeo).
pub async fn rerank_queries(
    port: u16,
    queries: &[String],
    videos: &[Video],
) -> Result<RerankResult> {
    if videos.is_empty() {
        return Ok(empty_result());
    }
    let unique = unique_queries(queries);
    if unique.is_empty() {
        bail!("A consulta de classificação está vazia");
    }
    let mut per_query = Vec::new();
    for query in &unique {
        per_query.push(fetch_scores(port, query, videos).await?);
    }
    Ok(assemble_result(&unique, &per_query, videos))
}

fn empty_result() -> RerankResult {
    RerankResult {
        ranked: Vec::new(),
        scores: Default::default(),
        score_reasons: Default::default(),
        model_scores: Default::default(),
    }
}

fn unique_queries(queries: &[String]) -> Vec<String> {
    let mut unique = Vec::new();
    for query in queries {
        if !query.trim().is_empty() && !unique.contains(query) {
            unique.push(query.clone());
        }
    }
    unique
}

fn assemble_result(
    unique: &[String],
    per_query: &[Vec<(usize, f64)>],
    videos: &[Video],
) -> RerankResult {
    let (ranked, maps, _) = combine_queries(unique, per_query, videos);
    let mut model_scores = std::collections::BTreeMap::new();
    for (query, map) in unique.iter().zip(maps) {
        model_scores.insert(query.clone(), map);
    }
    let mut scores = std::collections::BTreeMap::new();
    let mut score_reasons = std::collections::BTreeMap::new();
    for item in &ranked {
        scores.insert(item.video.id.clone(), item.score);
        if let Some(reason) = &item.reason {
            score_reasons.insert(item.video.id.clone(), reason.clone());
        }
    }
    RerankResult {
        ranked,
        scores,
        score_reasons,
        model_scores,
    }
}

/// Procura o Claude CLI no PATH (ou em `YTKB_CLAUDE_PATH`).
pub fn find_claude_cli() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("YTKB_CLAUDE_PATH") {
        let path = std::path::PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    };
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn claude_invocation() -> Result<(std::ffi::OsString, Vec<std::ffi::OsString>)> {
    let path = find_claude_cli().ok_or_else(|| anyhow!("Claude CLI não encontrado no PATH"))?;
    let is_script = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
    if is_script {
        Ok((
            std::ffi::OsString::from("cmd"),
            vec![
                std::ffi::OsString::from("/C"),
                path.into_os_string(),
                std::ffi::OsString::from("-p"),
            ],
        ))
    } else {
        Ok((path.into_os_string(), vec![std::ffi::OsString::from("-p")]))
    }
}

/// Monta o prompt do classificador headless com as mesmas informações do
/// documento do reranker local.
pub fn build_llm_prompt(queries: &[String], videos: &[Video]) -> String {
    let mut prompt = String::from(
        "Você classifica vídeos do YouTube por relevância para consultas de pesquisa.\n\
         Para cada consulta, dê uma nota de 0 a 1 para cada vídeo (1 = responde diretamente à consulta; 0 = nada a ver).\n\
         Responda SOMENTE com um objeto JSON válido, sem texto extra e sem cercas de código, no formato:\n\
         {\"<consulta>\": {\"<id do vídeo>\": <nota>, ...}, ...}\n\nConsultas: ",
    );
    prompt.push_str(&serde_json::to_string(queries).unwrap_or_default());
    prompt.push_str("\n\nVídeos:\n");
    for video in videos {
        prompt.push_str(&format!("id: {}\n{}\n\n", video.id, build_document(video)));
    }
    prompt
}

fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

/// Valida o JSON devolvido pelo classificador headless: todas as consultas e
/// todos os vídeos precisam ter nota entre 0 e 1.
pub fn parse_llm_scores(
    queries: &[String],
    videos: &[Video],
    text: &str,
) -> Result<Vec<Vec<(usize, f64)>>> {
    let json = extract_json_object(text).ok_or_else(|| anyhow!("Claude não retornou JSON"))?;
    let value: serde_json::Value =
        serde_json::from_str(json).context("JSON inválido na classificação do Claude")?;
    let mut per_query = Vec::with_capacity(queries.len());
    for query in queries {
        let map = value
            .get(query)
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| anyhow!("Claude não retornou notas para a consulta: {query}"))?;
        let mut scores = Vec::with_capacity(videos.len());
        for (index, video) in videos.iter().enumerate() {
            let score = map
                .get(&video.id)
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| anyhow!("Claude não retornou nota para o vídeo {}", video.id))?;
            if !score.is_finite() || !(0.0..=1.0).contains(&score) {
                bail!("Nota inválida do Claude para o vídeo {}: {score}", video.id);
            }
            scores.push((index, score));
        }
        per_query.push(scores);
    }
    Ok(per_query)
}

async fn run_claude(prompt: &str) -> Result<String> {
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;
    let (program, args) = claude_invocation()?;
    let mut command = Command::new(&program);
    command
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .spawn()
        .context("Não foi possível iniciar o Claude CLI")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(prompt.as_bytes())
            .await
            .context("Não foi possível enviar o prompt ao Claude")?;
        drop(stdin);
    }
    let timeout_secs = std::env::var("YTKB_LLM_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(180);
    let output = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output())
        .await
        .map_err(|_| anyhow!("Claude excedeu {timeout_secs} s na classificação"))?
        .context("Falha ao aguardar o Claude CLI")?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if stderr.is_empty() { stdout } else { stderr };
        bail!("Claude CLI encerrou com {}: {message}", output.status);
    }
    if stdout.is_empty() {
        bail!("Claude CLI não retornou resposta");
    }
    Ok(stdout)
}

/// Classifica com o Claude CLI headless (`claude -p`), usado quando o
/// `llama-server` local não está disponível.
pub async fn llm_rank_queries(queries: &[String], videos: &[Video]) -> Result<RerankResult> {
    if videos.is_empty() {
        return Ok(empty_result());
    }
    let unique = unique_queries(queries);
    if unique.is_empty() {
        bail!("A consulta de classificação está vazia");
    }
    let prompt = build_llm_prompt(&unique, videos);
    let text = run_claude(&prompt).await?;
    let per_query = parse_llm_scores(&unique, videos, &text)?;
    Ok(assemble_result(&unique, &per_query, videos))
}

#[cfg(test)]
fn assemble(videos: &[Video], response: Response) -> Result<Vec<RankedVideo>> {
    let mut ranked = validate_scores(videos, response)?;
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(ranked
        .into_iter()
        .map(|(i, score)| RankedVideo {
            video: videos[i].clone(),
            score,
            reason: None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn modelo_inexistente_ou_corrompido_e_rejeitado() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        assert!(!valid_model(&path).unwrap());
        std::fs::write(&path, b"arquivo incompleto").unwrap();
        assert!(!valid_model(&path).unwrap());
    }

    #[test]
    fn documento_inclui_titulo_canal_e_duracao() {
        let video = Video {
            title: "Rust".into(),
            channel: "Canal".into(),
            duration: "12:34".into(),
            ..Default::default()
        };
        let doc = build_document(&video);
        assert!(doc.starts_with("Rust\nCanal: Canal\nDuração: 12:34"));
    }

    #[test]
    fn documento_trunca_descricao_em_600_caracteres() {
        let video = Video {
            title: "T".into(),
            description: Some("x".repeat(900)),
            ..Default::default()
        };
        let doc = build_document(&video);
        let excerpt = doc.split('\n').nth(3).unwrap();
        assert_eq!(excerpt.chars().count(), 600);
    }

    #[test]
    fn documento_omite_descricao_vazia() {
        let video = Video {
            title: "T".into(),
            description: Some("   ".into()),
            ..Default::default()
        };
        assert_eq!(build_document(&video), "T\nCanal: \nDuração: ");
    }

    #[test]
    fn combina_consultas_pela_maior_nota_e_desempata_pela_media() {
        let videos = vec![
            Video {
                id: "a".into(),
                ..Default::default()
            },
            Video {
                id: "b".into(),
                ..Default::default()
            },
        ];
        let q1 = vec![(0, 0.4), (1, 0.6)];
        let q2 = vec![(0, 0.5), (1, 0.55)];
        let (ranked, maps, _) = combine_queries(&["q1".into(), "q2".into()], &[q1, q2], &videos);
        assert_eq!(ranked[0].video.id, "b");
        assert_eq!(ranked[1].video.id, "a");
        assert_eq!(maps[0]["a"], 0.4);
        assert_eq!(maps[1]["b"], 0.55);
    }

    #[test]
    fn desempate_final_usa_id() {
        let videos = vec![
            Video {
                id: "z".into(),
                ..Default::default()
            },
            Video {
                id: "a".into(),
                ..Default::default()
            },
        ];
        let (ranked, _, _) = combine_queries(&["q".into()], &[vec![(0, 0.5), (1, 0.5)]], &videos);
        assert_eq!(ranked[0].video.id, "a");
    }

    #[test]
    fn nota_baixa_vai_para_o_fim_com_motivo() {
        let videos = vec![
            Video {
                id: "a".into(),
                ..Default::default()
            },
            Video {
                id: "b".into(),
                ..Default::default()
            },
        ];
        let (ranked, _, _) = combine_queries(&["q".into()], &[vec![(0, 0.01), (1, 0.5)]], &videos);
        assert_eq!(ranked[0].video.id, "b");
        assert_eq!(ranked[1].video.id, "a");
        assert_eq!(ranked[1].reason.as_deref(), Some("pouca relação"));
        assert!(ranked[0].reason.is_none());
    }

    #[test]
    fn video_sem_nota_recebe_motivo_proprio() {
        let videos = vec![Video {
            id: "a".into(),
            ..Default::default()
        }];
        let (ranked, _, _) = combine_queries(&["q".into()], &[vec![]], &videos);
        assert_eq!(ranked[0].reason.as_deref(), Some("sem nota do modelo"));
    }

    #[test]
    fn lexical_por_varias_consultas() {
        let videos = vec![
            Video {
                id: "a".into(),
                title: "Marte".into(),
                ..Default::default()
            },
            Video {
                id: "b".into(),
                title: "Pão".into(),
                ..Default::default()
            },
        ];
        let ranked = lexical_rank_queries(&["planeta marte".into(), "pão".into()], &videos);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].score, 1.0);
    }

    #[test]
    fn lexical_marca_nota_baixa() {
        let videos = vec![Video {
            id: "a".into(),
            title: "nada".into(),
            ..Default::default()
        }];
        let ranked = lexical_rank("planeta", &videos);
        assert_eq!(ranked[0].reason.as_deref(), Some("pouca relação"));
    }

    #[test]
    fn lexical_com_lista_vazia_de_consultas() {
        let videos = vec![Video {
            id: "a".into(),
            title: "x".into(),
            ..Default::default()
        }];
        assert_eq!(lexical_rank_queries(&[], &videos).len(), 1);
    }

    #[test]
    fn valida_nota_nao_finita() {
        let videos = vec![Video::default()];
        assert!(validate_scores(
            &videos,
            Response {
                results: vec![Score {
                    index: 0,
                    relevance_score: f64::NAN
                }]
            }
        )
        .is_err());
    }

    #[test]
    fn valida_indice_fora_da_lista() {
        let videos = vec![Video::default()];
        assert!(validate_scores(
            &videos,
            Response {
                results: vec![Score {
                    index: 1,
                    relevance_score: 0.2
                }]
            }
        )
        .is_err());
    }

    #[test]
    fn ranking_lexical_usa_titulo_e_canal() {
        let videos = vec![
            Video {
                title: "Pães caseiros".into(),
                ..Default::default()
            },
            Video {
                title: "Astronomia".into(),
                channel: "Planeta Marte".into(),
                ..Default::default()
            },
        ];
        let ranked = lexical_rank("planeta marte", &videos);
        assert_eq!(ranked[0].video.title, "Astronomia");
        assert_eq!(ranked[0].score, 1.0);
    }
    #[test]
    #[ignore = "baixa modelo de 640 MB e exige YTKB_TEST_LLAMA_SERVER"]
    fn servidor_real() {
        let executable =
            std::env::var_os("YTKB_TEST_LLAMA_SERVER").expect("YTKB_TEST_LLAMA_SERVER");
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let model = ensure_model(dir.path()).await.unwrap();
            let server = LocalServer::start(std::path::Path::new(&executable), &model)
                .await
                .unwrap();
            let videos = vec![
                Video {
                    title: "Mars is the red planet".into(),
                    ..Default::default()
                },
                Video {
                    title: "Learn to bake bread".into(),
                    ..Default::default()
                },
            ];
            let scores = rerank(server.port, "Which planet is red?", &videos)
                .await
                .unwrap();
            assert_eq!(scores[0].video.title, "Mars is the red planet");
        });
    }
    #[test]
    fn ordena_e_preserva_desempate() {
        let videos = vec![
            Video {
                id: "a".into(),
                ..Default::default()
            },
            Video {
                id: "b".into(),
                ..Default::default()
            },
            Video {
                id: "c".into(),
                ..Default::default()
            },
        ];
        let result = assemble(
            &videos,
            Response {
                results: vec![
                    Score {
                        index: 2,
                        relevance_score: 0.8,
                    },
                    Score {
                        index: 1,
                        relevance_score: 0.8,
                    },
                    Score {
                        index: 0,
                        relevance_score: 0.1,
                    },
                ],
            },
        )
        .unwrap();
        assert_eq!(
            result
                .iter()
                .map(|v| v.video.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
    }
    #[test]
    fn rejeita_indices_repetidos_e_resposta_incompleta() {
        let videos = vec![Video::default(), Video::default()];
        assert!(assemble(
            &videos,
            Response {
                results: vec![Score {
                    index: 0,
                    relevance_score: 0.5
                }]
            }
        )
        .is_err());
        assert!(assemble(
            &videos,
            Response {
                results: vec![
                    Score {
                        index: 0,
                        relevance_score: 0.5
                    },
                    Score {
                        index: 0,
                        relevance_score: 0.6
                    }
                ]
            }
        )
        .is_err());
    }

    fn llm_videos() -> Vec<Video> {
        vec![
            Video {
                id: "abc".into(),
                title: "Aula de Rust".into(),
                channel: "Canal".into(),
                duration: "10:00".into(),
                description: Some("Descrição".into()),
                ..Default::default()
            },
            Video {
                id: "def".into(),
                title: "Outro".into(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn prompt_headless_inclui_consultas_e_documentos() {
        let prompt = build_llm_prompt(&["rust".into(), "memória".into()], &llm_videos());
        assert!(prompt.contains("[\"rust\",\"memória\"]"));
        assert!(prompt.contains("id: abc"));
        assert!(prompt.contains("Canal: Canal"));
        assert!(prompt.contains("Duração: 10:00"));
        assert!(prompt.contains("id: def"));
        assert!(prompt.contains("Aula de Rust"));
    }

    #[test]
    fn parser_headless_aceita_json_com_texto_ao_redor() {
        let text = "Aqui está:\n```json\n{\"rust\": {\"abc\": 0.9, \"def\": 0.2}, \"memória\": {\"abc\": 0.4, \"def\": 0.1}}\n```\nfim";
        let queries = vec!["rust".to_string(), "memória".to_string()];
        let per_query = parse_llm_scores(&queries, &llm_videos(), text).unwrap();
        assert_eq!(per_query.len(), 2);
        assert_eq!(per_query[0], vec![(0, 0.9), (1, 0.2)]);
        assert_eq!(per_query[1], vec![(0, 0.4), (1, 0.1)]);
        let result = assemble_result(&queries, &per_query, &llm_videos());
        assert_eq!(result.ranked[0].video.id, "abc");
        assert_eq!(result.scores["abc"], 0.9);
        assert_eq!(result.model_scores["memória"]["def"], 0.1);
    }

    #[test]
    fn parser_headless_rejeita_respostas_incompletas_ou_invalidas() {
        let queries = vec!["rust".to_string()];
        let videos = llm_videos();
        for text in [
            "sem json",
            "{\"rust\": {\"abc\": 0.9}}",
            "{\"rust\": {\"abc\": 0.9, \"def\": 1.5}}",
            "{\"outra\": {\"abc\": 0.9, \"def\": 0.2}}",
            "{\"rust\": {\"abc\": \"alta\", \"def\": 0.2}}",
        ] {
            assert!(
                parse_llm_scores(&queries, &videos, text).is_err(),
                "texto: {text}"
            );
        }
    }
}
