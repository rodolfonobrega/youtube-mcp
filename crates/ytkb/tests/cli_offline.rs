use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

#[test]
fn mcp_reports_version_and_explains_reached_explore_limit() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let mut child = Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}})).unwrap();
    writeln!(stdin, "{}", serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"youtube_explore","arguments":{"session":"s1","limit":1}}})).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines: Vec<serde_json::Value> = String::from_utf8(output.stdout).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(lines[0]["result"]["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
    let result = &lines[1]["result"]["structuredContent"];
    assert_eq!(result["calls"], 0);
    assert_eq!(result["reason"], "limit_reached");
    assert_eq!(result["initial_total"], 1);
    assert!(result["message"].as_str().unwrap().contains("above 1"));
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root)
        .env("YTKB_NO_OPEN", "1")
        .args(args)
        .output()
        .unwrap()
}
fn run_without_no_open(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root)
        .env_remove("YTKB_NO_OPEN")
        .args(args)
        .output()
        .unwrap()
}
fn session(root: &Path) {
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::write(root.join("sessions/s1.json"), r#"{"id":"s1","query":"teste","videos":[{"id":"abc","title":"Vídeo","channel":"Canal","duration":"1:00","url":"https://youtube.com/watch?v=abc"}]}"#).unwrap();
}
fn request_file(root: &Path, state: &str) -> std::path::PathBuf {
    let dir = root.join("requests");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s1.json");
    fs::write(
        &path,
        serde_json::json!({
            "id": "s1",
            "session": "s1",
            "state": state,
            "query": "teste",
            "videos": [{"id":"abc","title":"Vídeo","channel":"Canal","duration":"1:00","url":"https://youtube.com/watch?v=abc"}]
        })
        .to_string(),
    )
    .unwrap();
    path
}

#[test]
fn sessao_formata_markdown_e_json() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let human = run(root.path(), &["session", "s1"]);
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout).unwrap();
    assert!(text.contains("Vídeo") && text.contains("https://youtube.com/watch?v=abc"));
    let json = run(root.path(), &["--json", "session", "s1"]);
    assert!(json.status.success());
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["videos"][0]["id"], "abc");
}

#[test]
fn selecao_pendente_pode_ser_recuperada() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = root.path().join("requests/s1.json");
    let pending = run(root.path(), &["pick", "s1", "--wait", "0"]);
    assert_eq!(pending.status.code(), Some(75));
    assert!(path.exists());
    let waiting: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["message"], "Escolha os vídeos");
    assert!(waiting["pid"].as_u64().unwrap() > 0);
    assert_eq!(waiting["videos"][0]["id"], "abc");
    assert!(waiting["scores"].is_object());
    let mut value = waiting;
    value["state"] = serde_json::json!("sent");
    value["videos"] = serde_json::json!([{"id":"abc","priority":true,"note":"bom"}]);
    value["discarded"] = serde_json::json!([]);
    fs::write(&path, value.to_string()).unwrap();
    let recovered = run(root.path(), &["--json", "pick", "s1"]);
    assert!(recovered.status.success());
    let value: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
    assert_eq!(value["status"], "sent");
    assert_eq!(value["videos"][0]["note"], "bom");
    assert!(!path.exists());
    assert!(root.path().join("sessions/s1.json").exists());
}

#[test]
fn pick_nao_abre_outra_rodada_durante_espera() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = request_file(root.path(), "waiting");
    let before = fs::read(&path).unwrap();
    let pending = run(root.path(), &["pick", "s1", "--wait", "0"]);
    assert_eq!(pending.status.code(), Some(75));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn clean_remove_apenas_dados_da_sessao_e_rejeita_travessia() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    request_file(root.path(), "waiting");
    let progress = root.path().join("requests/s1.progress.json");
    fs::write(&progress, "{}").unwrap();
    fs::write(root.path().join("preservar.txt"), "ok").unwrap();
    let invalid = run(root.path(), &["clean", "../preservar"]);
    assert!(!invalid.status.success());
    let output = run(root.path(), &["--json", "clean", "s1"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "removed");
    assert!(!root.path().join("sessions/s1.json").exists());
    assert!(!root.path().join("requests/s1.json").exists());
    assert!(!progress.exists());
    assert!(root.path().join("preservar.txt").exists());
}

