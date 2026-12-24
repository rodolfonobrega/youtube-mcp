use crate::{extract_json, pace, validate_id, Client};
use anyhow::{bail, Context, Result};
use image::ImageFormat;
use std::path::Path;

pub struct Board {
    template: String,
    width: u32,
    height: u32,
    count: u32,
    cols: u32,
    rows: u32,
    interval_ms: u64,
}

/// Extrai o `spec` do storyboard de uma resposta do player, aceitando as duas
/// chaves usadas pelo YouTube (`playerStoryboardSpecRenderer` e o legado
/// `playerStoryboardRenderer`) e exigindo que o spec seja analisável.
pub fn spec_from_player(player: &serde_json::Value) -> Option<String> {
    let storyboards = player.get("storyboards")?;
    ["playerStoryboardSpecRenderer", "playerStoryboardRenderer"]
        .iter()
        .filter_map(|key| storyboards.get(*key)?.get("spec")?.as_str())
        .find(|spec| parse(spec).is_ok())
        .map(str::to_owned)
}

pub fn parse(spec: &str) -> Result<Board> {
    let mut parts = spec.split('|');
    let base = parts.next().context("Storyboard sem URL")?;
    let url = reqwest::Url::parse(base)?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|h| h == "ytimg.com" || h.ends_with(".ytimg.com"))
    {
        bail!("URL de storyboard inválida");
    }
    let levels: Vec<_> = parts.collect();
    for (level, raw) in levels.iter().enumerate().rev() {
        let p: Vec<_> = raw.split('#').collect();
        if p.len() != 8 {
            continue;
        }
        let nums: Option<Vec<u32>> = p[..5].iter().map(|x| x.parse().ok()).collect();
        let Some(n) = nums else { continue };
        let Ok(interval_ms) = p[5].parse::<u64>() else {
            continue;
        };
        if n.contains(&0) || interval_ms == 0 {
            continue;
        }
        let template = format!(
            "{}&sigh={}",
            base.replace("$L", &level.to_string()).replace("$N", p[6]),
            p[7]
        );
        return Ok(Board {
            template,
            width: n[0],
            height: n[1],
            count: n[2],
            cols: n[3],
            rows: n[4],
            interval_ms,
        });
    }
    bail!("Storyboard com quadros temporizados indisponível")
}

