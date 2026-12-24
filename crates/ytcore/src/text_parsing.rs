//! Parsing de textos localizados devolvidos pelo YouTube (visualizações,
//! idade relativa e duração) nos formatos em português, inglês e outros
//! idiomas comuns.

use regex::Regex;
use std::sync::OnceLock;

/// Remove acentos comuns do latim e converte para minúsculas.
pub fn fold_text(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let lower = c.to_lowercase().next().unwrap_or(c);
            match lower {
                'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'é' | 'è' | 'ê' | 'ë' => 'e',
                'í' | 'ì' | 'î' | 'ï' => 'i',
                'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
                'ú' | 'ù' | 'û' | 'ü' => 'u',
                'ç' => 'c',
                'ñ' => 'n',
                'ý' | 'ÿ' => 'y',
                'ß' => 's',
                other => other,
            }
        })
        .collect()
}

const SCALES: &[(&str, f64)] = &[
    ("bilhão", 1_000_000_000.0),
    ("bilhao", 1_000_000_000.0),
    ("bilhões", 1_000_000_000.0),
    ("bilhoes", 1_000_000_000.0),
    ("billion", 1_000_000_000.0),
    ("bn", 1_000_000_000.0),
    ("b", 1_000_000_000.0),
    ("milhão", 1_000_000.0),
    ("milhao", 1_000_000.0),
    ("milhões", 1_000_000.0),
    ("milhoes", 1_000_000.0),
    ("million", 1_000_000.0),
    ("mi", 1_000_000.0),
    ("m", 1_000_000.0),
    ("mil", 1_000.0),
    ("milhar", 1_000.0),
    ("milhares", 1_000.0),
    ("thousand", 1_000.0),
    ("k", 1_000.0),
];

/// Converte um número localizado, com separadores de milhar e sufixo de
/// escala opcional (`mil`, `mi`, `k`, `M`), em `f64`.
///
/// Exemplos: `15.183 visualizações` -> 15183; `9.517 views` -> 9517;
/// `9,517 views` -> 9517; `1,2 mil` -> 1200; `2.5 mi` -> 2 500 000.
pub fn parse_localized_number(input: &str) -> Option<f64> {
    let folded = fold_text(input);
    let mut number = String::new();
    let mut rest = String::new();
    let mut seen_digit = false;
    for ch in folded.chars() {
        if ch.is_ascii_digit() {
            seen_digit = true;
            number.push(ch);
        } else if seen_digit && (ch == '.' || ch == ',') {
            number.push(ch);
        } else if seen_digit && ch.is_whitespace() && !rest.is_empty() {
            break;
        } else if seen_digit && ch.is_alphabetic() {
            rest.push(ch);
        } else if seen_digit && ch.is_whitespace() {
            rest.push(' ');
        } else if !seen_digit && ch == '-' {
            // Números negativos não interessam aqui.
            return None;
        } else if seen_digit && !ch.is_whitespace() {
            break;
        }
    }
    if number.is_empty() {
        return None;
    }
    let scale = if rest.trim().is_empty() {
        1.0
    } else {
        let word = rest.split_whitespace().next().unwrap_or("");
        SCALES
            .iter()
            .find(|(name, _)| *name == word)
            .map(|(_, value)| *value)
            .unwrap_or(1.0)
    };
    let has_dot = number.contains('.');
    let has_comma = number.contains(',');
    let normalized = if has_dot && has_comma {
        let dot = number.rfind('.').unwrap_or(0);
        let comma = number.rfind(',').unwrap_or(0);
        if dot > comma {
            number.replace(',', "")
        } else {
            number.replace('.', "").replace(',', ".")
        }
    } else if has_comma {
        if scale == 1.0 && looks_like_thousands(&number, ',') {
            number.replace(',', "")
        } else {
            number.replace(',', ".")
        }
    } else if has_dot {
        if scale == 1.0 && looks_like_thousands(&number, '.') {
            number.replace('.', "")
        } else if scale != 1.0 && number.matches('.').count() == 1 {
            // `2.5 mi` usa ponto como separador decimal.
            number.clone()
        } else {
            number.replace('.', "")
        }
    } else {
        number
    };
    normalized.parse::<f64>().ok().map(|value| value * scale)
}

fn looks_like_thousands(number: &str, separator: char) -> bool {
    let groups: Vec<&str> = number.split(separator).collect();
    groups.len() > 1
        && groups.iter().skip(1).all(|group| group.len() == 3)
        && !groups[0].is_empty()
        && groups[0].len() <= 3
}

/// Extrai a contagem de visualizações de textos localizados.
pub fn parse_views(input: &str) -> Option<u64> {
    let folded = fold_text(input);
    if folded.contains("nenhuma visualizacao")
        || folded.contains("no views")
        || folded.contains("sem visualizacoes")
    {
        return Some(0);
    }
    parse_localized_number(input).map(|value| value.max(0.0).round() as u64)
}

