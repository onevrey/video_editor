//! Поиск мата в словах субтитров по списку `json/bad_words.json`.
//!
//! Список содержит корни (`roots[].patterns`) и безопасные слова
//! (`whitelist`). Слова нормализуются: нижний регистр, `ё` → `е`, удаление
//! пунктуации, схлопывание повторяющихся букв. Совпадение ищется по началу
//! слова с учётом приставок («заебал», «нахуй», «охуел»), поэтому обычные
//! слова вроде «хлеб» или «себе» не считаются матом.

use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct BadWords {
    patterns: Vec<String>,
    whitelist: Vec<String>,
}

impl BadWords {
    /// Загружает список мата из `json/bad_words.json` рядом с приложением,
    /// в папке проекта или рядом с текущей папкой запуска.
    pub fn load() -> Result<Self, String> {
        let path = locate().ok_or_else(|| {
            "не найден json\\bad_words.json рядом с приложением или в папке проекта".to_owned()
        })?;
        let content = fs::read_to_string(&path)
            .map_err(|error| format!("не удалось прочитать {}: {error}", path.display()))?;
        Self::parse(&content).map_err(|error| format!("ошибка в {}: {error}", path.display()))
    }

    fn parse(json: &str) -> Result<Self, String> {
        let patterns = array_strings(json, "patterns")?;
        let whitelist = array_strings(json, "whitelist")?;
        let patterns: Vec<String> = patterns
            .iter()
            .map(|pattern| normalize(pattern))
            .filter(|pattern| pattern.chars().count() >= 2)
            .collect();
        if patterns.is_empty() {
            return Err("список корней мата пуст".to_owned());
        }
        Ok(Self {
            patterns,
            whitelist: whitelist.iter().map(|word| normalize(word)).collect(),
        })
    }

    /// Проверяет одно слово (можно с дефисами и пунктуацией).
    pub fn is_profane(&self, word: &str) -> bool {
        word.split(['-', '\'', '\u{2019}'])
            .filter(|part| !part.trim().is_empty())
            .any(|part| self.is_profane_part(part))
    }

    fn is_profane_part(&self, part: &str) -> bool {
        let word = normalize(part);
        if word
            .chars()
            .filter(|character| character.is_alphabetic())
            .count()
            < 2
        {
            return false;
        }
        if self
            .whitelist
            .iter()
            .any(|safe| !safe.is_empty() && word.starts_with(safe.as_str()))
        {
            return false;
        }
        self.patterns
            .iter()
            .any(|pattern| root_matches(&word, pattern))
    }
}

/// Маскирует мат в тексте субтитров: у матерного слова вторая буква
/// заменяется на `*` («хуй» → «х*й»). Пунктуация и регистр сохраняются.
pub fn censor_text(text: &str, bad_words: &BadWords) -> String {
    let mut result = String::with_capacity(text.len());
    let mut token = String::new();
    for character in text.chars() {
        if character.is_whitespace() {
            append_censored_token(&mut result, &token, bad_words);
            token.clear();
            result.push(character);
        } else {
            token.push(character);
        }
    }
    append_censored_token(&mut result, &token, bad_words);
    result
}

fn append_censored_token(result: &mut String, token: &str, bad_words: &BadWords) {
    let mut part = String::new();
    for character in token.chars() {
        if matches!(character, '-' | '\'' | '\u{2019}') {
            append_censored_part(result, &part, bad_words);
            part.clear();
            result.push(character);
        } else {
            part.push(character);
        }
    }
    append_censored_part(result, &part, bad_words);
}

fn append_censored_part(result: &mut String, part: &str, bad_words: &BadWords) {
    if !part.is_empty() && bad_words.is_profane_part(part) {
        result.push_str(&mask_second_letter(part));
    } else {
        result.push_str(part);
    }
}

/// Заменяет вторую букву слова на `*`, не трогая пунктуацию.
fn mask_second_letter(word: &str) -> String {
    let mut letters = 0;
    let mut masked = String::with_capacity(word.len());
    for character in word.chars() {
        if character.is_alphabetic() {
            letters += 1;
            if letters == 2 {
                masked.push('*');
                continue;
            }
        }
        masked.push(character);
    }
    masked
}

/// Ищет массив строк по ключу. Ключ `patterns` повторяется в каждом корне,
/// поэтому собираются все такие массивы.
fn array_strings(json: &str, key: &str) -> Result<Vec<String>, String> {
    let needle = format!("\"{key}\"");
    let mut result = Vec::new();
    let mut from = 0;
    let mut found = false;
    while let Some(offset) = json[from..].find(&needle) {
        found = true;
        let key_end = from + offset + needle.len();
        let open_offset = json[key_end..]
            .find('[')
            .ok_or_else(|| format!("у ключа «{key}» нет массива"))?;
        let open = key_end + open_offset;
        let (values, end) = parse_string_array(&json[open..])?;
        result.extend(values);
        from = open + end;
    }
    if !found {
        return Err(format!("в JSON нет ключа «{key}»"));
    }
    Ok(result)
}

fn parse_string_array(text: &str) -> Result<(Vec<String>, usize), String> {
    let mut values = Vec::new();
    let mut current = String::new();
    let mut in_string = false;
    let mut escaped = false;
    for (index, character) in text.char_indices().skip(1) {
        if in_string {
            if escaped {
                current.push(match character {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    other => other,
                });
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                values.push(std::mem::take(&mut current));
                in_string = false;
            } else {
                current.push(character);
            }
        } else if character == '"' {
            in_string = true;
        } else if character == ']' {
            return Ok((values, index + character.len_utf8()));
        }
    }
    Err("массив не закрыт".to_owned())
}