#[test]
fn clean_remove_pedido_em_diretorio_antigo() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let dir = root.path().join("requests/s1");
    fs::create_dir_all(&dir).unwrap();
    for name in ["request.json", "response.json", "progress.json"] {
        fs::write(dir.join(name), "{}").unwrap();
    }
    let output = run(root.path(), &["clean", "s1"]);
    assert!(output.status.success());
    assert!(!dir.exists());
}

#[cfg(windows)]
#[test]
fn falha_do_seletor_retorna_erro_e_limpa_solicitacao() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let exe = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/where.exe");
    let output = Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root.path())
        .env_remove("YTKB_NO_OPEN")
        .env("YTPICKER_PATH", exe)
        .args(["--json", "pick", "s1", "--wait", "10"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("YTPicker encerrou com erro"));
    assert!(!root.path().join("requests/s1.json").exists());
}

#[test]
fn session_ids_imprime_um_por_linha() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["session", "s1", "--ids"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "abc");
}

#[test]
fn session_ids_json_retorna_lista() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["session", "s1", "--ids", "--json"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value, serde_json::json!(["abc"]));
}

#[test]
fn sessao_inexistente_retorna_codigo_um() {
    let root = tempfile::tempdir().unwrap();
    let output = run(root.path(), &["session", "naoexiste"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Erro:"));
}

#[test]
fn json_global_aceito_depois_do_subcomando() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["session", "s1", "--json"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["id"], "s1");
}

#[test]
fn clean_rejeita_caracteres_invalidos() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["clean", "sessao com espaco"]);
    assert!(!output.status.success());
    assert!(root.path().join("sessions/s1.json").exists());
}

#[test]
fn pick_recupera_resposta_dismissed() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = request_file(root.path(), "dismissed");
    fs::write(root.path().join("requests/s1.progress.json"), "{}").unwrap();
    let output = run(root.path(), &["--json", "pick", "s1"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "dismissed");
    assert!(!path.exists());
    assert!(!root.path().join("requests/s1.progress.json").exists());
}

#[test]
fn pick_recupera_more_request() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = request_file(root.path(), "moreRequest");
    let output = run(root.path(), &["pick", "s1"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("moreRequest"));
    assert!(!path.exists());
}

#[test]
fn pick_legado_more_vira_more_request() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    request_file(root.path(), "more");
    let output = run(root.path(), &["--json", "pick", "s1"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "moreRequest");
}

#[test]
fn pick_more_request_preserva_acao() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = request_file(root.path(), "moreRequest");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["action"] = serde_json::json!("brave");
    fs::write(&path, value.to_string()).unwrap();
    let output = run(root.path(), &["--json", "pick", "s1"]);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "moreRequest");
    assert_eq!(value["action"], "brave");
}

#[test]
fn pick_timeout_retorna_75_e_preserva_pendencia() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["pick", "s1", "--wait", "0"]);
    assert_eq!(output.status.code(), Some(75));
    assert!(root.path().join("requests/s1.json").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Seleção pendente"));
}

#[test]
fn ytkb_no_open_nao_tenta_abrir_app() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["pick", "s1", "--wait", "0"]);
    assert_eq!(output.status.code(), Some(75));
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("requests/s1.json")).unwrap()).unwrap();
    assert_eq!(value["state"], "waiting");
}

#[test]
fn pick_detecta_app_fechado_como_dispensado() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    request_file(root.path(), "waiting");
    fs::create_dir_all(root.path().join("state")).unwrap();
    let app = root.path().join("state/app.json");
    fs::write(
        &app,
        serde_json::json!({"pid": std::process::id(), "session": "s1"}).to_string(),
    )
    .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root.path())
        .env("YTKB_NO_OPEN", "1")
        .args(["--json", "pick", "s1", "--wait", "10"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    fs::remove_file(&app).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "dismissed");
    assert!(!root.path().join("requests/s1.json").exists());
}

