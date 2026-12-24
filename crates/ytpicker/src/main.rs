#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use tauri::Manager;

struct Inner {
    request: Value,
    session: String,
    request_path: Option<PathBuf>,
    progress_path: Option<PathBuf>,
}

struct AppState {
    inner: Mutex<Inner>,
    responded: AtomicBool,
    selftest: bool,
    root: PathBuf,
    app_state_path: PathBuf,
}

type ProfileState = Mutex<Option<Profile>>;

fn support_root() -> PathBuf {
    std::env::var_os("YTKB_SUPPORT_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_dir().map(|p| p.join("YTKB")))
        .unwrap_or_else(|| std::env::temp_dir().join("YTKB"))
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(false)
}

fn write_json_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn write_value(path: &Path, value: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    write_json_atomic(path, &bytes)
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Extrai o identificador de sessão de `ytpicker://session/<id>`, de um id
/// simples ou de um arquivo JSON de pedido.
fn parse_session_target(arg: &str) -> Option<String> {
    let arg = arg.trim();
    if let Some(rest) = arg.strip_prefix("ytpicker://") {
        let rest = rest.trim_end_matches('/');
        let id = rest.strip_prefix("session/")?;
        let id = id.split(['?', '#', '/']).next().unwrap_or(id).trim();
        return valid_session_id(id).then(|| id.to_owned());
    }
    if arg.ends_with(".json") {
        let value = read_json(Path::new(arg))?;
        let id = value
            .get("id")
            .or_else(|| value.get("session"))
            .and_then(Value::as_str)?;
        return valid_session_id(id).then(|| id.to_owned());
    }
    valid_session_id(arg).then(|| arg.to_owned())
}

fn response_state(status: &str) -> &'static str {
    match status {
        "sent" => "sent",
        "more" | "moreRequest" => "moreRequest",
        _ => "dismissed",
    }
}

/// Monta o conteúdo atualizado do pedido para a CLI.
fn build_state_update(original: &Value, response: &Value) -> Value {
    let status = response
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("dismissed");
    let mut updated = original.clone();
    updated["state"] = json!(response_state(status));
    updated["status"] = json!(status);
    match response_state(status) {
        "sent" => {
            updated["videos"] = response.get("videos").cloned().unwrap_or_else(|| json!([]));
            updated["discarded"] = response
                .get("discarded")
                .cloned()
                .unwrap_or_else(|| json!([]));
        }
        "moreRequest" => {
            if let Some(action) = response.get("action") {
                updated["action"] = action.clone();
            }
            if let Some(message) = response.get("message") {
                updated["more_message"] = message.clone();
            }
        }
        _ => {}
    }
    updated
}

fn focus_existing_window() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
        };
        let title: Vec<u16> = "YTPicker".encode_utf16().chain(Some(0)).collect();
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

/// Garante uma única instância. Ao abrir uma segunda vez, grava o destino em
/// um arquivo de repasse para que a janela já aberta carregue a sessão.
fn acquire_single_instance(target: Option<&str>) -> bool {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = std::ffi::OsStr::new("Local\\YTPickerSingleInstance")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Some(id) = target.and_then(parse_session_target) {
                let forward = std::env::temp_dir().join("ytpicker-forward.json");
                let _ = write_value(&forward, &json!({"session": id}));
            }
            focus_existing_window();
            return false;
        }
        true
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        true
    }
}

#[cfg(windows)]
fn remove_dir_with_retry(path: &Path, attempts: u32) -> std::io::Result<()> {
    let mut last = None;
    for attempt in 0..attempts.max(1) {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last = Some(error);
                if attempt + 1 < attempts {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("Falha ao remover perfil temporário")))
}

#[cfg(not(windows))]
fn remove_dir_with_retry(path: &Path, _attempts: u32) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

struct Profile {
    dir: Option<tempfile::TempDir>,
    lock: Option<fs::File>,
    lock_path: PathBuf,
}

static PROFILE_SCAN: Mutex<()> = Mutex::new(());

