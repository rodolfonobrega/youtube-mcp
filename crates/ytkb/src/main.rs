mod mcp;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use ytcore::{Client, Session, Store};

#[derive(Parser)]
#[command(version, about = "Pesquise e explore vídeos do YouTube")]
struct Cli {
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Pesquisa vídeos e salva uma sessão.
    Search {
        /// Termo de pesquisa principal.
        query: String,
        /// Backend da pesquisa: http (padrão) ou brave.
        #[arg(long, default_value = "http", value_parser = ["http", "brave"])]
        backend: String,
        /// Consulta adicional em inglês (pode repetir).
        #[arg(long = "q-en")]
        q_en: Vec<String>,
        /// Consulta adicional em português (pode repetir).
        #[arg(long = "q-pt")]
        q_pt: Vec<String>,
        /// Consulta adicional em chinês (pode repetir).
        #[arg(long = "q-zh")]
        q_zh: Vec<String>,
        /// Consulta adicional em francês (pode repetir).
        #[arg(long = "q-fr")]
        q_fr: Vec<String>,
        /// Limite de idade: dia, semana, mes ou ano.
        #[arg(long)]
        max_age: Option<String>,
        /// Data inicial inclusiva da publicação (AAAA-MM-DD); alias --after.
        #[arg(long, visible_alias = "after", value_name = "DATA")]
        from: Option<String>,
        /// Data final inclusiva da publicação (AAAA-MM-DD); alias --before.
        #[arg(long, visible_alias = "before", value_name = "DATA")]
        to: Option<String>,
    },
    /// Mostra detalhes de um vídeo.
    Video { id: String },
    /// Obtém a transcrição, opcionalmente entre dois tempos.
    Transcript {
        id: String,
        /// Tempo inicial (mm:ss ou h:mm:ss).
        #[arg(long)]
        from: Option<String>,
        /// Tempo final (mm:ss ou h:mm:ss).
        #[arg(long)]
        to: Option<String>,
    },
    /// Agrupa links citados em descrições e transcrições de uma sessão.
    Links {
        /// Sessão de origem.
        #[arg(long)]
        session: String,
        /// Número mínimo de vídeos distintos que citam o link.
        #[arg(long, default_value_t = 1)]
        min: usize,
        /// Limita a quantidade de links (0 = todos).
        #[arg(long, default_value_t = 0)]
        top: usize,
    },
    /// Salva um quadro do storyboard em PNG.
    Frame {
        id: String,
        /// Tempo no formato mm:ss ou h:mm:ss.
        time: String,
        /// Captura um quadro nítido pelo Brave isolado.
        #[arg(long)]
        sharp: bool,
        /// Arquivo PNG de saída.
        #[arg(short, long)]
        output: Option<std::path::PathBuf>,
    },
    /// Salva quadros do storyboard em intervalos regulares.
    Frames {
        id: String,
        /// Tempo inicial (mm:ss ou h:mm:ss).
        #[arg(long)]
        from: String,
        /// Tempo final (mm:ss ou h:mm:ss).
        #[arg(long)]
        to: String,
        /// Intervalo em segundos.
        #[arg(long, default_value_t = 60)]
        interval: u64,
        /// Pasta de saída.
        #[arg(short, long, default_value = ".")]
        output: std::path::PathBuf,
    },
    /// Lista vídeos recomendados para um vídeo.
    Related {
        id: String,
        /// Backend: http (padrão) ou brave.
        #[arg(long, default_value = "http", value_parser = ["http", "brave"])]
        backend: String,
    },
    /// Obtém comentários de um vídeo.
    Comments {
        id: String,
        /// Token de continuação da página anterior.
        #[arg(long)]
        continuation: Option<String>,
    },
    /// Mostra uma sessão salva.
    Session {
        id: String,
        /// Imprime apenas os identificadores dos vídeos, um por linha.
        #[arg(long)]
        ids: bool,
    },
    /// Procura um termo na transcrição de um vídeo.
    Grep { id: String, term: String },
    /// Abre o YTPicker para o usuário escolher vídeos.
    Pick {
        /// Sessão; se omitida, usa a mais recente.
        #[arg(value_name = "SESSION")]
        session_pos: Option<String>,
        /// Sessão; alternativa ao argumento posicional.
        #[arg(
            long = "session",
            value_name = "SESSION",
            conflicts_with = "session_pos"
        )]
        session_flag: Option<String>,
        /// Mensagem exibida no topo do seletor.
        #[arg(long, default_value = "Escolha os vídeos")]
        message: String,
        /// Minutos de espera pela seleção.
        #[arg(long, default_value_t = 9)]
        wait: u64,
    },
    /// Classifica uma sessão com um servidor llama.cpp local.
    Rerank {
        /// Sessão a classificar.
        #[arg(
            long = "session",
            value_name = "SESSION",
            required_unless_present = "session_pos"
        )]
        session_flag: Option<String>,
        #[arg(hide = true, value_name = "SESSION", conflicts_with = "session_flag")]
        session_pos: Option<String>,
        /// Caminho do llama-server.exe.
        #[arg(long)]
        server: Option<std::path::PathBuf>,
        /// Caminho do modelo GGUF.
        #[arg(long)]
        model: Option<std::path::PathBuf>,
    },
    /// Expande a sessão seguindo vídeos relacionados e reordena por relevância.
    Explore {
        /// Sessão a expandir.
        #[arg(
            long = "session",
            value_name = "SESSION",
            required_unless_present = "session_pos"
        )]
        session_flag: Option<String>,
        #[arg(hide = true, value_name = "SESSION", conflicts_with = "session_flag")]
        session_pos: Option<String>,
        /// Vídeos semente por nível (os primeiros da sessão).
        #[arg(long, default_value_t = 5)]
        seeds: usize,
        /// Níveis de expansão (1 = relacionados das sementes).
        #[arg(long, default_value_t = 1)]
        depth: u8,
        /// Máximo de vídeos na sessão após a expansão (0 = sem limite).
        #[arg(long, default_value_t = 60)]
        limit: usize,
        /// Backend dos relacionados: http (padrão) ou brave.
        #[arg(long, default_value = "http", value_parser = ["http", "brave"])]
        backend: String,
        /// Não reordena pelo modelo; mantém a ordem de descoberta.
        #[arg(long)]
        no_rerank: bool,
    },
    /// Mede a latência de pesquisas (use com cautela para proteger o IP).
    Bench {
        /// Número de medições (-n N).
        #[arg(short = 'n', long = "count", default_value_t = 3)]
        count: u32,
        /// Para no primeiro bloqueio HTTP 429.
        #[arg(long)]
        ramp: bool,
    },
    /// Remove uma sessão e seus arquivos de seleção.
    Clean { session: String },
    /// Testa pesquisa, detalhes, relacionados, comentários e transcrição.
    Doctor,
    /// Verifica se há nova versão disponível no GitHub Releases.
    Update {
        /// Ignora o cache de 24h e consulta o GitHub imediatamente.
        #[arg(long)]
        check: bool,
    },
    /// Inicia o servidor MCP stdio (JSON-RPC 2.0).
    Mcp,
}

