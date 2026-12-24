use crate::{collect_videos, extract_json, Video};
use anyhow::{anyhow, Context, Result};
use std::{
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Browser(Child);
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const PROFILE_MARKER: &[u8] = b"ytkb disposable brave profile v1";
const BLOCKED_MEDIA: &[&str] = &[
    "*.png",
    "*.jpg",
    "*.jpeg",
    "*.webp",
    "*.gif",
    "*.svg",
    "*.ico",
    "*.bmp",
    "*.woff",
    "*.woff2",
    "*.ttf",
    "*.otf",
    "*googlevideo.com*",
    "*ytimg.com*",
];
const BLOCKED_TRANSCRIPT_MEDIA: &[&str] = &[
    "*.png",
    "*.jpg",
    "*.jpeg",
    "*.webp",
    "*.gif",
    "*.ico",
    "*.woff",
    "*.woff2",
    "*.ttf",
    "*.otf",
    "*googlevideo.com*",
];

fn remove_dir_with_retries(path: &std::path::Path) -> Result<()> {
    let mut last_error = None;
    for attempt in 0..5 {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                thread::sleep(Duration::from_millis(150 * (attempt + 1)));
            }
        }
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow!("Falha ao remover diretório temporário")))
}

fn cleanup_profiles(root: &std::path::Path) -> Result<()> {
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("ytkb-brave-")
        {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                continue;
            }
        }
        let marker = entry.path().join(".ytkb-owned");
        let Ok(marker_meta) = std::fs::symlink_metadata(&marker) else {
            continue;
        };
        if !marker_meta.is_file() || marker_meta.file_type().is_symlink() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if marker_meta.file_attributes() & 0x400 != 0 {
                continue;
            }
        }
        if std::fs::read(marker)? != PROFILE_MARKER {
            continue;
        }
        // Um perfil antigo pode continuar travado por alguns instantes após o
        // encerramento do Brave; tenta algumas vezes sem impedir a execução.
        let _ = remove_dir_with_retries(&entry.path());
    }
    Ok(())
}