impl Profile {
    fn new() -> std::io::Result<Self> {
        use fs2::FileExt;
        // Serializa a varredura dentro do processo; entre processos, cada
        // perfil tem seu próprio lock de arquivo.
        let _scan_guard = PROFILE_SCAN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = std::env::temp_dir();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("ytpicker-webview-")
            {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            let marker = entry.path().join(".ytpicker-owned");
            let Ok(mm) = fs::symlink_metadata(&marker) else {
                continue;
            };
            if !mm.is_file() || mm.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if mm.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            if fs::read(marker)? != b"ytpicker temporary webview profile v1" {
                continue;
            }
            let lock_path = entry.path().with_extension("lock");
            let candidate = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(&lock_path)?;
            if candidate.try_lock_exclusive().is_err() {
                continue;
            }
            let _ = remove_dir_with_retry(&entry.path(), 5);
            drop(candidate);
            let _ = fs::remove_file(lock_path);
        }
        let dir = tempfile::Builder::new()
            .prefix("ytpicker-webview-")
            .tempdir_in(&root)?;
        let lock_path = dir.path().with_extension("lock");
        let lock = fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        lock.lock_exclusive()?;
        fs::write(
            dir.path().join(".ytpicker-owned"),
            b"ytpicker temporary webview profile v1",
        )?;
        Ok(Self {
            dir: Some(dir),
            lock: Some(lock),
            lock_path,
        })
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        self.lock.take();
        if let Some(dir) = self.dir.take() {
            let path = dir.keep();
            let _ = remove_dir_with_retry(&path, 50);
        }
        let _ = fs::remove_file(&self.lock_path);
    }
}

fn default_request(id: &str) -> Value {
    json!({
        "id": id,
        "session": id,
        "state": "waiting",
        "videos": [],
        "scores": {},
        "score_reasons": {},
        "history": [],
    })
}

fn demo_thumb(label: &str, bg: &str) -> String {
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='320' height='180'><rect width='320' height='180' fill='{bg}'/><circle cx='270' cy='50' r='42' fill='rgba(255,255,255,0.16)'/><text x='18' y='108' fill='white' font-family='sans-serif' font-size='28' font-weight='700'>{label}</text></svg>"
    );
    let encoded = svg
        .replace('%', "%25")
        .replace('#', "%23")
        .replace(' ', "%20")
        .replace('<', "%3C")
        .replace('>', "%3E")
        .replace('"', "%22");
    format!("data:image/svg+xml;utf8,{encoded}")
}