fn print_result<T: Serialize>(value: &T, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        let value = serde_json::to_value(value)?;
        println!("{}", markdown(&value));
    }
    Ok(())
}

fn markdown(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Array(items) => {
            items.iter().map(markdown).collect::<Vec<_>>().join("\n")
        }
        serde_json::Value::Object(map) => {
            if let (Some(start), Some(text)) = (map.get("start"), map.get("text")) {
                let seconds = start.as_f64().unwrap_or_default() as u64;
                return format!(
                    "- [{:02}:{:02}] {}",
                    seconds / 60,
                    seconds % 60,
                    text.as_str().unwrap_or_default()
                );
            }
            if let Some(title) = map.get("title").and_then(|v| v.as_str()) {
                return format!(
                    "- [{}]({}) — {} ({})",
                    title,
                    map.get("url").and_then(|v| v.as_str()).unwrap_or_default(),
                    map.get("channel")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default(),
                    map.get("duration")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                );
            }
            if let Some(video) = map.get("video") {
                if let Some(title) = video.get("title").and_then(|v| v.as_str()) {
                    let mut line = format!(
                        "- [{}]({}) — {} ({})",
                        title,
                        video
                            .get("url")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                        video
                            .get("channel")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                        video
                            .get("duration")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                    );
                    if let Some(score) = map.get("score").and_then(|v| v.as_f64()) {
                        line.push_str(&format!(" · nota {score:.2}"));
                    }
                    if let Some(reason) = map.get("reason").and_then(|v| v.as_str()) {
                        line.push_str(&format!(" · {reason}"));
                    }
                    if let Some(origin) = video.get("origin").and_then(|v| v.as_str()) {
                        line.push_str(&format!(" · {origin}"));
                    }
                    return line;
                }
            }
            if map.contains_key("query") {
                if let Some(videos) = map.get("videos") {
                    return format!(
                        "Sessão: {}\nConsulta: {}\n\n{}",
                        map.get("id").and_then(|v| v.as_str()).unwrap_or_default(),
                        map.get("query")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                        markdown(videos)
                    );
                }
            }
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        _ => value.to_string(),
    }
}

fn read_json_file(path: &Path) -> Option<Value> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn app_is_showing(root: &Path, session: &str) -> bool {
    let Some(value) = read_json_file(&root.join("state").join("app.json")) else {
        return false;
    };
    if value.get("session").and_then(Value::as_str) != Some(session) {
        return false;
    }
    match value.get("pid").and_then(Value::as_u64) {
        Some(pid) if pid > 0 && pid <= u32::MAX as u64 => process_alive(pid as u32),
        _ => false,
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
fn process_alive(_pid: u32) -> bool {
    true
}

fn enrich_videos(
    store: &Store,
    videos: &mut [ytcore::Video],
) -> BTreeMap<String, Vec<ytcore::Segment>> {
    let mut transcripts = BTreeMap::new();
    for video in videos.iter_mut() {
        if let Ok(path) = store.video_file(&video.id, "details.json") {
            if let Some(details) = read_json_file(&path) {
                let v = &details["video"];
                if video.description.is_none() {
                    video.description = v["description"].as_str().map(str::to_owned);
                }
                if video.views.is_none() {
                    video.views = v["views"].as_str().map(str::to_owned);
                }
                if video.storyboard.is_none() {
                    video.storyboard = v["storyboard"].as_str().map(str::to_owned);
                }
                if video.thumbnail.is_none() {
                    video.thumbnail = v["thumbnail"].as_str().map(str::to_owned);
                }
                if video.published.is_none() {
                    video.published = v["published"].as_str().map(str::to_owned);
                }
                if video.published_at.is_none() {
                    video.published_at =
                        v["publishedAt"].as_str().map(str::to_owned).or_else(|| {
                            v["published"].as_str().and_then(|value| {
                                ytcore::date_filter::published_date(value).map(|_| value.to_owned())
                            })
                        });
                }
                if video.language.is_none() {
                    video.language = v["language"].as_str().map(str::to_owned);
                }
                if video.chapters.is_empty() {
                    if let Ok(chapters) =
                        serde_json::from_value::<Vec<ytcore::Chapter>>(v["chapters"].clone())
                    {
                        video.chapters = chapters;
                    }
                }
            }
        }
        if let Ok(dir) = store.video_dir(&video.id) {
            let mut candidates: Vec<_> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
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
                ytcore::transcript_language_rank(language, video.language.as_deref())
            });
            for path in candidates {
                let Some(value) = read_json_file(&path) else {
                    continue;
                };
                let raw = value.get("segments").cloned().unwrap_or(value);
                if let Ok(segments) = serde_json::from_value::<Vec<ytcore::Segment>>(raw) {
                    if !segments.is_empty() {
                        transcripts.insert(video.id.clone(), segments);
                        break;
                    }
                }
            }
        }
    }
    transcripts
}