fn find_browser_in_candidates(
    env_browser: Option<std::ffi::OsString>,
    env_brave: Option<std::ffi::OsString>,
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
) -> Result<std::path::PathBuf> {
    if let Some(path) = env_browser.filter(|p| !p.is_empty()) {
        return Ok(path.into());
    }
    if let Some(path) = env_brave.filter(|p| !p.is_empty()) {
        return Ok(path.into());
    }
    for p in candidates {
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(anyhow!(
        "Navegador Chromium não encontrado (Brave, Chrome, Edge ou Chromium). Defina YTKB_BROWSER_PATH"
    ))
}

#[cfg(unix)]
fn find_in_path(names: &[&str]) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Some(path_var) = std::env::var_os("PATH") else {
        return found;
    };
    for name in names {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found
}

fn browser_candidates() -> Vec<std::path::PathBuf> {
    #[cfg(windows)]
    {
        let rel_paths = [
            "BraveSoftware/Brave-Browser/Application/brave.exe",
            "Google/Chrome/Application/chrome.exe",
            "Microsoft/Edge/Application/msedge.exe",
            "Chromium/Application/chrome.exe",
        ];
        let roots: Vec<std::ffi::OsString> = [
            std::env::var_os("LOCALAPPDATA"),
            std::env::var_os("PROGRAMFILES"),
            std::env::var_os("PROGRAMFILES(X86)"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut out = Vec::new();
        for rel in rel_paths {
            for root in &roots {
                out.push(std::path::PathBuf::from(root).join(rel));
            }
        }
        out
    }
    #[cfg(target_os = "macos")]
    {
        let mut out = vec![
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
        out.extend(find_in_path(&[
            "brave-browser",
            "brave",
            "google-chrome",
            "chromium",
            "microsoft-edge",
        ]));
        out
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        find_in_path(&[
            "brave-browser",
            "brave",
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
        ])
    }
}

pub fn browser_path() -> Result<std::path::PathBuf> {
    find_browser_in_candidates(
        std::env::var_os("YTKB_BROWSER_PATH"),
        std::env::var_os("YTKB_BRAVE_PATH"),
        browser_candidates(),
    )
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;
fn with_browser<T>(f: impl FnOnce(&mut Socket, Instant) -> Result<T>) -> Result<T> {
    use fs2::FileExt;
    let root = std::env::temp_dir();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("ytkb-brave.lock"))?;
    lock.lock_exclusive()?;
    cleanup_profiles(&root)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let tmp = tempfile::Builder::new()
        .prefix("ytkb-brave-")
        .tempdir_in(&root)?;
    std::fs::write(tmp.path().join(".ytkb-owned"), PROFILE_MARKER)?;
    let mut cmd = Command::new(browser_path()?);
    cmd.arg("--headless=new")
        .arg("--disable-gpu")
        .arg("--mute-audio")
        .arg("--autoplay-policy=no-user-gesture-required")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-background-networking")
        .arg("--disable-sync")
        .arg("--disable-extensions")
        .arg("--disable-features=Translate")
        .arg(format!("--user-data-dir={}", tmp.path().display()))
        .arg(format!("--remote-debugging-port={port}"))
        .arg("about:blank")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut browser = Browser(cmd.spawn().context("Falha ao iniciar navegador Chromium")?);
    #[cfg(windows)]
    let job = Job::attach(&browser.0)?;
    let timeout = std::env::var("YTKB_BRAVE_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(45);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        if browser.0.try_wait()?.is_some() {
            return Err(anyhow!("Navegador terminou antes de disponibilizar o CDP"));
        }
        if Instant::now() >= deadline {
            return Err(anyhow!("Navegador não disponibilizou o CDP"));
        }
        thread::sleep(Duration::from_millis(100));
    }
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        stream,
        "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )?;
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    let body = reply
        .split_once("\r\n\r\n")
        .with_context(|| format!("Resposta CDP invalida: {reply:?}"))?
        .1;
    let targets: serde_json::Value = serde_json::from_str(body)?;
    let ws = targets
        .as_array()
        .and_then(|a| a.iter().find(|x| x["type"] == "page"))
        .and_then(|x| x["webSocketDebuggerUrl"].as_str())
        .context("Pagina CDP indisponivel")?;
    let (mut socket, _) = tungstenite::connect(ws)?;
    if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = socket.get_mut() {
        tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    }
    let result = f(&mut socket, deadline);
    drop(socket);
    drop(browser);
    #[cfg(windows)]
    drop(job);
    let profile_path = tmp.keep();
    let cleanup = remove_dir_with_retries(&profile_path)
        .context("Não foi possível remover o perfil temporário do Brave");
    match (result, cleanup) {
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
    }
}

/// Executa uma pesquisa em um perfil descart?vel e nunca usa o perfil pessoal.
pub fn search(query: &str) -> Result<Vec<Video>> {
    search_with_age(query, None)
}
pub fn search_with_age(query: &str, age: Option<&str>) -> Result<Vec<Video>> {
    let mut url = format!(
        "https://www.youtube.com/results?search_query={}",
        url_encode(query)
    );
    if let Some(age) = age {
        url.push_str("&sp=");
        url.push_str(&url_encode(super::search_age_filter(age)?));
    }
    with_browser(|socket, deadline| {
        let _ = cdp(socket, 1, "Network.enable", serde_json::json!({}));
        let _ = cdp(
            socket,
            2,
            "Network.setBlockedURLs",
            serde_json::json!({"urls": BLOCKED_MEDIA}),
        );
        cdp(socket, 3, "Page.navigate", serde_json::json!({"url": url}))?;
        let mut html = String::new();
        let mut id = 10;
        while Instant::now() < deadline {
            thread::sleep(Duration::from_secs(2));
            id += 1;
            let response = cdp(
                socket,
                id,
                "Runtime.evaluate",
                serde_json::json!({"expression":"document.documentElement.outerHTML","returnByValue":true}),
            )?;
            html = response["result"]["value"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if html.contains("ytInitialData")
                || html.contains("Sign in to confirm")
                || html.contains("Faça login para confirmar")
            {
                break;
            }
        }
        if html.contains("Sign in to confirm") || html.contains("Faça login para confirmar") {
            return Err(anyhow!(
                "O Brave pediu confirmação de login. Encerre e tente novamente sem cookies."
            ));
        }
        let data = extract_json(&html, "ytInitialData")?;
        let mut videos = Vec::new();
        collect_videos(&data, &mut videos);
        let mut seen = std::collections::HashSet::new();
        videos.retain(|v| seen.insert(v.id.clone()));
        if videos.is_empty() {
            return Err(anyhow!(
                "Brave não retornou vídeos; verifique bloqueio ou consentimento"
            ));
        }
        Ok(videos)
    })
}

/// Recomendações de um vídeo usando uma sessão descartável do Brave.
pub fn related(video_id: &str) -> Result<Vec<Video>> {
    crate::validate_id(video_id)?;
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    with_browser(|socket, deadline| {
        let _ = cdp(socket, 1, "Network.enable", serde_json::json!({}));
        let _ = cdp(
            socket,
            2,
            "Network.setBlockedURLs",
            serde_json::json!({"urls": BLOCKED_MEDIA}),
        );
        cdp(socket, 3, "Page.navigate", serde_json::json!({"url": url}))?;
        let mut html = String::new();
        let mut id = 10;
        while Instant::now() < deadline {
            thread::sleep(Duration::from_secs(2));
            id += 1;
            let response = cdp(
                socket,
                id,
                "Runtime.evaluate",
                serde_json::json!({"expression":"document.documentElement.outerHTML","returnByValue":true}),
            )?;
            html = response["result"]["value"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if html.contains("ytInitialData")
                || html.contains("Sign in to confirm")
                || html.contains("Faça login para confirmar")
            {
                break;
            }
        }
        if html.contains("Sign in to confirm") || html.contains("Faça login para confirmar") {
            return Err(anyhow!(
                "O Brave pediu confirmação de login. Encerre e tente novamente sem cookies."
            ));
        }
        let data = extract_json(&html, "ytInitialData")?;
        let mut out = Vec::new();
        crate::youtube_extra::collect_related(&data, &mut out);
        let mut seen = std::collections::HashSet::new();
        out.retain(|v| v.id != video_id && seen.insert(v.id.clone()));
        if out.is_empty() {
            return Err(anyhow!("Brave não retornou recomendações para este vídeo"));
        }
        Ok(out)
    })
}

fn cdp(
    socket: &mut Socket,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    cdp_collect(socket, id, method, params, &mut Vec::new())
}

fn cdp_collect(
    socket: &mut Socket,
    id: u64,
    method: &str,
    params: serde_json::Value,
    events: &mut Vec<serde_json::Value>,
) -> Result<serde_json::Value> {
    socket.send(tungstenite::Message::Text(
        serde_json::json!({"id":id,"method":method,"params":params})
            .to_string()
            .into(),
    ))?;
    loop {
        let msg = socket.read()?;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(msg.to_text().unwrap_or(""))
        else {
            continue;
        };
        if value["id"].as_u64() == Some(id) {
            if !value["error"].is_null() {
                return Err(anyhow!("CDP: {}", value["error"]));
            }
            return Ok(value["result"].clone());
        }
        if value.get("method").is_some() {
            events.push(value);
        }
    }
}

pub(crate) fn language_from_timedtext_url(url: &str) -> String {
    url.split('?')
        .nth(1)
        .and_then(|query| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find(|(key, _)| *key == "lang")
                .map(|(_, value)| value.to_string())
        })
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "und".to_string())
}

fn capture_timedtext(
    socket: &mut Socket,
    events: &mut Vec<serde_json::Value>,
    pending: &mut std::collections::HashMap<String, String>,
    next_id: &mut u64,
) -> Option<(String, Vec<crate::Segment>)> {
    let batch = std::mem::take(events);
    for event in batch {
        match event["method"].as_str() {
            Some("Network.responseReceived") => {
                let url = event["params"]["response"]["url"].as_str().unwrap_or("");
                if !url.contains("timedtext") {
                    continue;
                }
                // Ignora legendas traduzidas solicitadas pelo player; queremos
                // a faixa original do vídeo.
                if crate::has_translation_param(url) {
                    continue;
                }
                let request_id = event["params"]["requestId"].as_str().unwrap_or("");
                if !request_id.is_empty() {
                    pending.insert(request_id.to_string(), url.to_string());
                }
            }
            Some("Network.loadingFinished") => {
                let request_id = event["params"]["requestId"].as_str().unwrap_or("");
                let Some(url) = pending.remove(request_id) else {
                    continue;
                };
                for attempt in 0..4 {
                    let id = *next_id;
                    *next_id += 1;
                    let Ok(result) = cdp_collect(
                        socket,
                        id,
                        "Network.getResponseBody",
                        serde_json::json!({"requestId": request_id}),
                        events,
                    ) else {
                        thread::sleep(Duration::from_millis(150));
                        continue;
                    };
                    let Some(body) = result["body"].as_str() else {
                        thread::sleep(Duration::from_millis(150));
                        continue;
                    };
                    if let Ok(segments) = crate::parse_timedtext_body(body) {
                        if !segments.is_empty() {
                            return Some((language_from_timedtext_url(&url), segments));
                        }
                    } else if std::env::var_os("YTKB_DEBUG").is_some() && attempt == 3 {
                        eprintln!("brave timedtext inválido ({} bytes): {url}", body.len());
                    }
                    thread::sleep(Duration::from_millis(150));
                }
            }
            Some("Network.loadingFailed") => {
                let request_id = event["params"]["requestId"].as_str().unwrap_or("");
                pending.remove(request_id);
            }
            _ => {}
        }
    }
    None
}

/// Abre `/watch` no Brave isolado e captura o timedtext pedido pelo próprio
/// player (com o PO token que o player gera), via `Network.getResponseBody`.
pub fn transcript(video_id: &str) -> Result<(String, Vec<crate::Segment>)> {
    crate::validate_id(video_id)?;
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    with_browser(|socket, deadline| {
        let mut events = Vec::new();
        let _ = cdp_collect(
            socket,
            1,
            "Network.enable",
            serde_json::json!({}),
            &mut events,
        );
        let _ = cdp_collect(
            socket,
            2,
            "Network.setBlockedURLs",
            serde_json::json!({"urls": BLOCKED_TRANSCRIPT_MEDIA}),
            &mut events,
        );
        cdp_collect(
            socket,
            3,
            "Network.setUserAgentOverride",
            serde_json::json!({
                "userAgent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
                "acceptLanguage": "pt-BR,pt;q=0.9,en;q=0.8"
            }),
            &mut events,
        )?;
        cdp_collect(
            socket,
            4,
            "Page.navigate",
            serde_json::json!({"url": url}),
            &mut events,
        )?;
        let mut next_id = 10u64;
        let mut last_poke = Instant::now();
        let mut pending = std::collections::HashMap::new();
        loop {
            if let Some(found) = capture_timedtext(socket, &mut events, &mut pending, &mut next_id)
            {
                return Ok(found);
            }
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "O Brave não capturou a transcrição do player (sem legenda ou bloqueado)"
                ));
            }
            if last_poke.elapsed() >= Duration::from_secs(2) {
                last_poke = Instant::now();
                next_id += 1;
                let id = next_id;
                let debug = std::env::var_os("YTKB_DEBUG").is_some();
                let expression = if debug {
                    "(()=>{const b=document.querySelector('.ytp-subtitles-button'); if(b && b.getAttribute('aria-pressed')!=='true') b.click(); const v=document.querySelector('video'); if(v){v.muted=true; if(v.paused) v.play().catch(()=>{});} return JSON.stringify({href:location.href,title:document.title,hasVideo:!!v,readyState:v?.readyState,paused:v?.paused,time:v?.currentTime,duration:v?.duration,subsBtn:!!b,pressed:b?.getAttribute('aria-pressed'),text:document.body.innerText.slice(0,260),timedtext:performance.getEntriesByType('resource').map(e=>e.name).filter(n=>n.includes('timedtext')).slice(0,3)});})()"
                } else {
                    "(()=>{const b=document.querySelector('.ytp-subtitles-button'); if(b && b.getAttribute('aria-pressed')!=='true') b.click(); const v=document.querySelector('video'); if(v){v.muted=true; if(v.paused) v.play().catch(()=>{});} return document.body.innerText.slice(0,300);})()"
                };
                let evaluation = cdp_collect(
                    socket,
                    id,
                    "Runtime.evaluate",
                    serde_json::json!({
                        "expression": expression,
                        "returnByValue": true
                    }),
                    &mut events,
                );
                if let Ok(response) = evaluation {
                    let text = response["result"]["value"].as_str().unwrap_or("");
                    if debug {
                        eprintln!("brave debug: {text}");
                    }
                    if text.contains("Sign in to confirm")
                        || text.contains("Faça login para confirmar")
                    {
                        return Err(anyhow!(
                            "O Brave pediu confirmação de login. Encerre e tente novamente sem cookies."
                        ));
                    }
                }
                if let Some(found) =
                    capture_timedtext(socket, &mut events, &mut pending, &mut next_id)
                {
                    return Ok(found);
                }
            }
            // Pequena pausa com leitura não bloqueante do socket.
            match socket.read() {
                Ok(msg) => {
                    if let Ok(value) =
                        serde_json::from_str::<serde_json::Value>(msg.to_text().unwrap_or(""))
                    {
                        if value.get("method").is_some() {
                            events.push(value);
                        }
                    }
                }
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => return Err(anyhow!("CDP: {error}")),
            }
        }
    })
}