/// Dados locais usados pelo autoteste (`YTPICKER_SELFTEST=1`). Não acessa rede.
fn selftest_request() -> Value {
    let specs = [
        (
            "dQw4w9WgXcQ",
            "Como funciona a busca vetorial na prática",
            "Laboratório Aplicado",
            "18:42",
            "há 2 semanas",
            "pt",
            "youtube",
            "125 mil visualizações",
            0.93,
            "Explica passo a passo com exemplos",
            "00:00 Introdução\n03:10 Índices\n11:40 Consultas",
            "rgb(46,92,168)",
            "Busca vetorial",
        ),
        (
            "jNQXAC9IVRw",
            "RAG em produção: erros comuns e como evitar",
            "Engenharia de Dados BR",
            "24:10",
            "há 1 mês",
            "pt",
            "brave",
            "48 mil visualizações",
            0.81,
            "Foco em falhas reais de produção",
            "00:00 Abertura\n02:05 Ranking\n15:30 Avaliação",
            "rgb(38,120,98)",
            "RAG em produção",
        ),
        (
            "9bZkp7q19f0",
            "Embeddings e bancos vetoriais em 15 minutos",
            "Dev Relâmpago",
            "15:03",
            "há 3 meses",
            "pt",
            "youtube",
            "302 mil visualizações",
            0.66,
            "Panorama introdutório",
            "00:00 Começo\n07:20 Comparação",
            "rgb(128,74,160)",
            "Embeddings",
        ),
        (
            "kJQP7kiw5Fk",
            "Avaliando um sistema de recomendação",
            "Dados em Foco",
            "31:27",
            "há 5 dias",
            "en",
            "youtube",
            "91 mil visualizações",
            0.42,
            "Mais teórico do que prático",
            "",
            "rgb(160,92,42)",
            "Avaliação",
        ),
        (
            "M7lc1UVf-VE",
            "Ingestão de dados: do zero ao pipeline",
            "Pipeline Diário",
            "42:15",
            "há 1 ano",
            "pt",
            "brave",
            "17 mil visualizações",
            0.18,
            "Pouco relacionado à pergunta",
            "",
            "rgb(76,86,112)",
            "Ingestão",
        ),
        (
            "oHg5SJYRHA0",
            "Música para programar sem distração",
            "Lo-fi Sessions",
            "1:02:10",
            "há 2 anos",
            "pt",
            "youtube",
            "1,2 mi visualizações",
            0.01,
            "pouca relação",
            "",
            "rgb(110,64,64)",
            "Lo-fi",
        ),
    ];
    let videos: Vec<Value> = specs
        .iter()
        .enumerate()
        .map(
            |(
                index,
                (id, title, channel, duration, published, language, origin, views, _, _, _, bg, label),
            )| {
                json!({
                    "id": id,
                    "title": title,
                    "channel": channel,
                    "duration": duration,
                    "url": format!("https://www.youtube.com/watch?v={id}"),
                    "thumbnail": demo_thumb(label, bg),
                    "published": published,
                    "publishedAt": format!("2025-0{}-{:02}T12:00:00-08:00", (index % 9) + 1, 10 + index),
                    "description": format!("{title}\n\nUma explicação prática com exemplos, referências e um roteiro detalhado.\n\nLinks:\nhttps://example.org/material"),
                    "language": language,
                    "origin": origin,
                    "views": views,
                    "storyboard": "https://i.ytimg.com/sb/demo/L$L/$N.jpg|160#90#100#5#5#2000#M$M#sig",
                    "chapters": [
                        {"start": 0.0, "title": "Introdução"},
                        {"start": 130.0, "title": "Ideia principal"},
                        {"start": 420.0, "title": "Conclusão"}
                    ]
                })
            },
        )
        .collect();
    let mut scores = serde_json::Map::new();
    let mut reasons = serde_json::Map::new();
    for (id, _, _, _, _, _, _, _, score, reason, _, _, _) in specs {
        scores.insert(id.to_string(), json!(score));
        reasons.insert(id.to_string(), json!(reason));
    }
    let segments = json!([
        {"start": 0.0, "duration": 4.0, "text": "Neste vídeo vamos entender como a busca vetorial funciona na prática."},
        {"start": 4.0, "duration": 5.0, "text": "Primeiro, transformamos cada trecho em um vetor de números."},
        {"start": 9.0, "duration": 6.0, "text": "Depois comparamos a pergunta com os vetores usando similaridade de cosseno."},
        {"start": 15.0, "duration": 5.0, "text": "No final, os resultados mais próximos são apresentados ao usuário."}
    ]);
    let comments = json!([
        {"author": "Ana", "likes": "120", "text": "Excelente explicação, ajudou bastante!"},
        {"author": "Bruno", "likes": "34", "text": "Seria bom um exemplo com banco vetorial real."}
    ]);
    let mut transcripts = serde_json::Map::new();
    transcripts.insert("dQw4w9WgXcQ".to_string(), segments.clone());
    transcripts.insert("jNQXAC9IVRw".to_string(), segments);
    let mut videos_with_comments = videos;
    videos_with_comments[0]["comments"] = comments.clone();
    videos_with_comments[1]["comments"] = comments;
    json!({
        "id": "selftest",
        "session": "selftest",
        "state": "waiting",
        "message": "Selecione os vídeos que devem ir para a pesquisa",
        "query": "como funciona busca vetorial e RAG na prática",
        "queries": [
            "como funciona busca vetorial",
            "RAG em produção erros comuns",
            "avaliação de sistemas de recomendação"
        ],
        "videos": videos_with_comments,
        "scores": scores,
        "score_reasons": reasons,
        "transcripts": transcripts,
        "warnings": ["O YouTube pediu verificação durante a busca."],
        "history": [
            {"id": "selftest", "query": "como funciona busca vetorial e RAG na prática", "count": 6, "created_at": crate::iso_now()},
            {"id": "anterior-1", "query": "fine-tuning de modelos pequenos", "count": 8, "created_at": "2024-01-10T10:00:00.000Z"}
        ]
    })
}

