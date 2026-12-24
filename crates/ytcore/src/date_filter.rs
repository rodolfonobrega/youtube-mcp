//! Filtro por período de publicação.
//!
//! As datas são comparadas no calendário informado pelo YouTube
//! (`publishDate`, por exemplo `2024-01-31T23:30:00-08:00`): o filtro usa a
//! parte `AAAA-MM-DD`, inclusiva nas duas pontas, para que um vídeo publicado
//! no fim do dia não seja deslocado para o dia seguinte por fuso horário.

use crate::{Client, Video};
use anyhow::{bail, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DateRange {
    from: Option<String>,
    to: Option<String>,
}

impl DateRange {
    /// Valida e cria um período inclusivo. Aceita `AAAA-MM-DD`.
    pub fn parse(from: Option<&str>, to: Option<&str>) -> Result<Self> {
        let from = normalize_bound(from, "--from")?;
        let to = normalize_bound(to, "--to")?;
        if let (Some(start), Some(end)) = (&from, &to) {
            if start > end {
                bail!(
                    "Período inválido: --from ({start}) deve ser anterior ou igual a --to ({end})"
                );
            }
        }
        Ok(Self { from, to })
    }

    pub fn is_unbounded(&self) -> bool {
        self.from.is_none() && self.to.is_none()
    }

    /// Verifica se uma data ISO do YouTube está dentro do período.
    pub fn contains(&self, published: &str) -> bool {
        let Some(date) = published_date(published) else {
            return false;
        };
        if self.from.as_deref().is_some_and(|from| date < from) {
            return false;
        }
        if self.to.as_deref().is_some_and(|to| date > to) {
            return false;
        }
        true
    }

    pub fn describe(&self) -> String {
        match (&self.from, &self.to) {
            (Some(from), Some(to)) => format!("{from} a {to}"),
            (Some(from), None) => format!("desde {from}"),
            (None, Some(to)) => format!("até {to}"),
            (None, None) => "qualquer data".to_string(),
        }
    }
}

fn normalize_bound(value: Option<&str>, flag: &str) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(raw) => {
            let text = raw.trim();
            if !valid_iso_date(text) {
                bail!("Data inválida em {flag}: \"{raw}\". Use AAAA-MM-DD (ex.: 2024-01-31)");
            }
            Ok(Some(text.to_owned()))
        }
    }
}

/// Valida uma data civil `AAAA-MM-DD`, incluindo anos bissextos.
pub fn valid_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !value
        .bytes()
        .enumerate()
        .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let Ok(year) = value[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<u32>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u32>() else {
        return false;
    };
    if year == 0 || !(1..=12).contains(&month) || day == 0 {
        return false;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    day <= days
}

/// Extrai a data civil (`AAAA-MM-DD`) de uma data ISO do YouTube.
pub fn published_date(value: &str) -> Option<&str> {
    let value = value.trim();
    let date = value.get(..10)?;
    if value.len() > 10 && !matches!(value.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    valid_iso_date(date).then_some(date)
}

impl Client {
    /// Consulta a data exata de publicação de cada vídeo e mantém apenas os que
    /// estão dentro do período. A data fica em `Video.published_at`.
    pub async fn filter_by_date(
        &self,
        videos: Vec<Video>,
        range: &DateRange,
        mut on_event: impl FnMut(String),
    ) -> Result<Vec<Video>> {
        if range.is_unbounded() {
            return Ok(videos);
        }
        let total = videos.len();
        let mut kept = Vec::new();
        for mut video in videos {
            match self.published_at(&video.id).await {
                Ok(published_at) => {
                    let inside = range.contains(&published_at);
                    video.published_at = Some(published_at);
                    if inside {
                        kept.push(video);
                    }
                }
                Err(error) if crate::is_block_error(&error) => return Err(error),
                Err(error) => on_event(format!("! data de {} indisponível: {error:#}", video.id)),
            }
        }
        on_event(format!(
            "/ período {}: {} de {total} vídeos",
            range.describe(),
            kept.len()
        ));
        Ok(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valida_datas_civis_e_bissextos() {
        assert!(valid_iso_date("2024-02-29"));
        assert!(!valid_iso_date("2023-02-29"));
        assert!(!valid_iso_date("2024-13-01"));
        assert!(!valid_iso_date("2024-04-31"));
        assert!(!valid_iso_date("2024-1-1"));
        assert!(!valid_iso_date("0000-01-01"));
    }

    #[test]
    fn extrai_data_de_iso_do_youtube_sem_deslocar_fuso() {
        assert_eq!(
            published_date("2024-01-31T23:30:00-08:00"),
            Some("2024-01-31")
        );
        assert_eq!(published_date("2024-01-31"), Some("2024-01-31"));
        assert_eq!(published_date("há 2 dias"), None);
    }

    #[test]
    fn periodo_inclusivo_nas_duas_pontas() {
        let range = DateRange::parse(Some("2024-01-01"), Some("2024-01-31")).unwrap();
        assert!(range.contains("2024-01-01T00:00:00-08:00"));
        assert!(range.contains("2024-01-31T23:59:59-08:00"));
        assert!(!range.contains("2023-12-31T23:59:59-08:00"));
        assert!(!range.contains("2024-02-01T00:00:00-08:00"));
        assert_eq!(range.describe(), "2024-01-01 a 2024-01-31");
    }

    #[test]
    fn periodo_aceita_um_limite_ou_nenhum() {
        let only_from = DateRange::parse(Some("2024-06-01"), None).unwrap();
        assert!(only_from.contains("2025-01-01T10:00:00-08:00"));
        assert!(!only_from.contains("2024-05-31T23:59:59-08:00"));
        let only_to = DateRange::parse(None, Some("2024-06-30")).unwrap();
        assert!(only_to.contains("2005-04-23T20:31:52-07:00"));
        assert!(!only_to.contains("2024-07-01T00:00:00-08:00"));
        let unbounded = DateRange::parse(None, None).unwrap();
        assert!(unbounded.is_unbounded());
        assert_eq!(unbounded.describe(), "qualquer data");
    }

    #[test]
    fn rejeita_datas_invalidas_e_periodo_invertido() {
        assert!(DateRange::parse(Some("2024-02-30"), None).is_err());
        assert!(DateRange::parse(None, Some("31/01/2024")).is_err());
        let error = DateRange::parse(Some("2024-02-01"), Some("2024-01-01")).unwrap_err();
        assert!(format!("{error:#}").contains("Período inválido"));
    }
}