fn build_request_payload(
    store: &Store,
    session: &str,
    message: &str,
    data: &Session,
) -> Result<Value> {
    let mut videos = data.videos.clone();
    let transcripts = enrich_videos(store, &mut videos);
    let history = store.list_sessions(50).unwrap_or_default();
    let mut payload = json!({
        "id": session,
        "session": session,
        "state": "waiting",
        "message": message,
        "pid": std::process::id(),
        "createdAt": ytcore::iso_from_millis(ytcore::now_millis()),
        "query": data.query,
        "queries": data.queries,
        "videos": videos,
        "scores": data.scores,
        "scoreReasons": data.score_reasons,
        "transcripts": transcripts,
        "history": history,
    });
    if let Some(items) = payload["videos"].as_array_mut() {
        for item in items.iter_mut() {
            let Some(id) = item["id"].as_str().map(str::to_owned) else {
                continue;
            };
            if let Ok(path) = store.video_file(&id, "comments.json") {
                if let Some(value) = read_json_file(&path) {
                    let comments = value.get("comments").cloned().unwrap_or(value);
                    if comments.is_array() {
                        item["comments"] = comments;
                    }
                }
            }
        }
    }
    Ok(payload)
}

fn deliver_request(value: &Value) -> Value {
    let state = value.get("state").and_then(Value::as_str).unwrap_or("");
    match state {
        "sent" => json!({
            "status": "sent",
            "videos": value.get("videos").cloned().unwrap_or_else(|| json!([])),
            "discarded": value.get("discarded").cloned().unwrap_or_else(|| json!([])),
        }),
        "moreRequest" | "more" => {
            let mut out = json!({"status": "moreRequest"});
            if let Some(action) = value.get("action") {
                out["action"] = action.clone();
            }
            out
        }
        "dismissed" => json!({"status": "dismissed"}),
        other => json!({"status": other}),
    }
}