fn locate() -> Option<PathBuf> {
    let relative = Path::new("json").join("bad_words.json");
    if let Ok(executable) = std::env::current_exe() {
        if let Some(directory) = executable.parent() {
            let direct = directory.join(&relative);
            if direct.is_file() {
                return Some(direct);
            }
            for ancestor in directory.ancestors().skip(1) {
                let candidate = ancestor.join(&relative);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Ok(directory) = std::env::current_dir() {
        let candidate = directory.join(&relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let candidate = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    candidate.is_file().then_some(candidate)
}

/// Приводит слово к виду для сравнения: нижний регистр, `ё` → `е`,
/// простые замены цифр/символов, только буквы, без повторов подряд.
fn normalize(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut previous = None;
    for character in raw.chars().flat_map(|character| character.to_lowercase()) {
        let character = match character {
            'ё' => 'е',
            '0' => 'о',
            '3' => 'з',
            '4' => 'ч',
            '6' => 'б',
            '9' => 'д',
            '@' => 'а',
            '$' => 'с',
            other => other,
        };
        if !character.is_alphabetic() {
            continue;
        }
        if previous != Some(character) {
            normalized.push(character);
            previous = Some(character);
        }
    }
    normalized
}

/// Корень должен стоять в начале слова, перед ним допускается приставка.
fn root_matches(word: &str, root: &str) -> bool {
    let prefixes: &[&str] = if root == "еб" || root == "ебл" {
        &[
            "", "за", "на", "по", "до", "пере", "недо", "при", "про", "у", "вы", "раз", "разъ",
            "рас", "расъ", "из", "изъ", "ис", "об", "объ", "под", "подъ", "над", "надъ", "съ",
            "въ", "от", "отъ",
        ]
    } else {
        &[
            "", "за", "на", "по", "до", "пере", "недо", "при", "про", "у", "вы", "раз", "рас",
            "рос", "из", "ис", "об", "под", "над", "с", "со", "о", "ни", "не", "без", "бес",
        ]
    };
    prefixes.iter().any(|prefix| {
        word.strip_prefix(prefix)
            .filter(|rest| rest.starts_with(root))
            .map(|rest| !safe_after_root(root, &rest[root.len()..]))
            .unwrap_or(false)
    })
}

/// Безобидные продолжения корня: «мудрый», «сукно», «мандарин», «херсон»,
/// «хулиган» и подобные не должны попадать под цензуру.
fn safe_after_root(root: &str, after: &str) -> bool {
    match root {
        "муд" => after.starts_with('р'),
        "сук" => after.starts_with('н') || after.starts_with('к'),
        "манд" => after.starts_with("ар") || after.starts_with("ат") || after.starts_with("ал"),
        "хер" => after.starts_with('с') || after.starts_with('у'),
        "хули" => after.starts_with("ган"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad_words() -> BadWords {
        BadWords::parse(
            r#"{
                "roots": [
                    {"patterns": ["хуй", "хуя", "хуе", "хуи", "бля", "бляд", "пизд", "еб", "сук", "муд", "манд", "хер", "пидор", "хули", "долбоёб", "долбаеб", "еблан"]}
                ],
                "whitelist": ["сукно", "мудрый", "мандарин", "херсон", "хутор"]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn detects_common_profanity() {
        let bad_words = bad_words();
        for word in [
            "хуй",
            "Хуй,",
            "нахуй",
            "охуел",
            "блядь",
            "пиздец",
            "распиздяй",
            "ебать",
            "заебал",
            "сука",
            "мудак",
            "пидор",
            "хули",
            "еблан",
            "долбоёб",
            "долбаеб",
            "бляха",
        ] {
            assert!(bad_words.is_profane(word), "не найден мат: {word}");
        }
    }

    #[test]
    fn skips_safe_words() {
        let bad_words = bad_words();
        for word in [
            "хлеб",
            "себе",
            "учебник",
            "мудрый",
            "сукно",
            "мандарин",
            "херсон",
            "хутор",
            "хулиган",
            "хулиганить",
        ] {
            assert!(!bad_words.is_profane(word), "ложное срабатывание: {word}");
        }
    }

    #[test]
    fn masks_second_letter_of_profane_words() {
        let bad_words = bad_words();
        assert_eq!(
            censor_text("Ну ты, хуй, и блядь. Бляха, мудрый — норм.", &bad_words),
            "Ну ты, х*й, и б*ядь. Б*яха, мудрый — норм."
        );
        assert_eq!(censor_text("ПО-ХУЙ", &bad_words), "ПО-Х*Й");
    }

    #[test]
    fn keeps_punctuation_outside_mask() {
        let bad_words = bad_words();
        assert_eq!(censor_text("«хуй!»", &bad_words), "«х*й!»");
    }

    #[test]
    fn loads_project_bad_words() {
        let bad_words = BadWords::load().expect("json/bad_words.json должен загружаться");
        assert!(bad_words.is_profane("хуй"));
        assert!(bad_words.is_profane("блядь"));
        assert!(bad_words.is_profane("пиздец"));
        assert!(bad_words.is_profane("хули"));
        assert!(bad_words.is_profane("еблан"));
        assert!(bad_words.is_profane("долбоёб"));
        assert!(bad_words.is_profane("долбаеб"));
        assert!(bad_words.is_profane("бляха"));
        assert!(!bad_words.is_profane("хлеб"));
        assert!(!bad_words.is_profane("хулиган"));
    }
}