#[test]
fn session_sem_ids_preserva_campos_opcionais() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run(root.path(), &["--json", "session", "s1"]);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["query"], "teste");
    assert_eq!(value["videos"][0]["title"], "Vídeo");
}

#[test]
fn search_rejeita_datas_invalidas_antes_de_consultar_rede() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        vec!["search", "rust", "--from", "2024-02-30"],
        vec!["search", "rust", "--to", "31/01/2024"],
        vec![
            "search",
            "rust",
            "--from",
            "2024-02-01",
            "--to",
            "2024-01-01",
        ],
    ] {
        let output = run(root.path(), &args);
        assert_eq!(output.status.code(), Some(1), "args: {args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Erro:"), "stderr: {stderr}");
        assert!(
            stderr.contains("Data inválida") || stderr.contains("Período inválido"),
            "stderr: {stderr}"
        );
    }
    assert!(!root.path().join("sessions").exists());
}

#[test]
fn help_lista_comandos_principais() {
    let root = tempfile::tempdir().unwrap();
    let output = run(root.path(), &["--help"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for command in [
        "search",
        "explore",
        "transcript",
        "rerank",
        "pick",
        "comments",
        "doctor",
    ] {
        assert!(text.contains(command), "comando ausente: {command}");
    }
}

#[test]
fn pick_sent_preserva_sessao_e_remove_pendencia() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let path = request_file(root.path(), "sent");
    let output = run(root.path(), &["--json", "pick", "s1"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "sent");
    assert!(value["videos"].is_array());
    assert!(value["discarded"].is_array());
    assert!(root.path().join("sessions/s1.json").exists());
    assert!(!path.exists());
}

#[test]
fn pick_inclui_detalhes_e_transcricao_em_cache_no_pedido() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("sessions")).unwrap();
    fs::write(
        root.path().join("sessions/s1.json"),
        r#"{"id":"s1","query":"teste","videos":[{"id":"jNQXAC9IVRw","title":"Vídeo","channel":"Canal","duration":"60","url":"https://www.youtube.com/watch?v=jNQXAC9IVRw"}]}"#,
    )
    .unwrap();
    let video_dir = root.path().join("videos/jNQXAC9IVRw");
    fs::create_dir_all(&video_dir).unwrap();
    fs::write(
        video_dir.join("details.json"),
        serde_json::json!({
            "video": {
                "id":"jNQXAC9IVRw","title":"Vídeo","channel":"Canal","duration":"60","url":"https://www.youtube.com/watch?v=jNQXAC9IVRw",
                "description":"Descrição completa","views":"123","chapters":[{"start":0.0,"title":"Início"},{"start":30.0,"title":"Fim"}],
                "storyboard":"https://i.ytimg.com/sb/x/L$L/$N.jpg|80#45#10#5#2#1000#M$M#sig"
            },
            "description":"Descrição completa",
            "channel_id":"c","views":"123","published":"2024-01-01","keywords":[],"is_live":false
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        video_dir.join("transcript.pt-BR.json"),
        serde_json::json!({"language":"pt-BR","segments":[{"start":0.0,"duration":1.0,"text":"Olá"}]}).to_string(),
    )
    .unwrap();
    let output = run(root.path(), &["pick", "s1", "--wait", "0"]);
    assert_eq!(output.status.code(), Some(75));
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("requests/s1.json")).unwrap()).unwrap();
    assert_eq!(value["videos"][0]["description"], "Descrição completa");
    assert_eq!(value["videos"][0]["views"], "123");
    assert_eq!(value["videos"][0]["chapters"][1]["title"], "Fim");
    assert!(value["videos"][0]["storyboard"]
        .as_str()
        .unwrap()
        .contains("i.ytimg.com"));
    assert_eq!(value["transcripts"]["jNQXAC9IVRw"][0]["text"], "Olá");
}