pub fn frame(video_id: &str, seconds: f64) -> Result<Vec<u8>> {
    use base64::Engine;
    crate::validate_id(video_id)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(anyhow!("Tempo invalido"));
    }
    with_browser(|socket, deadline| {
        cdp(
            socket,
            1,
            "Emulation.setDeviceMetricsOverride",
            serde_json::json!({"width":1280,"height":720,"deviceScaleFactor":1,"mobile":false}),
        )?;
        cdp(
            socket,
            2,
            "Page.navigate",
            serde_json::json!({"url":format!("https://www.youtube.com/watch?v={video_id}&t={}", seconds as u64)}),
        )?;
        let mut id = 10u64;
        let mut black_retries = 0;
        loop {
            if Instant::now() >= deadline {
                let diagnostic = cdp(
                    socket,
                    9999,
                    "Runtime.evaluate",
                    serde_json::json!({
                        "expression": "(()=>{const v=document.querySelector('video'); return JSON.stringify({href:location.href, hasVideo:!!v, readyState:v?.readyState, duration:v?.duration, time:v?.currentTime, text:document.body.innerText.slice(0,200)});})()",
                        "returnByValue": true
                    }),
                )
                .unwrap_or_default();
                return Err(anyhow!(
                    "Player indisponivel: {}",
                    diagnostic["result"]["value"]
                        .as_str()
                        .unwrap_or("sem diagnóstico")
                ));
            }
            thread::sleep(Duration::from_secs(2));
            id += 1;
            let expression = format!(
                "(()=>{{const v=document.querySelector('video'); if(!v) return {{state:'sem-video'}}; const target={seconds}; v.muted=true; if(v.readyState<1 || !Number.isFinite(v.duration)) {{ v.play().catch(()=>{{}}); return {{state:'metadados', readyState:v.readyState}}; }} if(Math.abs(v.currentTime-target)>0.25) {{ v.pause(); v.currentTime=target; return {{state:'buscando', readyState:v.readyState}}; }} if(v.readyState<2) {{ v.play().catch(()=>{{}}); return {{state:'carregando', readyState:v.readyState}}; }} v.pause(); document.querySelectorAll('.ytp-chrome-bottom,.ytp-chrome-top,.ytp-gradient-bottom,.ytp-gradient-top,.ytp-pause-overlay,.ytp-watermark').forEach(e=>e.style.visibility='hidden'); const r=v.getBoundingClientRect(); if(r.width<1 || r.height<1) return {{state:'sem-area'}}; return {{x:r.x,y:r.y,width:r.width,height:r.height,time:v.currentTime}};}})()"
            );
            let response = cdp(
                socket,
                id,
                "Runtime.evaluate",
                serde_json::json!({"expression":expression,"returnByValue":true}),
            )?;
            let rect = &response["result"]["value"];
            if rect["width"].as_f64().unwrap_or(0.0) < 1.0 {
                continue;
            }
            let shot = cdp(
                socket,
                id + 1000,
                "Page.captureScreenshot",
                serde_json::json!({"format":"png","captureBeyondViewport":false,"clip":{"x":rect["x"],"y":rect["y"],"width":rect["width"],"height":rect["height"],"scale":1}}),
            )?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(shot["data"].as_str().context("Captura vazia")?)?;
            let image = image::load_from_memory(&bytes)?.to_rgb8();
            if image.pixels().all(|p| p.0.iter().all(|c| *c < 3)) && black_retries < 2 {
                black_retries += 1;
                continue;
            }
            return Ok(bytes);
        }
    })
}
fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
#[cfg(test)]
mod tests {
    #[test]
    fn encode_query() {
        assert_eq!(super::url_encode("olá &"), "ol%C3%A1%20%26");
    }