fn iso_now() -> String {
    // Evita dependência extra: usa a data atual aproximada do sistema em UTC.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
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
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn load_request_for(root: &Path, target: &str) -> Inner {
    let trimmed = target.trim();
    if trimmed.ends_with(".json") && Path::new(trimmed).is_file() {
        let path = PathBuf::from(trimmed);
        let value = read_json(&path).unwrap_or_else(|| default_request(""));
        let session = value
            .get("id")
            .or_else(|| value.get("session"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let progress_path = valid_session_id(&session).then(|| {
            root.join("requests")
                .join(format!("{session}.progress.json"))
        });
        return Inner {
            request: value,
            session,
            request_path: Some(path),
            progress_path,
        };
    }
    if let Some(id) = parse_session_target(trimmed) {
        let request_path = root.join("requests").join(format!("{id}.json"));
        let progress_path = root.join("requests").join(format!("{id}.progress.json"));
        let value = read_json(&request_path).unwrap_or_else(|| default_request(&id));
        return Inner {
            request: value,
            session: id,
            request_path: Some(request_path),
            progress_path: Some(progress_path),
        };
    }
    Inner {
        request: default_request(""),
        session: String::new(),
        request_path: None,
        progress_path: None,
    }
}

fn newest_waiting_request(root: &Path) -> Option<String> {
    let dir = root.join("requests");
    let mut candidates: Vec<(std::time::SystemTime, String)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_owned();
            if !name.ends_with(".json") || name.ends_with(".progress.json") {
                return None;
            }
            let id = name.strip_suffix(".json")?.to_owned();
            if !valid_session_id(&id) {
                return None;
            }
            let value = read_json(&path)?;
            if value.get("state").and_then(Value::as_str) != Some("waiting") {
                return None;
            }
            let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
            Some((modified, id))
        })
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, id)| id)
}

fn write_app_state(state: &AppState, session: &str) {
    if state.selftest || session.is_empty() {
        return;
    }
    let _ = write_value(
        &state.app_state_path,
        &json!({"pid": std::process::id(), "session": session}),
    );
}

fn remove_app_state(state: &AppState) {
    if state.selftest {
        return;
    }
    if let Some(value) = read_json(&state.app_state_path) {
        if value.get("pid").and_then(Value::as_u64) == Some(std::process::id() as u64) {
            let _ = fs::remove_file(&state.app_state_path);
        }
    }
}

fn dismiss_if_waiting(inner: &Inner) {
    let Some(path) = &inner.request_path else {
        return;
    };
    let Some(mut current) = read_json(path) else {
        return;
    };
    if current.get("state").and_then(Value::as_str) == Some("waiting") {
        current["state"] = json!("dismissed");
        current["status"] = json!("dismissed");
        let _ = write_value(path, &current);
    }
}

#[tauri::command]
fn request(state: tauri::State<'_, AppState>) -> Option<Value> {
    let inner = state.inner.lock().ok()?;
    let mut value = inner.request.clone();
    if state.selftest {
        value["selftest"] = json!(true);
        value["id"] = json!("selftest");
    }
    Some(value)
}

#[tauri::command]
fn progress(state: tauri::State<'_, AppState>) -> Option<Value> {
    let inner = state.inner.lock().ok()?;
    let path = inner.progress_path.as_ref()?;
    read_json(path)
}

#[tauri::command]
fn save_progress(state: tauri::State<'_, AppState>, choices: Value) -> Result<(), String> {
    let inner = state.inner.lock().map_err(|e| e.to_string())?;
    let Some(path) = inner.progress_path.as_ref() else {
        return Ok(());
    };
    let already_responded = state.responded.load(Ordering::Acquire);
    if already_responded
        && !path.exists()
        && inner.request_path.as_deref().is_none_or(|p| !p.exists())
    {
        return Ok(());
    }
    write_value(path, &choices).map_err(|e| e.to_string())
}

#[tauri::command]
fn respond(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    response: Value,
) -> Result<(), String> {
    if state.selftest {
        return Ok(());
    }
    let status = response
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("dismissed");
    let was_responded = state.responded.load(Ordering::Acquire);
    {
        let inner = state.inner.lock().map_err(|e| e.to_string())?;
        if let Some(path) = inner.request_path.as_ref() {
            // Depois que a CLI já entregou a resposta e removeu o pedido, um
            // "Reabrir escolha" seguido de novo envio recria o pedido com o
            // estado `sent`. Fechar/dispensar depois de reabrir não deixa
            // arquivo órfão para a próxima chamada de `ytkb pick`.
            let exists = path.exists();
            if exists || !was_responded || status == "sent" {
                let updated = build_state_update(&inner.request, &response);
                write_value(path, &updated).map_err(|e| e.to_string())?;
            }
        }
    }
    state.responded.store(true, Ordering::Release);
    if status != "sent" {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.close();
            }
        });
    }
    Ok(())
}