#[test]
fn pick_sem_sessao_falha_sem_criar_pedido() {
    let root = tempfile::tempdir().unwrap();
    let output = run_without_no_open(root.path(), &["pick", "naoexiste", "--wait", "1"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(!root.path().join("requests/naoexiste.json").exists());
}

fn run_offline_rerank(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root)
        .env("YTKB_NO_OPEN", "1")
        .env("YTKB_RERANK", "off")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn explore_no_limite_reordena_sem_rede_e_salva_notas() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run_offline_rerank(
        root.path(),
        &["--json", "explore", "--session", "s1", "--limit", "1"],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["video"]["id"], "abc");
    assert!(value[0]["score"].is_number());
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("sessions/s1.json")).unwrap()).unwrap();
    assert!(saved["scores"]["abc"].is_number());
    assert_eq!(saved["videos"][0]["id"], "abc");
}

#[test]
fn explore_sem_rerank_imprime_videos() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let output = run_offline_rerank(
        root.path(),
        &["--json", "explore", "s1", "--limit", "1", "--no-rerank"],
    );
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["title"], "Vídeo");
}

#[test]
fn explore_rejeita_opcoes_invalidas_e_sessao_inexistente() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let before = fs::read(root.path().join("sessions/s1.json")).unwrap();
    for args in [
        vec!["explore", "--session", "s1", "--depth", "0"],
        vec!["explore", "--session", "s1", "--depth", "9"],
        vec!["explore", "--session", "s1", "--seeds", "0"],
    ] {
        let output = run_offline_rerank(root.path(), &args);
        assert_eq!(output.status.code(), Some(1), "args: {args:?}");
    }
    assert_eq!(
        fs::read(root.path().join("sessions/s1.json")).unwrap(),
        before
    );
    let missing = run_offline_rerank(root.path(), &["explore", "--session", "naoexiste"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Erro:"));
}

#[cfg(windows)]
fn fake_claude(root: &Path, body: &str) -> std::path::PathBuf {
    let path = root.join("fake-claude.cmd");
    fs::write(&path, format!("@echo off\r\nmore >nul\r\n{body}\r\n")).unwrap();
    path
}

#[cfg(windows)]
fn run_headless_claude(root: &Path, fake: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ytkb"))
        .env("YTKB_SUPPORT_DIR", root)
        .env("YTKB_NO_OPEN", "1")
        .env("YTKB_RERANK", "llm")
        .env("YTKB_CLAUDE_PATH", fake)
        .env("YTKB_LLM_TIMEOUT_SECS", "30")
        .args(args)
        .output()
        .unwrap()
}

#[cfg(windows)]
#[test]
fn rerank_ignora_configuracao_legada_de_claude() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let fake = fake_claude(root.path(), r#"echo {"teste": {"abc": 0.87}}"#);
    let output = run_headless_claude(root.path(), &fake, &["--json", "rerank", "--session", "s1"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["video"]["id"], "abc");
    assert_eq!(value[0]["reason"], "pouca relação");
    let saved: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("sessions/s1.json")).unwrap()).unwrap();
    assert!(saved["modelScores"].as_object().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn rerank_ignora_configuracao_legada_invalida() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let fake = fake_claude(root.path(), "echo resposta sem json");
    let output = run_headless_claude(root.path(), &fake, &["--json", "rerank", "--session", "s1"]);
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["reason"], "pouca relação");
}

#[cfg(windows)]
#[test]
fn rerank_llm_sem_claude_usa_palavras() {
    let root = tempfile::tempdir().unwrap();
    session(root.path());
    let missing = root.path().join("claude-inexistente.exe");
    let output = run_headless_claude(
        root.path(),
        &missing,
        &["--json", "rerank", "--session", "s1"],
    );
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value[0]["reason"], "pouca relação");
}