    #[test]
    fn encode_query_preserves_unreserved() {
        assert_eq!(super::url_encode("aZ0-._~"), "aZ0-._~");
    }

    #[test]
    fn encode_query_handles_spaces_and_symbols() {
        assert_eq!(super::url_encode("a b+c/d"), "a%20b%2Bc%2Fd");
    }
}

#[test]
#[ignore]
fn real_brave_search() {
    let result = search("rust language").unwrap();
    assert!(!result.is_empty());
}
#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Job {
    fn attach(child: &Child) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{Foundation::CloseHandle, System::JobObjects::*};
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as _,
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0
            {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(error.into());
            }
            Ok(Self(job))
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
#[cfg(test)]
mod cleanup_tests {
    use super::*;
    #[test]
    fn removes_only_marked_profiles() {
        let root = tempfile::tempdir().unwrap();
        let owned = root.path().join("ytkb-brave-owned");
        let foreign = root.path().join("ytkb-brave-foreign");
        let unrelated = root.path().join("other");
        for dir in [&owned, &foreign, &unrelated] {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::write(owned.join(".ytkb-owned"), PROFILE_MARKER).unwrap();
        std::fs::write(foreign.join(".ytkb-owned"), b"unknown").unwrap();
        std::fs::write(unrelated.join(".ytkb-owned"), PROFILE_MARKER).unwrap();
        cleanup_profiles(root.path()).unwrap();
        assert!(!owned.exists());
        assert!(foreign.exists());
        assert!(unrelated.exists());
    }

    #[test]
    fn cleanup_ignores_prefixed_file_and_plain_dir() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("ytkb-brave-file");
        std::fs::write(&file, "x").unwrap();
        let plain = root.path().join("ytkb-brave-plain");
        std::fs::create_dir(&plain).unwrap();
        let no_marker = root.path().join("ytkb-brave-nomarker");
        std::fs::create_dir(&no_marker).unwrap();
        cleanup_profiles(root.path()).unwrap();
        assert!(file.exists());
        assert!(plain.exists());
        assert!(no_marker.exists());
    }

