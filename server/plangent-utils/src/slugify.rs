//! Transliteration and normalization of a project name into an `@key` slug.

/// Transliterates Cyrillic and normalizes a name into a valid `@key`
/// (falls back to `"project"` when nothing remains).
pub fn slugify(value: &str) -> String {
    let mut transliterated = String::with_capacity(value.len());
    for ch in value.to_lowercase().chars() {
        match transliterate(ch) {
            Some(replacement) => transliterated.push_str(replacement),
            None => transliterated.push(ch),
        }
    }

    let mut slug = String::with_capacity(transliterated.len());
    let mut pending_separator = false;
    for ch in transliterated.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_') {
            if pending_separator && !slug.is_empty() {
                slug.push('-');
            }
            pending_separator = false;
            slug.push(ch);
        } else {
            // Runs of unsupported characters and dashes collapse into one `-`.
            pending_separator = true;
        }
    }

    let slug = slug.trim_matches(|ch| matches!(ch, '-' | '.' | '_'));
    if slug.is_empty() {
        "project".to_string()
    } else {
        slug.to_string()
    }
}

/// Latin replacement for a lowercase Cyrillic letter; `None` for any other character.
fn transliterate(ch: char) -> Option<&'static str> {
    let replacement = match ch {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'д' => "d",
        'е' => "e",
        'ё' => "e",
        'ж' => "zh",
        'з' => "z",
        'и' => "i",
        'й' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' => "u",
        'ф' => "f",
        'х' => "h",
        'ц' => "c",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "sch",
        'ъ' => "",
        'ы' => "y",
        'ь' => "",
        'э' => "e",
        'ю' => "yu",
        'я' => "ya",
        _ => return None,
    };
    Some(replacement)
}

#[cfg(test)]
mod tests {
    use super::slugify;

    #[test]
    fn transliterates_cyrillic() {
        assert_eq!(slugify("Заказы"), "zakazy");
        assert_eq!(slugify("Мой Проект"), "moy-proekt");
    }

    #[test]
    fn transliterates_every_cyrillic_letter() {
        assert_eq!(
            slugify("абвгдеёжзийклмнопрстуфхцчшщъыьэюя"),
            "abvgdeezhziyklmnoprstufhcchshschyeyuya"
        );
    }

    #[test]
    fn removes_soft_and_hard_signs() {
        assert_eq!(slugify("Объект"), "obekt");
        assert_eq!(slugify("Подъезд"), "podezd");
    }

    #[test]
    fn cleans_special_characters_and_repeated_separators() {
        assert_eq!(slugify("Hello, World!"), "hello-world");
        assert_eq!(slugify("  Мой   Проект  "), "moy-proekt");
        assert_eq!(slugify("a---b"), "a-b");
        assert_eq!(slugify("a - - b"), "a-b");
    }

    #[test]
    fn trims_leading_and_trailing_separators() {
        assert_eq!(slugify("-.Hello._"), "hello");
        assert_eq!(slugify("..."), "project");
    }

    #[test]
    fn keeps_dots_and_underscores_inside() {
        assert_eq!(slugify("file_name.txt"), "file_name.txt");
    }

    #[test]
    fn falls_back_to_project() {
        assert_eq!(slugify(""), "project");
        assert_eq!(slugify("!!!"), "project");
        assert_eq!(slugify("中文"), "project");
        assert_eq!(slugify("ъь"), "project");
    }

    #[test]
    fn lowercases_latin() {
        assert_eq!(slugify("MyProject"), "myproject");
    }

    #[test]
    fn resulting_slugs_have_key_shape() {
        for input in [
            "Заказы",
            "  Мой Проект!! ",
            "a---b",
            "Ёлка",
            "...",
            "file_name.txt",
        ] {
            let slug = slugify(input);
            let first = slug.chars().next().expect("slug is never empty");
            let last = slug.chars().last().expect("slug is never empty");
            assert!(
                first.is_ascii_alphanumeric(),
                "{input:?} starts with a separator: {slug:?}"
            );
            assert!(
                last.is_ascii_alphanumeric(),
                "{input:?} ends with a separator: {slug:?}"
            );
            assert!(
                slug.chars().all(|ch| ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '.' | '_' | '-')),
                "{input:?} produced an invalid key: {slug:?}"
            );
        }
    }
}