#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("Link inválido".to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let operate: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(Some(0))
            .collect();
        let target: Vec<u16> = std::ffi::OsStr::new(trimmed)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operate.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) > 32 {
            Ok(())
        } else {
            Err("Não foi possível abrir o navegador".to_string())
        }
    }
    #[cfg(target_os = "macos")]
    {
        return std::process::Command::new("open")
            .arg(trimmed)
            .status()
            .map_err(|e| format!("Não foi possível abrir o navegador: {e}"))
            .and_then(|s| {
                if s.success() {
                    Ok(())
                } else {
                    Err("Não foi possível abrir o navegador".to_string())
                }
            });
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        return std::process::Command::new("xdg-open")
            .arg(trimmed)
            .status()
            .map_err(|e| format!("Não foi possível abrir o navegador: {e}"))
            .and_then(|s| {
                if s.success() {
                    Ok(())
                } else {
                    Err("Não foi possível abrir o navegador".to_string())
                }
            });
    }
}

#[tauri::command]
fn take_forward(state: tauri::State<'_, AppState>) -> Option<Value> {
    if state.selftest {
        return None;
    }
    let forward = std::env::temp_dir().join("ytpicker-forward.json");
    let value = read_json(&forward)?;
    let _ = fs::remove_file(&forward);
    let id = value.get("session").and_then(Value::as_str)?;
    if !valid_session_id(id) {
        return None;
    }
    let mut inner = state.inner.lock().ok()?;
    if inner.session == id {
        return None;
    }
    let previous_responded = state.responded.swap(false, Ordering::AcqRel);
    if !previous_responded {
        dismiss_if_waiting(&inner);
    }
    let request_path = state.root.join("requests").join(format!("{id}.json"));
    let progress_path = state
        .root
        .join("requests")
        .join(format!("{id}.progress.json"));
    let request = read_json(&request_path).unwrap_or_else(|| default_request(id));
    inner.session = id.to_owned();
    inner.request = request.clone();
    inner.request_path = Some(request_path);
    inner.progress_path = Some(progress_path);
    write_app_state(&state, id);
    let mut payload = request;
    payload["id"] = json!(id);
    Some(payload)
}