    #[test]
    fn cleanup_removes_marked_directory_with_contents() {
        let root = tempfile::tempdir().unwrap();
        let owned = root.path().join("ytkb-brave-full");
        std::fs::create_dir_all(owned.join("Default")).unwrap();
        std::fs::write(owned.join(".ytkb-owned"), PROFILE_MARKER).unwrap();
        std::fs::write(owned.join("Default/History"), b"temp").unwrap();
        cleanup_profiles(root.path()).unwrap();
        assert!(!owned.exists());
    }

    #[test]
    fn browser_path_prefers_env_then_legacy_then_first_existing_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let chrome = dir.path().join("chrome");
        let missing = dir.path().join("brave-missing");
        std::fs::write(&chrome, b"").unwrap();

        let p = find_browser_in_candidates(
            Some(std::ffi::OsString::from("/custom/browser")),
            Some(std::ffi::OsString::from("/legacy/brave")),
            [missing.clone(), chrome.clone()],
        )
        .unwrap();
        assert_eq!(p, std::path::PathBuf::from("/custom/browser"));

        let p = find_browser_in_candidates(
            None,
            Some(std::ffi::OsString::from("/legacy/brave")),
            [missing.clone(), chrome.clone()],
        )
        .unwrap();
        assert_eq!(p, std::path::PathBuf::from("/legacy/brave"));

        let p = find_browser_in_candidates(None, None, [missing.clone(), chrome.clone()]).unwrap();
        assert_eq!(p, chrome);

        assert!(find_browser_in_candidates(None, None, [missing]).is_err());
    }
}
#[test]
#[ignore]
fn real_frame() {
    let png = frame("jNQXAC9IVRw", 5.0).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(png.len() > 10000);
}
#[test]
#[ignore]
fn real_brave_transcript() {
    let (language, segments) = transcript("jNQXAC9IVRw").unwrap();
    assert!(!language.is_empty());
    assert!(!segments.is_empty());
}