/// Converte uma idade relativa localizada em dias aproximados.
///
/// Exemplos: `há 6 anos` -> 2190; `2 anos` -> 730; `3mo ago` -> 90;
/// `há 2 semanas` -> 14; `ontem` -> 1.
pub fn parse_relative_age_days(input: &str) -> Option<f64> {
    let folded = fold_text(input);
    let text = folded.trim();
    if text.is_empty() {
        return None;
    }
    if text.contains("agora mesmo")
        || text.contains("agora")
        || text.contains("just now")
        || text.contains("streamed live")
        || text.contains("transmitido ao vivo")
    {
        return Some(0.0);
    }
    if text.contains("ontem") || text.contains("yesterday") {
        return Some(1.0);
    }
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    let regex = PATTERN
        .get_or_init(|| {
            Regex::new(
                r"(\d+(?:[.,]\d+)?)\s*(bilhao|bilhoes|milhao|milhoes|mil|anos?|years?|yrs?|y|meses|mes|months?|mos?|mo|semanas?|weeks?|wks?|wk|dias?|days?|horas?|hours?|hrs?|minutos?|minutes?|mins?|segundos?|seconds?|secs?|h|d|s)\b",
            )
            .ok()
        })
        .as_ref()?;
    let captures = regex.captures(text)?;
    let value: f64 = captures.get(1)?.as_str().replace(',', ".").parse().ok()?;
    let unit = captures.get(2)?.as_str();
    let days = if unit.starts_with("bilh") || unit.starts_with("milh") || unit == "mil" {
        // Idade muito antiga expressa em bilhões/milhões: usa anos aproximados.
        let years = if unit.starts_with("bilh") {
            1_000_000_000.0
        } else if unit == "mil" {
            1_000.0
        } else {
            1_000_000.0
        };
        value * years * 365.0
    } else if unit.starts_with("ano")
        || unit.starts_with("year")
        || unit.starts_with("yr")
        || unit == "y"
    {
        value * 365.0
    } else if matches!(unit, "mes" | "meses" | "month" | "months" | "mo" | "mos") {
        value * 30.0
    } else if unit.starts_with("semana") || unit.starts_with("week") || unit.starts_with("wk") {
        value * 7.0
    } else if unit.starts_with("dia") || unit.starts_with("day") || unit == "d" {
        value
    } else if unit.starts_with("hora")
        || unit.starts_with("hour")
        || unit.starts_with("hr")
        || unit == "h"
    {
        value / 24.0
    } else if unit.starts_with("minuto") || unit.starts_with("minute") || unit.starts_with("min") {
        value / 1440.0
    } else if unit.starts_with("segundo")
        || unit.starts_with("second")
        || unit.starts_with("sec")
        || unit == "s"
    {
        value / 86_400.0
    } else {
        return None;
    };
    Some(days)
}

/// Converte durações `h:mm:ss`, `mm:ss` ou segundos puros em segundos.
pub fn parse_duration_seconds(input: &str) -> Option<u64> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit()) {
        return text.parse().ok();
    }
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let mut total = 0u64;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let value: u64 = part.parse().ok()?;
        if index > 0 && value >= 60 {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(value)?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeros_localizados_pt_e_en() {
        assert_eq!(
            parse_localized_number("15.183 visualizações"),
            Some(15183.0)
        );
        assert_eq!(parse_localized_number("9.517 views"), Some(9517.0));
        assert_eq!(parse_localized_number("9,517 views"), Some(9517.0));
        assert_eq!(
            parse_localized_number("1.380.147 visualizações"),
            Some(1_380_147.0)
        );
        assert_eq!(
            parse_localized_number("746,033 visualizações"),
            Some(746033.0)
        );
        assert_eq!(parse_localized_number("No views"), None);
    }

    #[test]
    fn numeros_com_escala() {
        assert_eq!(parse_localized_number("1,2 mil"), Some(1200.0));
        assert_eq!(
            parse_localized_number("15 mil visualizações"),
            Some(15000.0)
        );
        assert_eq!(parse_localized_number("2.5 mi"), Some(2_500_000.0));
        assert_eq!(parse_localized_number("1.2K views"), Some(1200.0));
        assert_eq!(parse_localized_number("3M views"), Some(3_000_000.0));
        assert_eq!(parse_localized_number("1,5 bilhão"), Some(1_500_000_000.0));
    }

    #[test]
    fn visualizacoes() {
        assert_eq!(parse_views("15.183 visualizações"), Some(15183));
        assert_eq!(parse_views("9.517 views"), Some(9517));
        assert_eq!(parse_views("Nenhuma visualização"), Some(0));
        assert_eq!(parse_views("sem texto"), None);
    }

    #[test]
    fn idades_relativas() {
        assert_eq!(parse_relative_age_days("há 6 anos"), Some(2190.0));
        assert_eq!(parse_relative_age_days("2 anos"), Some(730.0));
        assert_eq!(parse_relative_age_days("3mo ago"), Some(90.0));
        assert_eq!(parse_relative_age_days("há 2 semanas"), Some(14.0));
        assert_eq!(parse_relative_age_days("há 1 dia"), Some(1.0));
        assert_eq!(parse_relative_age_days("ontem"), Some(1.0));
        assert_eq!(parse_relative_age_days("há 12 horas"), Some(0.5));
        assert_eq!(parse_relative_age_days("5 minutes ago"), Some(5.0 / 1440.0));
        assert_eq!(parse_relative_age_days("agora"), Some(0.0));
    }

    #[test]
    fn duracoes() {
        assert_eq!(parse_duration_seconds("1:02:03"), Some(3723));
        assert_eq!(parse_duration_seconds("2:05"), Some(125));
        assert_eq!(parse_duration_seconds("59"), Some(59));
        assert_eq!(parse_duration_seconds("1:60"), None);
        assert_eq!(parse_duration_seconds(""), None);
    }

    #[test]
    fn dobra_acentos_e_maiusculas() {
        assert_eq!(
            fold_text("Programação em RUST: introdução"),
            "programacao em rust: introducao"
        );
        assert_eq!(fold_text("AÇÃO Ção"), "acao cao");
    }
}