#[tauri::command]
async fn ask_claude(prompt: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        // Confirma que `claude` está no PATH antes de chamar o cmd /c.
        let mut probe = Command::new("cmd");
        probe
            .args(["/C", "where", "claude"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        probe.creation_flags(0x0800_0000);
        match probe.status() {
            Ok(status) if status.success() => {}
            _ => return Err("Claude CLI não encontrado no PATH".to_string()),
        }

        let mut command = Command::new("cmd");
        command
            .args(["/C", "claude", "-p"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("Claude CLI não encontrado no PATH".to_string());
            }
            Err(error) => return Err(error.to_string()),
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(prompt.as_bytes());
        }
        match child.wait_with_output() {
            Ok(output) if output.status.success() => {
                let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if text.is_empty() {
                    Err("Claude não retornou resposta.".into())
                } else {
                    Ok(text)
                }
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                let message = if stderr.is_empty() { stdout } else { stderr };
                if message.is_empty() {
                    Err(format!("Claude encerrou com {}", output.status))
                } else {
                    Err(message)
                }
            }
            Err(error) => Err(error.to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(windows)]
fn capture_window_png(hwnd: *mut std::ffi::c_void, path: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetWindowDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(hwnd: *mut std::ffi::c_void, hdc: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return Err("Não foi possível obter as dimensões da janela".into());
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width <= 0 || height <= 0 {
            return Err("Janela sem área visível para captura".into());
        }
        let window_dc = GetWindowDC(hwnd);
        if window_dc.is_null() {
            return Err("DC da janela indisponível".into());
        }
        let memory_dc = CreateCompatibleDC(window_dc);
        let bitmap = CreateCompatibleBitmap(window_dc, width, height);
        if memory_dc.is_null() || bitmap.is_null() {
            ReleaseDC(hwnd, window_dc);
            return Err("Falha ao preparar captura da janela".into());
        }
        let old = SelectObject(memory_dc, bitmap);
        let mut printed = PrintWindow(hwnd, memory_dc, 2);
        if printed == 0 {
            printed = PrintWindow(hwnd, memory_dc, 0);
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..std::mem::zeroed()
        };
        let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
        let lines = GetDIBits(
            memory_dc,
            bitmap,
            0,
            height as u32,
            buffer.as_mut_ptr() as *mut _,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        SelectObject(memory_dc, old);
        DeleteObject(bitmap);
        DeleteDC(memory_dc);
        ReleaseDC(hwnd, window_dc);
        if printed == 0 || lines == 0 {
            return Err("PrintWindow não capturou a janela".into());
        }
        let mut rgba = Vec::with_capacity(buffer.len());
        for chunk in buffer.as_chunks::<4>().0 {
            rgba.push(chunk[2]);
            rgba.push(chunk[1]);
            rgba.push(chunk[0]);
            rgba.push(255);
        }
        let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or_else(|| "Buffer de captura inválido".to_string())?;
        image
            .save(path)
            .map_err(|error| format!("Falha ao salvar captura: {error}"))
    }
}

#[cfg(not(windows))]
fn capture_window_png(_hwnd: *mut std::ffi::c_void, _path: &Path) -> Result<(), String> {
    Err("Captura de janela disponível apenas no Windows".into())
}

#[tauri::command]
fn selftest_capture(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<String, String> {
    if !state.selftest {
        return Err("Modo de autoteste não está ativo".into());
    }
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Nome de passo inválido".into());
    }
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "Janela principal ausente".to_string())?;
    #[cfg(windows)]
    {
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0;
        std::thread::sleep(std::time::Duration::from_millis(180));
        let path = std::env::temp_dir().join(format!("ytp-{name}.png"));
        capture_window_png(hwnd, &path)?;
        return Ok(path.to_string_lossy().into_owned());
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        Err("Captura de janela disponível apenas no Windows".into())
    }
}

#[tauri::command]
fn selftest_done(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(120));
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.close();
        }
    });
}