fn open_picker(session: &str) -> Result<Option<std::process::Child>> {
    let url = format!("ytpicker://session/{session}");
    if let Some(path) = std::env::var_os("YTPICKER_PATH") {
        let child = std::process::Command::new(path).arg(&url).spawn()?;
        return Ok(Some(child));
    }
    #[cfg(windows)]
    {
        if shell_execute_open(&url) {
            return Ok(None);
        }
    }
    let executable = std::env::current_exe()?
        .with_file_name(format!("ytpicker{}", std::env::consts::EXE_SUFFIX));
    let child = std::process::Command::new(executable)
        .arg(&url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(Some(child))
}

#[cfg(windows)]
fn shell_execute_open(target: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let operate: Vec<u16> = std::ffi::OsStr::new("open")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let file: Vec<u16> = std::ffi::OsStr::new(target)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operate.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (result as isize) > 32
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

async fn pick_command(session: &str, message: &str, wait: u64, json_output: bool) -> Result<()> {
    let store = Store::new()?;
    let request = store.request_path(session)?;
    let progress = store.request_progress_path(session)?;
    if let Some(value) = read_json_file(&request) {
        let state = value.get("state").and_then(Value::as_str).unwrap_or("");
        if state != "waiting" && !state.is_empty() {
            let result = deliver_request(&value);
            print_result(&result, json_output)?;
            let _ = std::fs::remove_file(&request);
            let _ = std::fs::remove_file(&progress);
            return Ok(());
        }
    }
    let no_open = env_flag("YTKB_NO_OPEN");
    let mut child = None;
    let mut launch_time = None;
    if !request.exists() {
        let data = store.load_session(session)?;
        let payload = build_request_payload(&store, session, message, &data)?;
        ytcore::write_json_atomic(&request, &payload)?;
        if !no_open {
            match open_picker(session) {
                Ok(spawned) => {
                    child = spawned;
                    launch_time = Some(std::time::Instant::now());
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&request);
                    let _ = std::fs::remove_file(&progress);
                    return Err(error);
                }
            }
        }
    }
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(wait.saturating_mul(60));
    let mut app_seen = app_is_showing(store.root(), session);
    loop {
        if let Some(value) = read_json_file(&request) {
            let state = value.get("state").and_then(Value::as_str).unwrap_or("");
            if state != "waiting" && !state.is_empty() {
                let result = deliver_request(&value);
                print_result(&result, json_output)?;
                let _ = std::fs::remove_file(&request);
                let _ = std::fs::remove_file(&progress);
                return Ok(());
            }
        }
        let showing = app_is_showing(store.root(), session);
        if showing {
            app_seen = true;
        } else if app_seen {
            // O app abriu e fechou sem gravar estado: conta como dispensado.
            let _ = std::fs::remove_file(&request);
            let _ = std::fs::remove_file(&progress);
            print_result(&json!({"status": "dismissed"}), json_output)?;
            return Ok(());
        }
        if let Some(c) = child.as_mut() {
            if let Some(status) = c.try_wait()? {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                if let Some(value) = read_json_file(&request) {
                    let state = value.get("state").and_then(Value::as_str).unwrap_or("");
                    if state != "waiting" && !state.is_empty() {
                        let result = deliver_request(&value);
                        print_result(&result, json_output)?;
                        let _ = std::fs::remove_file(&request);
                        let _ = std::fs::remove_file(&progress);
                        return Ok(());
                    }
                }
                let _ = std::fs::remove_file(&request);
                let _ = std::fs::remove_file(&progress);
                if !status.success() {
                    anyhow::bail!("YTPicker encerrou com erro ({status})");
                }
                print_result(&json!({"status": "dismissed"}), json_output)?;
                return Ok(());
            }
        }
        if let Some(started) = launch_time {
            if !app_seen && started.elapsed() >= std::time::Duration::from_secs(60) {
                let _ = std::fs::remove_file(&request);
                let _ = std::fs::remove_file(&progress);
                anyhow::bail!("O YTPicker não abriu em 60 s");
            }
        }
        if std::time::Instant::now() >= deadline {
            eprintln!("Seleção pendente em {}", request.display());
            std::process::exit(75);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

#[tokio::main]
async fn main() {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleOutputCP(code_page: u32) -> i32;
        }
        SetConsoleOutputCP(65001);
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = if error.use_stderr() { 1 } else { 0 };
            let _ = error.print();
            std::process::exit(code);
        }
    };
    if let Err(error) = run(cli).await {
        eprintln!("Erro: {error:#}");
        std::process::exit(1);
    }
}

async fn classify_session(
    data: &mut Session,
    server: Option<std::path::PathBuf>,
    model: Option<std::path::PathBuf>,
) -> Result<Vec<ytcore::rerank::RankedVideo>> {
    let mut queries: Vec<String> = if data.queries.is_empty() {
        vec![data.query.clone()]
    } else {
        data.queries.clone()
    };
    if !data.query.trim().is_empty() && !queries.contains(&data.query) {
        queries.insert(0, data.query.clone());
    }
    let mode = std::env::var("YTKB_RERANK")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let disabled = mode == "off";
    let force_llm = mode == "llm";
    let server = if disabled || force_llm {
        None
    } else {
        server.or_else(ytcore::rerank::find_server)
    };
    if server.is_none() {
        let llm_disabled = std::env::var("YTKB_LLM")
            .map(|v| v.eq_ignore_ascii_case("off"))
            .unwrap_or(false);
        if !disabled && !llm_disabled && ytcore::rerank::find_claude_cli().is_some() {
            eprintln!(
                "llama-server indisponível. Tentando classificação headless pelo Claude (claude -p)."
            );
            match ytcore::rerank::llm_rank_queries(&queries, &data.videos).await {
                Ok(result) => {
                    data.videos = result
                        .ranked
                        .iter()
                        .map(|item| item.video.clone())
                        .collect();
                    data.scores = result.scores;
                    data.score_reasons = result.score_reasons;
                    data.model_scores = result.model_scores;
                    return Ok(result.ranked);
                }
                Err(error) => {
                    eprintln!(
                        "Classificação headless pelo Claude falhou ({error:#}). Usando classificação por palavras."
                    );
                }
            }
        } else if !disabled {
            eprintln!("llama-server indisponível. Usando classificação por palavras.");
        }
        let ranked = ytcore::rerank::lexical_rank_queries(&queries, &data.videos);
        data.videos = ranked.iter().map(|item| item.video.clone()).collect();
        data.scores = ranked
            .iter()
            .map(|item| (item.video.id.clone(), item.score))
            .collect();
        data.score_reasons = ranked
            .iter()
            .filter_map(|item| {
                item.reason
                    .as_ref()
                    .map(|r| (item.video.id.clone(), r.clone()))
            })
            .collect();
        data.model_scores.clear();
        return Ok(ranked);
    }
    let server = server.unwrap();
    let model = match model {
        Some(path) => path,
        None => {
            let root = Store::default_root()?;
            eprintln!("Verificando modelo local de classificação (aproximadamente 640 MB).");
            ytcore::rerank::ensure_model(&root.join("models")).await?
        }
    };
    let service = ytcore::rerank::LocalServer::start(&server, &model).await?;
    let result = ytcore::rerank::rerank_queries(service.port, &queries, &data.videos).await?;
    data.videos = result
        .ranked
        .iter()
        .map(|item| item.video.clone())
        .collect();
    data.scores = result.scores;
    data.score_reasons = result.score_reasons;
    data.model_scores = result.model_scores;
    Ok(result.ranked)
}

async fn run(cli: Cli) -> Result<()> {
    let client = Client::new()?;
    match cli.command {
        Command::Search {
            query,
            backend,
            q_en,
            q_pt,
            q_zh,
            q_fr,
            max_age,
            from,
            to,
        } => {
            if let Some(age) = max_age.as_deref() {
                ytcore::search_age_filter(age)?;
            }
            let date_range = ytcore::date_filter::DateRange::parse(from.as_deref(), to.as_deref())?;
            let mut videos = Vec::new();
            let all_queries: Vec<String> = std::iter::once(query.clone())
                .chain(q_en)
                .chain(q_pt)
                .chain(q_zh)
                .chain(q_fr)
                .collect();
            for search_query in &all_queries {
                eprintln!("· consulta: {search_query}");
                let results = if backend == "brave" {
                    let search_query = search_query.clone();
                    let age = max_age.clone();
                    tokio::task::spawn_blocking(move || {
                        ytcore::brave::search_with_age(&search_query, age.as_deref())
                    })
                    .await??
                } else {
                    client
                        .search_with_age(search_query, max_age.as_deref())
                        .await?
                };
                eprintln!("/ api {backend}: {search_query} : {} vídeos", results.len());
                videos.extend(results);
            }
            let mut seen = std::collections::HashSet::new();
            videos.retain(|v| seen.insert(v.id.clone()));
            if !date_range.is_unbounded() {
                eprintln!(
                    "· período {}: verificando data de {} vídeos",
                    date_range.describe(),
                    videos.len()
                );
                videos = client
                    .filter_by_date(videos, &date_range, |line| eprintln!("{line}"))
                    .await?;
                if videos.is_empty() {
                    eprintln!(
                        "! nenhum vídeo publicado no período {}",
                        date_range.describe()
                    );
                }
            }
            let id = format!(
                "{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis()
            );
            let session = Session {
                id,
                query,
                queries: all_queries,
                videos,
                scores: Default::default(),
                score_reasons: Default::default(),
                model_scores: Default::default(),
                created_at: ytcore::now_millis(),
            };
            Store::new()?.save_session(&session)?;
            print_result(&session, cli.json)?;
        }
        Command::Video { id } => print_result(&client.details(&id).await?, cli.json)?,
        Command::Related { id, backend } => {
            let videos = if backend == "brave" {
                let id = id.clone();
                tokio::task::spawn_blocking(move || ytcore::brave::related(&id)).await??
            } else {
                client.related(&id).await?
            };
            print_result(&videos, cli.json)?;
        }
        Command::Comments { id, continuation } => print_result(
            &client.comments_page(&id, continuation.as_deref()).await?,
            cli.json,
        )?,
        Command::Transcript { id, from, to } => {
            let from = from
                .as_deref()
                .map(ytcore::links::parse_time)
                .transpose()?
                .unwrap_or(0.0);
            let to = to
                .as_deref()
                .map(ytcore::links::parse_time)
                .transpose()?
                .unwrap_or(f64::INFINITY);
            if to < from {
                anyhow::bail!("O tempo final deve ser maior ou igual ao inicial");
            }
            let segments: Vec<_> = client
                .transcript(&id)
                .await?
                .into_iter()
                .filter(|s| s.start <= to && s.start + s.duration >= from)
                .collect();
            print_result(&segments, cli.json)?;
        }
        Command::Links { session, min, top } => {
            let data = Store::new()?.load_session(&session)?;
            let mut texts = Vec::new();
            for video in data.videos {
                match client.details(&video.id).await {
                    Ok(detail) => texts.push((video.id.clone(), detail.description)),
                    Err(error) => eprintln!("Descrição de {} indisponível: {error:#}", video.id),
                }
                match client.transcript(&video.id).await {
                    Ok(segments) => texts.push((
                        video.id.clone(),
                        segments
                            .into_iter()
                            .map(|s| s.text)
                            .collect::<Vec<_>>()
                            .join(" "),
                    )),
                    Err(error) => eprintln!("Transcrição de {} indisponível: {error:#}", video.id),
                }
            }
            let refs: Vec<_> = texts
                .iter()
                .map(|(id, text)| (id.as_str(), text.as_str()))
                .collect();
            print_result(&ytcore::links::extract(&refs, min, top), cli.json)?;
        }
        Command::Frame {
            id,
            time,
            output,
            sharp,
        } => {
            let seconds = ytcore::links::parse_time(&time)?;
            let path = output.unwrap_or_else(|| format!("{id}-{}.png", seconds as u64).into());
            if sharp {
                let video_id = id.clone();
                let png =
                    tokio::task::spawn_blocking(move || ytcore::brave::frame(&video_id, seconds))
                        .await??;
                std::fs::write(&path, png)?;
            } else {
                client.storyboard_frame(&id, seconds, &path).await?;
            }
            print_result(
                &serde_json::json!({"video": id, "tempo": seconds, "arquivo": path}),
                cli.json,
            )?;
        }
        Command::Frames {
            id,
            from,
            to,
            interval,
            output,
        } => {
            let start = ytcore::links::parse_time(&from)? as u64;
            let end = ytcore::links::parse_time(&to)? as u64;
            if interval == 0 || end < start {
                anyhow::bail!("Intervalo ou tempos inválidos");
            }
            std::fs::create_dir_all(&output)?;
            let mut files = Vec::new();
            let mut frames = Vec::new();
            let mut time = start;
            while time <= end {
                let path = output.join(format!("{id}-{time}.png"));
                frames.push((time as f64, path.clone()));
                files.push(path);
                match time.checked_add(interval) {
                    Some(next) => time = next,
                    None => break,
                }
            }
            client.storyboard_frames(&id, &frames).await?;
            print_result(&files, cli.json)?;
        }
        Command::Session { id, ids } => {
            let data = Store::new()?.load_session(&id)?;
            if ids {
                let ids: Vec<&str> = data.videos.iter().map(|video| video.id.as_str()).collect();
                if cli.json {
                    println!("{}", serde_json::to_string_pretty(&ids)?);
                } else {
                    for video_id in ids {
                        println!("{video_id}");
                    }
                }
            } else {
                print_result(&data, cli.json)?;
            }
        }
        Command::Grep { id, term } => {
            let segments = client.transcript(&id).await?;
            let needle = ytcore::text_parsing::fold_text(&term);
            let matches: Vec<_> = segments
                .into_iter()
                .filter(|s| ytcore::text_parsing::fold_text(&s.text).contains(&needle))
                .collect();
            print_result(&matches, cli.json)?;
        }
        Command::Pick {
            session_pos,
            session_flag,
            message,
            wait,
        } => {
            let session = match session_pos.or(session_flag) {
                Some(session) => session,
                None => Store::new()?
                    .list_sessions(1)?
                    .into_iter()
                    .next()
                    .map(|item| item.id)
                    .ok_or_else(|| {
                        anyhow::anyhow!("Nenhuma sessão encontrada; informe a sessão")
                    })?,
            };
            pick_command(&session, &message, wait, cli.json).await?;
        }
        Command::Rerank {
            session_flag,
            session_pos,
            server,
            model,
        } => {
            let session = session_flag
                .or(session_pos)
                .ok_or_else(|| anyhow::anyhow!("Informe a sessão com --session"))?;
            let store = Store::new()?;
            let mut data = store.load_session(&session)?;
            let ranked = classify_session(&mut data, server, model).await?;
            store.save_session(&data)?;
            print_result(&ranked, cli.json)?;
        }
        Command::Explore {
            session_flag,
            session_pos,
            seeds,
            depth,
            limit,
            backend,
            no_rerank,
        } => {
            let session = session_flag
                .or(session_pos)
                .ok_or_else(|| anyhow::anyhow!("Informe a sessão com --session"))?;
            let options = ytcore::explore::ExploreOptions {
                seeds,
                depth,
                limit,
                backend: backend.clone(),
            };
            options.validate()?;
            let store = Store::new()?;
            let mut data = store.load_session(&session)?;
            let mut source = ytcore::explore::ClientSource {
                client: &client,
                backend: &backend,
            };
            let outcome = ytcore::explore::expand_with(&mut data, &options, &mut source, |line| {
                eprintln!("{line}");
            })
            .await?;
            eprintln!(
                "· explore: {} novos vídeos em {} chamadas (total {})",
                outcome.added.len(),
                outcome.calls,
                data.videos.len()
            );
            if !outcome.added.is_empty() {
                store.save_session(&data)?;
            }
            if no_rerank {
                store.save_session(&data)?;
                print_result(&data.videos, cli.json)?;
            } else {
                let ranked = classify_session(&mut data, None, None).await?;
                store.save_session(&data)?;
                print_result(&ranked, cli.json)?;
            }
        }
        Command::Bench { count, ramp } => {
            if count == 0 {
                anyhow::bail!("Número de medições deve ser maior que zero");
            }
            let mut milliseconds = Vec::new();
            let mut blocked = false;
            let mut stopped_on_429 = false;
            for index in 0..count {
                eprintln!("· bench {}/{}", index + 1, count);
                let started = std::time::Instant::now();
                match client.search("rust tutorial").await {
                    Ok(videos) => {
                        let elapsed = started.elapsed().as_millis() as u64;
                        milliseconds.push(elapsed);
                        eprintln!(
                            "/ api http: bench : {} vídeos em {elapsed} ms",
                            videos.len()
                        );
                    }
                    Err(error) => {
                        let message = format!("{error:#}");
                        eprintln!("✗ {message}");
                        if message.contains("429")
                            || message.contains("LOGIN_REQUIRED")
                            || message.contains("bloque")
                        {
                            blocked = true;
                            if ramp {
                                stopped_on_429 = true;
                            }
                            break;
                        }
                        return Err(error);
                    }
                }
            }
            let average = if milliseconds.is_empty() {
                Value::Null
            } else {
                json!(milliseconds.iter().sum::<u64>() as f64 / milliseconds.len() as f64)
            };
            let summary = json!({
                "samples": milliseconds.len(),
                "milliseconds": milliseconds,
                "average_ms": average,
                "blocked": blocked,
                "stopped_on_429": stopped_on_429,
                "ramp": ramp,
            });
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!(
                    "Amostras: {} · média: {} ms{}",
                    summary["samples"],
                    if average.is_null() {
                        "-".to_string()
                    } else {
                        format!("{:.1}", average.as_f64().unwrap_or_default())
                    },
                    if blocked { " · bloqueado" } else { "" }
                );
            }
        }
        Command::Clean { session } => {
            // Valida o identificador para impedir acesso a outros diretórios.
            if session.is_empty()
                || !session
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                anyhow::bail!("Identificador de sessão inválido");
            }
            let root = Store::default_root()?;
            let store = Store::at(root);
            let session_file = store.session_path(&session)?;
            if session_file.exists() {
                std::fs::remove_file(session_file)?;
            }
            for path in [
                store.request_path(&session)?,
                store.request_progress_path(&session)?,
            ] {
                if path.exists() {
                    std::fs::remove_file(path)?;
                }
            }
            // Compatibilidade com pedidos antigos em diretório.
            let legacy_dir = store.root().join("requests").join(&session);
            for name in ["request.json", "response.json", "progress.json"] {
                let path = legacy_dir.join(name);
                if path.exists() {
                    std::fs::remove_file(path)?;
                }
            }
            if legacy_dir.exists() {
                std::fs::remove_dir(legacy_dir)?;
            }
            if cli.json {
                print_result(
                    &serde_json::json!({"status": "removed", "session": session}),
                    true,
                )?;
            } else {
                println!("Dados da sessão removidos.");
            }
        }
        Command::Mcp => {
            mcp::serve(&client).await?;
        }
        Command::Update { check: _ } => {
            let root = Store::default_root()?;
            let status = ytcore::update::check_for_updates(
                &root,
                ytcore::update::DEFAULT_REPO,
                env!("CARGO_PKG_VERSION"),
                true,
            )
            .await;
            if cli.json {
                print_result(&status, true)?;
            } else if status.update_available {
                println!(
                    "Update available: {} -> {}\nDownload: {}\nClaude plugin: claude plugin update youtube-mcp",
                    status.current_version,
                    status.latest_version.as_deref().unwrap_or("?"),
                    status.release_url
                );
            } else if let Some(err) = status.error {
                println!(
                    "Current version: {} (could not check updates: {err})",
                    status.current_version
                );
            } else {
                println!(
                    "Up to date (version {})",
                    status.current_version
                );
            }
        }
        Command::Doctor => {
            let id = "jNQXAC9IVRw";
            let mut failed = false;
            let checks = [
                (
                    "Pesquisa",
                    client.search("YouTube").await.map(|v| !v.is_empty()),
                ),
                (
                    "Detalhes",
                    client.details(id).await.map(|v| !v.video.title.is_empty()),
                ),
                (
                    "Relacionados",
                    client.related(id).await.map(|v| !v.is_empty()),
                ),
                (
                    "Comentários",
                    client.comments(id).await.map(|v| !v.is_empty()),
                ),
                (
                    "Transcrição",
                    client.transcript(id).await.map(|v| !v.is_empty()),
                ),
            ];
            let mut report = Vec::new();
            for (name, result) in checks {
                match result {
                    Ok(true) => {
                        report.push(serde_json::json!({"check": name, "ok": true}));
                        if !cli.json {
                            println!("{name}: OK");
                        }
                    }
                    Ok(false) => {
                        report.push(
                            serde_json::json!({"check": name, "ok": false, "error": "resposta vazia"}),
                        );
                        if !cli.json {
                            eprintln!("{name}: resposta vazia");
                        }
                        failed = true;
                    }
                    Err(error) => {
                        report.push(
                            serde_json::json!({"check": name, "ok": false, "error": format!("{error:#}")}),
                        );
                        if !cli.json {
                            eprintln!("{name}: {error:#}");
                        }
                        failed = true;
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
            if cli.json {
                print_result(
                    &serde_json::json!({"ok": !failed, "checks": report, "update": update}),
                    true,
                )?;
            } else if let Some(ref u) = update {
                if u.update_available {
                    eprintln!(
                        "Update available: {} -> {} ({})",
                        u.current_version,
                        u.latest_version.as_deref().unwrap_or("?"),
                        u.release_url
                    );
                }
            }
            if failed {
                anyhow::bail!("Um ou mais testes de acesso falharam");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).unwrap()
    }

    #[test]
    fn parses_comments_continuation() {
        let args =
            Cli::try_parse_from(["ytkb", "comments", "jNQXAC9IVRw", "--continuation", "abc"])
                .unwrap();
        match args.command {
            Command::Comments { continuation, .. } => {
                assert_eq!(continuation.as_deref(), Some("abc"))
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn renders_video_and_transcript_as_markdown() {
        let video = serde_json::json!({"title":"Teste","url":"https://example.com","channel":"Canal","duration":"1:00"});
        assert!(markdown(&video).contains("[Teste](https://example.com)"));
        let segment = serde_json::json!({"start":65.0,"text":"Olá"});
        assert_eq!(markdown(&segment), "- [01:05] Olá");
    }

    #[test]
    fn markdown_renders_session_with_query() {
        let session = serde_json::json!({
            "id": "s1",
            "query": "rust",
            "videos": [{"title":"A","url":"https://a","channel":"C","duration":"1:00"}]
        });
        let text = markdown(&session);
        assert!(text.contains("Sessão: s1"));
        assert!(text.contains("Consulta: rust"));
        assert!(text.contains("[A](https://a)"));
    }

    #[test]
    fn markdown_array_joins_items() {
        let value = serde_json::json!([
            {"title":"A","url":"https://a","channel":"C","duration":"1:00"},
            {"title":"B","url":"https://b","channel":"D","duration":"2:00"}
        ]);
        let text = markdown(&value);
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn markdown_fallback_for_unknown_object() {
        let value = serde_json::json!({"status":"dismissed"});
        assert!(markdown(&value).contains("\"status\": \"dismissed\""));
    }

    #[test]
    fn search_defaults_to_http_backend() {
        match parse(&["ytkb", "search", "rust"]).command {
            Command::Search { query, backend, .. } => {
                assert_eq!(query, "rust");
                assert_eq!(backend, "http");
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn search_accepts_brave_and_repeated_queries() {
        match parse(&[
            "ytkb",
            "search",
            "rust",
            "--backend",
            "brave",
            "--q-en",
            "rust lang",
            "--q-en",
            "rust",
            "--q-pt",
            "ferrugem",
            "--q-zh",
            "锈 语言",
            "--q-fr",
            "langage rust",
        ])
        .command
        {
            Command::Search {
                backend,
                q_en,
                q_pt,
                q_zh,
                q_fr,
                ..
            } => {
                assert_eq!(backend, "brave");
                assert_eq!(q_en, vec!["rust lang", "rust"]);
                assert_eq!(q_pt, vec!["ferrugem"]);
                assert_eq!(q_zh, vec!["锈 语言"]);
                assert_eq!(q_fr, vec!["langage rust"]);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn search_rejects_unknown_backend() {
        assert!(Cli::try_parse_from(["ytkb", "search", "x", "--backend", "outro"]).is_err());
    }

    #[test]
    fn search_accepts_max_age() {
        match parse(&["ytkb", "search", "x", "--max-age", "mes"]).command {
            Command::Search { max_age, .. } => assert_eq!(max_age.as_deref(), Some("mes")),
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn search_accepts_date_range_and_aliases() {
        match parse(&[
            "ytkb",
            "search",
            "x",
            "--from=2024-01-01",
            "--to",
            "2024-12-31",
        ])
        .command
        {
            Command::Search { from, to, .. } => {
                assert_eq!(from.as_deref(), Some("2024-01-01"));
                assert_eq!(to.as_deref(), Some("2024-12-31"));
            }
            _ => panic!("comando incorreto"),
        }
        match parse(&[
            "ytkb",
            "search",
            "x",
            "--after",
            "2024-01-01",
            "--before=2024-12-31",
        ])
        .command
        {
            Command::Search { from, to, .. } => {
                assert_eq!(from.as_deref(), Some("2024-01-01"));
                assert_eq!(to.as_deref(), Some("2024-12-31"));
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn global_json_before_or_after_subcommand() {
        assert!(parse(&["ytkb", "--json", "doctor"]).json);
        assert!(parse(&["ytkb", "doctor", "--json"]).json);
        assert!(!parse(&["ytkb", "doctor"]).json);
    }

    #[test]
    fn session_ids_flag_parses() {
        match parse(&["ytkb", "session", "s1", "--ids"]).command {
            Command::Session { id, ids } => {
                assert_eq!(id, "s1");
                assert!(ids);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn related_defaults_http_and_accepts_brave() {
        match parse(&["ytkb", "related", "abcdefghijk"]).command {
            Command::Related { backend, .. } => assert_eq!(backend, "http"),
            _ => panic!("comando incorreto"),
        }
        match parse(&["ytkb", "related", "abcdefghijk", "--backend", "brave"]).command {
            Command::Related { backend, .. } => assert_eq!(backend, "brave"),
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn transcript_from_and_to_parse() {
        match parse(&["ytkb", "transcript", "id", "--from", "1:00", "--to", "3:00"]).command {
            Command::Transcript { from, to, .. } => {
                assert_eq!(from.as_deref(), Some("1:00"));
                assert_eq!(to.as_deref(), Some("3:00"));
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn links_defaults_min_one_top_unlimited() {
        match parse(&["ytkb", "links", "--session", "s1"]).command {
            Command::Links { min, top, .. } => {
                assert_eq!(min, 1);
                assert_eq!(top, 0);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn links_parses_min_and_top() {
        match parse(&[
            "ytkb",
            "links",
            "--session",
            "s1",
            "--min",
            "2",
            "--top",
            "5",
        ])
        .command
        {
            Command::Links { min, top, .. } => {
                assert_eq!(min, 2);
                assert_eq!(top, 5);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn pick_defaults_wait_9_minutes() {
        match parse(&["ytkb", "pick", "s1"]).command {
            Command::Pick {
                session_pos, wait, ..
            } => {
                assert_eq!(session_pos.as_deref(), Some("s1"));
                assert_eq!(wait, 9);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn pick_accepts_custom_message_and_wait() {
        match parse(&["ytkb", "pick", "s1", "--message=Escolha", "--wait=30"]).command {
            Command::Pick { message, wait, .. } => {
                assert_eq!(message, "Escolha");
                assert_eq!(wait, 30);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn pick_accepts_session_option_and_optional_session() {
        match parse(&["ytkb", "pick", "--session", "s2", "--wait", "2"]).command {
            Command::Pick {
                session_pos,
                session_flag,
                wait,
                ..
            } => {
                assert!(session_pos.is_none());
                assert_eq!(session_flag.as_deref(), Some("s2"));
                assert_eq!(wait, 2);
            }
            _ => panic!("comando incorreto"),
        }
        match parse(&["ytkb", "pick", "--message", "Escolha"]).command {
            Command::Pick {
                session_pos,
                session_flag,
                ..
            } => {
                assert!(session_pos.is_none());
                assert!(session_flag.is_none());
            }
            _ => panic!("comando incorreto"),
        }
        assert!(Cli::try_parse_from(["ytkb", "pick", "s1", "--session", "s2"]).is_err());
    }

    #[test]
    fn bench_accepts_short_n_and_ramp() {
        match parse(&["ytkb", "bench", "-n", "7", "--ramp"]).command {
            Command::Bench { count, ramp } => {
                assert_eq!(count, 7);
                assert!(ramp);
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn frame_accepts_sharp_and_output() {
        match parse(&["ytkb", "frame", "id", "2:05", "--sharp", "-o", "x.png"]).command {
            Command::Frame {
                time,
                sharp,
                output,
                ..
            } => {
                assert_eq!(time, "2:05");
                assert!(sharp);
                assert_eq!(output.unwrap().to_string_lossy(), "x.png");
            }
            _ => panic!("comando incoreto"),
        }
    }

    #[test]
    fn frames_defaults_interval_and_output() {
        match parse(&["ytkb", "frames", "id", "--from", "0:00", "--to", "1:00"]).command {
            Command::Frames {
                interval, output, ..
            } => {
                assert_eq!(interval, 60);
                assert_eq!(output.to_string_lossy(), ".");
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn rerank_accepts_server_and_model() {
        match parse(&[
            "ytkb",
            "rerank",
            "--session",
            "s1",
            "--server",
            "a.exe",
            "--model",
            "m.gguf",
        ])
        .command
        {
            Command::Rerank {
                session_flag,
                server,
                model,
                ..
            } => {
                assert_eq!(session_flag.as_deref(), Some("s1"));
                assert_eq!(server.unwrap().to_string_lossy(), "a.exe");
                assert_eq!(model.unwrap().to_string_lossy(), "m.gguf");
            }
            _ => panic!("comando incorreto"),
        }
    }

    #[test]
    fn rerank_accepts_positional_session_for_compatibility() {
        match parse(&["ytkb", "rerank", "s1"]).command {
            Command::Rerank {
                session_flag,
                session_pos,
                ..
            } => {
                assert!(session_flag.is_none());
                assert_eq!(session_pos.as_deref(), Some("s1"));
            }
            _ => panic!("comando incorreto"),
        }
        assert!(Cli::try_parse_from(["ytkb", "rerank"]).is_err());
    }

    #[test]
    fn explore_defaults_and_flags_parse() {
        match parse(&["ytkb", "explore", "--session", "s1"]).command {
            Command::Explore {
                session_flag,
                session_pos,
                seeds,
                depth,
                limit,
                backend,
                no_rerank,
            } => {
                assert_eq!(session_flag.as_deref(), Some("s1"));
                assert!(session_pos.is_none());
                assert_eq!(seeds, 5);
                assert_eq!(depth, 1);
                assert_eq!(limit, 60);
                assert_eq!(backend, "http");
                assert!(!no_rerank);
            }
            _ => panic!("comando incorreto"),
        }
        match parse(&[
            "ytkb",
            "explore",
            "s1",
            "--seeds",
            "3",
            "--depth",
            "2",
            "--limit",
            "80",
            "--backend",
            "brave",
            "--no-rerank",
        ])
        .command
        {
            Command::Explore {
                session_flag,
                session_pos,
                seeds,
                depth,
                limit,
                backend,
                no_rerank,
            } => {
                assert!(session_flag.is_none());
                assert_eq!(session_pos.as_deref(), Some("s1"));
                assert_eq!(seeds, 3);
                assert_eq!(depth, 2);
                assert_eq!(limit, 80);
                assert_eq!(backend, "brave");
                assert!(no_rerank);
            }
            _ => panic!("comando incorreto"),
        }
        assert!(Cli::try_parse_from(["ytkb", "explore"]).is_err());
        assert!(
            Cli::try_parse_from(["ytkb", "explore", "--session", "s1", "--backend", "x"]).is_err()
        );
    }

    #[test]
    fn markdown_renders_ranked_video() {
        let value = serde_json::json!({
            "video": {
                "id": "abc",
                "title": "Aula",
                "url": "https://youtu.be/abc",
                "channel": "Canal",
                "duration": "10:00",
                "origin": "relacionado a Raiz"
            },
            "score": 0.876,
            "reason": "pouca relação"
        });
        let text = markdown(&value);
        assert!(text.contains("[Aula](https://youtu.be/abc)"));
        assert!(text.contains("nota 0.88"));
        assert!(text.contains("pouca relação"));
        assert!(text.contains("relacionado a Raiz"));
    }

    #[test]
    fn clean_and_doctor_parse() {
        assert!(matches!(
            parse(&["ytkb", "clean", "s1"]).command,
            Command::Clean { session } if session == "s1"
        ));
        assert!(matches!(
            parse(&["ytkb", "doctor"]).command,
            Command::Doctor
        ));
    }

    #[test]
    fn grep_and_video_parse() {
        match parse(&["ytkb", "grep", "id", "termo"]).command {
            Command::Grep { id, term } => {
                assert_eq!(id, "id");
                assert_eq!(term, "termo");
            }
            _ => panic!("comando incorreto"),
        }
        assert!(matches!(
            parse(&["ytkb", "video", "id"]).command,
            Command::Video { .. }
        ));
    }

    #[test]
    fn missing_required_argument_is_rejected() {
        assert!(Cli::try_parse_from(["ytkb", "search"]).is_err());
        assert!(Cli::try_parse_from(["ytkb"]).is_err());
    }
}
