use anyhow::{bail, Result};
use regex::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub videos: Vec<String>,
    pub occurrences: usize,
}

pub fn extract(inputs: &[(&str, &str)], minimum: usize, top: usize) -> Vec<Link> {
    let regex = Regex::new(r#"https?://[^\s<>\"']+"#).unwrap();
    let mut groups: BTreeMap<String, (BTreeSet<String>, usize)> = BTreeMap::new();
    for (video, body) in inputs {
        for found in regex.find_iter(body) {
            let url = found
                .as_str()
                .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
            let entry = groups.entry(url.to_owned()).or_default();
            entry.0.insert((*video).to_owned());
            entry.1 += 1;
        }
    }
    let mut result: Vec<_> = groups
        .into_iter()
        .filter(|(_, (videos, _))| videos.len() >= minimum)
        .map(|(url, (videos, occurrences))| Link {
            url,
            videos: videos.into_iter().collect(),
            occurrences,
        })
        .collect();
    result.sort_by(|a, b| {
        b.videos
            .len()
            .cmp(&a.videos.len())
            .then(b.occurrences.cmp(&a.occurrences))
            .then(a.url.cmp(&b.url))
    });
    if top > 0 {
        result.truncate(top);
    }
    result
}

pub fn parse_time(input: &str) -> Result<f64> {
    let parts: Vec<_> = input.split(':').collect();
    if parts.is_empty()
        || parts.len() > 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()))
    {
        bail!("Tempo inválido: {input}");
    }
    let mut seconds = 0u64;
    for (i, p) in parts.iter().enumerate() {
        let n: u64 = p.parse()?;
        if i > 0 && n >= 60 {
            bail!("Tempo inválido: {input}");
        }
        seconds = seconds
            .checked_mul(60)
            .and_then(|v| v.checked_add(n))
            .ok_or_else(|| anyhow::anyhow!("Tempo muito grande"))?;
    }
    Ok(seconds as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agrupa_links_por_video() {
        let links = extract(
            &[
                ("a", "Veja https://x.org/a. https://x.org/a"),
                ("b", "https://x.org/a, https://b.org"),
            ],
            2,
            0,
        );
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].occurrences, 3);
        assert_eq!(links[0].videos, vec!["a", "b"]);
    }
    #[test]
    fn interpreta_tempos() {
        assert_eq!(parse_time("1:02:03").unwrap(), 3723.0);
        assert_eq!(parse_time("1:00").unwrap(), 60.0);
        assert!(parse_time("1:60").is_err());
        assert!(parse_time("-2").is_err());
    }

    #[test]
    fn extrai_links_trims_punctuation() {
        let links = extract(&[("a", "Veja https://x.org/a). e https://x.org/b,")], 1, 0);
        let urls: Vec<_> = links.iter().map(|l| l.url.as_str()).collect();
        assert!(urls.contains(&"https://x.org/a"));
        assert!(urls.contains(&"https://x.org/b"));
    }

    #[test]
    fn extrai_links_minimo_filtra() {
        let links = extract(&[("a", "https://x.org/a"), ("b", "https://x.org/b")], 2, 0);
        assert!(links.is_empty());
    }

    #[test]
    fn extrai_links_top_trunca() {
        let input = [
            ("a", "https://a.org https://b.org https://c.org"),
            ("b", "https://a.org https://b.org"),
        ];
        let links = extract(&input, 1, 2);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].url, "https://a.org");
        assert_eq!(links[1].url, "https://b.org");
    }

    #[test]
    fn extrai_links_ordena_por_videos_depois_ocorrencias() {
        let input = [
            ("a", "https://curto.org"),
            ("b", "https://curto.org"),
            (
                "a",
                "https://repetido.org https://repetido.org https://repetido.org",
            ),
        ];
        let links = extract(&input, 1, 0);
        assert_eq!(links[0].url, "https://curto.org");
        assert_eq!(links[1].url, "https://repetido.org");
    }

    #[test]
    fn extrai_links_conta_ocorrencias_no_mesmo_video() {
        let links = extract(&[("a", "https://x.org https://x.org")], 1, 0);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].occurrences, 2);
        assert_eq!(links[0].videos, vec!["a"]);
    }

    #[test]
    fn extrai_links_vazio_quando_nao_ha_url() {
        assert!(extract(&[("a", "sem links aqui")], 1, 0).is_empty());
    }

    #[test]
    fn tempo_rejeita_formatos_invalidos() {
        assert!(parse_time("").is_err());
        assert!(parse_time("abc").is_err());
        assert!(parse_time("1:2:3:4").is_err());
        assert!(parse_time("1::2").is_err());
        assert_eq!(parse_time("0:00").unwrap(), 0.0);
        assert_eq!(parse_time("59").unwrap(), 59.0);
        assert_eq!(parse_time("59:59").unwrap(), 3599.0);
    }

    #[test]
    fn tempo_rejeita_minutos_invalidos() {
        assert!(parse_time("10:60").is_err());
        assert!(parse_time("1:60:00").is_err());
    }
}