fn main() {
    let selftest = env_flag("YTPICKER_SELFTEST");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let target = args.first().cloned();
    if !selftest && !acquire_single_instance(target.as_deref()) {
        return;
    }
    let root = support_root();
    let inner = if selftest {
        Inner {
            request: selftest_request(),
            session: "selftest".into(),
            request_path: None,
            progress_path: None,
        }
    } else if let Some(target) = target.as_deref() {
        load_request_for(&root, target)
    } else if let Some(id) = newest_waiting_request(&root) {
        load_request_for(&root, &id)
    } else {
        load_request_for(&root, "")
    };
    let initial_session = inner.session.clone();
    let app_state = AppState {
        inner: Mutex::new(inner),
        responded: AtomicBool::new(false),
        selftest,
        root: root.clone(),
        app_state_path: root.join("state").join("app.json"),
    };
    write_app_state(&app_state, &initial_session);

    let webview_profile = Profile::new().expect("Falha ao criar perfil temporario do seletor");
    std::env::set_var(
        "WEBVIEW2_USER_DATA_FOLDER",
        webview_profile.dir.as_ref().unwrap().path(),
    );

    let app = tauri::Builder::default()
        .manage(app_state)
        .manage(ProfileState::new(Some(webview_profile)))
        .invoke_handler(tauri::generate_handler![
            request,
            progress,
            save_progress,
            respond,
            take_forward,
            open_external,
            ask_claude,
            selftest_capture,
            selftest_done
        ])
        .build(tauri::generate_context!())
        .expect("Falha ao abrir YTPicker");
    app.run(move |app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<ProfileState>() {
                if let Ok(mut guard) = state.lock() {
                    let profile = guard.take();
                    drop(guard);
                    drop(profile);
                }
            }
            if let Some(app_state) = app_handle.try_state::<AppState>() {
                if !app_state.selftest {
                    if !app_state.responded.load(Ordering::Acquire) {
                        if let Ok(inner) = app_state.inner.lock() {
                            dismiss_if_waiting(&inner);
                        }
                    }
                    remove_app_state(&app_state);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_external_rejects_non_http_links() {
        assert!(open_external("file:///C:/Windows/win.ini".into()).is_err());
        assert!(open_external("javascript:alert(1)".into()).is_err());
        assert!(open_external("".into()).is_err());
    }

    #[test]
    fn selftest_request_has_ui_fixtures_and_iso_dates() {
        let request = selftest_request();
        assert_eq!(request["videos"].as_array().unwrap().len(), 6);
        assert_eq!(request["scores"]["dQw4w9WgXcQ"], 0.93);
        assert!(request["transcripts"]["dQw4w9WgXcQ"].is_array());
        assert!(request["videos"][0]["comments"].is_array());
        assert_eq!(
            request["videos"][0]["publishedAt"],
            "2025-01-10T12:00:00-08:00"
        );
        assert!(request["videos"][0]["storyboard"]
            .as_str()
            .unwrap()
            .starts_with("https://i.ytimg.com/"));
        assert!(request["history"][0]["created_at"]
            .as_str()
            .unwrap()
            .contains('T'));
    }

    #[test]
    fn state_update_handles_sent_and_reopen_semantics() {
        let original = json!({"id": "s1", "state": "waiting"});
        let sent = build_state_update(
            &original,
            &json!({
                "status": "sent",
                "videos": [{"id": "abc", "priority": true, "note": "primeiro"}],
                "discarded": ["xyz"]
            }),
        );
        assert_eq!(sent["state"], "sent");
        assert_eq!(sent["videos"][0]["note"], "primeiro");
        assert_eq!(sent["discarded"][0], "xyz");
        let reopened = build_state_update(&original, &json!({"status": "dismissed"}));
        assert_eq!(reopened["state"], "dismissed");
        assert!(original.get("discarded").is_none());
    }

    #[test]
    fn active_profile_is_not_removed_and_stale_profile_is_cleaned() {
        let first = Profile::new().unwrap();
        let path = first.dir.as_ref().unwrap().path().to_owned();
        let second = Profile::new().unwrap();
        assert!(path.exists());
        drop(second);
        drop(first);
        assert!(!path.exists());
        let stale = tempfile::Builder::new()
            .prefix("ytpicker-webview-")
            .tempdir()
            .unwrap()
            .keep();
        fs::write(
            stale.join(".ytpicker-owned"),
            b"ytpicker temporary webview profile v1",
        )
        .unwrap();
        let third = Profile::new().unwrap();
        assert!(!stale.exists());
        drop(third);
    }

    #[test]
    fn remove_dir_with_retry_ignores_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        remove_dir_with_retry(&dir.path().join("nao-existe"), 2).unwrap();
    }

    #[test]
    fn remove_dir_with_retry_removes_nested_tree() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b/c");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("file"), b"x").unwrap();
        remove_dir_with_retry(&dir.path().join("a"), 2).unwrap();
        assert!(!dir.path().join("a").exists());
    }

    #[test]
    fn profile_creates_marker_and_lock_file() {
        let profile = Profile::new().unwrap();
        let path = profile.dir.as_ref().unwrap().path().to_owned();
        let lock_path = profile.lock_path.clone();
        assert_eq!(
            fs::read(path.join(".ytpicker-owned")).unwrap(),
            b"ytpicker temporary webview profile v1"
        );
        assert!(lock_path.exists());
        drop(profile);
        assert!(!path.exists());
        assert!(!lock_path.exists());
    }

    #[test]
    fn write_json_atomic_replaces_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.json");
        write_json_atomic(&path, br#"{"a":1}"#).unwrap();
        write_json_atomic(&path, br#"{"a":2}"#).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"a":2}"#);
        assert!(!dir.path().join("out.tmp").exists());
    }

    #[test]
    fn parse_session_target_reads_protocol_url() {
        assert_eq!(
            parse_session_target("ytpicker://session/1730000000000").as_deref(),
            Some("1730000000000")
        );
        assert_eq!(
            parse_session_target("ytpicker://session/abc-1/").as_deref(),
            Some("abc-1")
        );
    }

    #[test]
    fn parse_session_target_rejects_invalid_values() {
        assert_eq!(parse_session_target("ytpicker://session/../x"), None);
        assert_eq!(parse_session_target("ytpicker://session/"), None);
        assert_eq!(parse_session_target("sessao com espaco"), None);
        assert_eq!(parse_session_target("ytpicker://settings/abc"), None);
    }

    #[test]
    fn parse_session_target_reads_request_file_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("req.json");
        fs::write(&path, r#"{"id":"sessao-7","session":"sessao-7"}"#).unwrap();
        assert_eq!(
            parse_session_target(&path.to_string_lossy()).as_deref(),
            Some("sessao-7")
        );
    }

    #[test]
    fn response_state_maps_more_and_dismissed() {
        assert_eq!(response_state("sent"), "sent");
        assert_eq!(response_state("more"), "moreRequest");
        assert_eq!(response_state("moreRequest"), "moreRequest");
        assert_eq!(response_state("dismissed"), "dismissed");
        assert_eq!(response_state("outro"), "dismissed");
    }

    #[test]
    fn build_state_update_marks_sent_with_choices() {
        let original = json!({"id":"s1","state":"waiting","videos":[{"id":"a"},{"id":"b"}]});
        let response = json!({
            "status":"sent",
            "videos":[{"id":"b","priority":true,"note":"sim"}],
            "discarded":["a"]
        });
        let updated = build_state_update(&original, &response);
        assert_eq!(updated["state"], "sent");
        assert_eq!(updated["videos"][0]["id"], "b");
        assert_eq!(updated["discarded"][0], "a");
        assert_eq!(updated["id"], "s1");
    }

    #[test]
    fn build_state_update_marks_more_with_action() {
        let original = json!({"id":"s1","state":"waiting","videos":[]});
        let updated = build_state_update(&original, &json!({"status":"more","action":"brave"}));
        assert_eq!(updated["state"], "moreRequest");
        assert_eq!(updated["action"], "brave");
        assert_eq!(updated["videos"], json!([]));
    }

    #[test]
    fn build_state_update_does_not_mutate_original() {
        let original = json!({"id":"s1","state":"waiting","videos":[]});
        let _ = build_state_update(&original, &json!({"status":"dismissed"}));
        assert_eq!(original["state"], "waiting");
    }

    #[test]
    fn load_request_for_builds_paths_from_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let inner = load_request_for(dir.path(), "ytpicker://session/s1");
        assert_eq!(inner.session, "s1");
        assert_eq!(
            inner.request_path.unwrap(),
            dir.path().join("requests/s1.json")
        );
        assert_eq!(
            inner.progress_path.unwrap(),
            dir.path().join("requests/s1.progress.json")
        );
    }

    #[test]
    fn newest_waiting_request_ignores_progress_and_non_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let requests = dir.path().join("requests");
        fs::create_dir_all(&requests).unwrap();
        fs::write(requests.join("a.json"), r#"{"id":"a","state":"sent"}"#).unwrap();
        fs::write(requests.join("b.json"), r#"{"id":"b","state":"waiting"}"#).unwrap();
        fs::write(
            requests.join("b.progress.json"),
            r#"{"id":"c","state":"waiting"}"#,
        )
        .unwrap();
        assert_eq!(newest_waiting_request(dir.path()).as_deref(), Some("b"));
    }

    #[test]
    fn dismiss_if_waiting_updates_state_but_keeps_other_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("requests/s1.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"id":"s1","state":"waiting","videos":[]}"#).unwrap();
        let inner = Inner {
            request: json!({}),
            session: "s1".into(),
            request_path: Some(path.clone()),
            progress_path: None,
        };
        dismiss_if_waiting(&inner);
        let value = read_json(&path).unwrap();
        assert_eq!(value["state"], "dismissed");
        let sent_path = dir.path().join("requests/s2.json");
        fs::write(&sent_path, r#"{"id":"s2","state":"sent","videos":[]}"#).unwrap();
        let inner2 = Inner {
            request: json!({}),
            session: "s2".into(),
            request_path: Some(sent_path.clone()),
            progress_path: None,
        };
        dismiss_if_waiting(&inner2);
        assert_eq!(read_json(&sent_path).unwrap()["state"], "sent");
    }
}