impl Client {
    pub async fn storyboard_frame(&self, id: &str, seconds: f64, destination: &Path) -> Result<()> {
        self.storyboard_frames(id, &[(seconds, destination.to_path_buf())])
            .await
    }
    pub async fn storyboard_frames(
        &self,
        id: &str,
        frames: &[(f64, std::path::PathBuf)],
    ) -> Result<()> {
        validate_id(id)?;
        if frames
            .iter()
            .any(|(seconds, _)| !seconds.is_finite() || *seconds < 0.0)
        {
            bail!("Tempo inválido");
        }
        let html = self
            .page("https://www.youtube.com/watch", &[("v", id)])
            .await?;
        let player = extract_json(&html, "ytInitialPlayerResponse")?;
        let mut spec = spec_from_player(&player);
        if spec.is_none() {
            if let Ok(remote) = self.player_response("ANDROID", id, "pt", "BR").await {
                spec = spec_from_player(&remote);
            }
        }
        let spec = spec.context("Storyboard indisponível")?;
        let board = parse(&spec)?;
        let capacity = board
            .cols
            .checked_mul(board.rows)
            .context("Storyboard inválido")?;
        let mut sheets = std::collections::HashMap::new();
        for (seconds, destination) in frames {
            let index = ((*seconds * 1000.0) as u64 / board.interval_ms)
                .min(u64::from(board.count - 1)) as u32;
            let sheet = index / capacity;
            if let std::collections::hash_map::Entry::Vacant(entry) = sheets.entry(sheet) {
                let url = board.template.replace("$M", &sheet.to_string());
                pace().await?;
                let bytes = self
                    .http
                    .get(url)
                    .send()
                    .await?
                    .error_for_status()?
                    .bytes()
                    .await?;
                entry.insert(
                    image::load_from_memory(&bytes).context("Imagem do storyboard inválida")?,
                );
            }
            let image = &sheets[&sheet];
            let cell = index % capacity;
            let x = (cell % board.cols) * board.width;
            let y = (cell / board.cols) * board.height;
            if x + board.width > image.width() || y + board.height > image.height() {
                bail!("Dimensões do storyboard inválidas");
            }
            let frame = image.crop_imm(x, y, board.width, board.height);
            frame.save_with_format(destination, ImageFormat::Png)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escolhe_maior_resolucao() {
        let b = parse("https://i.ytimg.com/sb/x/L$L/$N.jpg?x=1|80#45#102#10#10#10000#M$M#sig1|160#90#102#5#5#10000#M$M#sig2").unwrap();
        assert_eq!(b.width, 160);
        assert!(b.template.contains("L1/M$M.jpg?x=1&sigh=sig2"));
    }
    #[test]
    fn rejeita_host_externo() {
        assert!(parse("https://evil.example/a|1#1#1#1#1#1#M$M#x").is_err());
    }

    #[test]
    fn preenche_campos_do_nivel() {
        let b = parse("https://i.ytimg.com/sb/x/L$L/$N.jpg|160#90#51#5#5#2000#M$M#sig").unwrap();
        assert_eq!(b.height, 90);
        assert_eq!(b.count, 51);
        assert_eq!(b.cols, 5);
        assert_eq!(b.rows, 5);
        assert_eq!(b.interval_ms, 2000);
        assert!(b.template.contains("M$M"));
    }

    #[test]
    fn rejeita_sem_url() {
        assert!(parse("").is_err());
    }

    #[test]
    fn rejeita_esquema_http() {
        assert!(parse("http://i.ytimg.com/sb/x|1#1#1#1#1#1#M$M#x").is_err());
    }

    #[test]
    fn pula_niveis_invalidos_e_usa_anterior() {
        let spec = "https://i.ytimg.com/sb/x/L$L/$N.jpg|invalido|80#45#10#5#2#1000#M$M#sig1";
        let b = parse(spec).unwrap();
        assert_eq!(b.width, 80);
        assert!(b.template.contains("sig1"));
    }

    #[test]
    fn rejeita_dimensao_ou_intervalo_zero() {
        assert!(parse("https://i.ytimg.com/sb/x|0#45#10#5#2#1000#M$M#x").is_err());
        assert!(parse("https://i.ytimg.com/sb/x|80#45#10#5#2#0#M$M#x").is_err());
    }

    #[test]
    fn rejeita_sem_niveis_validos() {
        assert!(parse("https://i.ytimg.com/sb/x|1#2#3").is_err());
    }

    #[test]
    fn aceita_subdominio_ytimg() {
        assert!(parse("https://sb.ytimg.com/x|80#45#10#5#2#1000#M$M#x").is_ok());
    }

    #[test]
    fn le_spec_do_player_nas_duas_chaves() {
        let spec = "https://i.ytimg.com/sb/x/L$L/$N.jpg|80#45#10#5#2#1000#M$M#x";
        let modern = serde_json::json!({
            "storyboards": {"playerStoryboardSpecRenderer": {"spec": spec}}
        });
        assert_eq!(spec_from_player(&modern).as_deref(), Some(spec));
        let legacy = serde_json::json!({
            "storyboards": {"playerStoryboardRenderer": {"spec": spec}}
        });
        assert_eq!(spec_from_player(&legacy).as_deref(), Some(spec));
        let missing = serde_json::json!({"storyboards": {}});
        assert!(spec_from_player(&missing).is_none());
        let invalid = serde_json::json!({
            "storyboards": {"playerStoryboardSpecRenderer": {"spec": "http://evil/x"}}
        });
        assert!(spec_from_player(&invalid).is_none());
    }
}
