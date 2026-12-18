//! Match the release's language choice once at startup. Background work
//! and every Reactor window see the same language until the next launch.
use std::{fmt::Display, sync::OnceLock};
use windows::{
    Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
    core::PWSTR,
};

#[allow(dead_code, non_upper_case_globals)]
pub mod strings {
    include!(concat!(env!("OUT_DIR"), "/resources.rs"));
}
use strings::LANGUAGES;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Language(usize);

impl Language {
    // UI index 0 = system, remaining entries follow SettingsPage.xaml.
    pub fn choice(index: usize) -> Option<Self> {
        (index <= LANGUAGES.len()).then_some(Self(index))
    }
    pub fn parse(tag: &str) -> Self {
        LANGUAGES
            .iter()
            .position(|(value, _)| value.eq_ignore_ascii_case(tag.trim()))
            .map(|i| Self(i + 1))
            .unwrap_or_default()
    }
    pub fn tag(self) -> &'static str {
        if self.0 == 0 {
            "system"
        } else {
            LANGUAGES[self.0 - 1].0
        }
    }
    pub fn index(self) -> usize {
        self.0
    }
    pub fn names() -> impl Iterator<Item = &'static str> {
        std::iter::once(text(&strings::SettingsThemeSystem))
            .chain(LANGUAGES.iter().map(|&(_, name)| name))
    }
}

fn match_tag(tag: &str) -> Option<usize> {
    let language = tag.split(['-', '_']).next()?;
    LANGUAGES
        .iter()
        .position(|(v, _)| v.split('-').next().unwrap().eq_ignore_ascii_case(language))
}

fn system() -> Option<usize> {
    let (mut count, mut len) = (0, 0);
    // SAFETY: the Windows API sizes a UTF-16 multi-string in code units,
    // then fills at most that many units. A change between calls is safe.
    let mut data = unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len).ok()?;
        if !(2..=65536).contains(&len) {
            return None;
        }
        let mut data = vec![0u16; len as usize];
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(data.as_mut_ptr())),
            &mut len,
        )
        .ok()?;
        data
    };
    data.truncate(len as usize);
    data.split(|u| *u == 0)
        .take(count as usize)
        .find_map(|tag| match_tag(&String::from_utf16_lossy(tag)))
}

static ACTIVE: OnceLock<(Language, usize)> = OnceLock::new();
pub fn init(language: Language) {
    ACTIVE.get_or_init(|| {
        (
            language,
            language.index().checked_sub(1).or_else(system).unwrap_or(1),
        )
    });
}
pub fn preference() -> Language {
    ACTIVE.get().map(|v| v.0).unwrap_or_default()
}

/// Group integer pixel counts according to the selected interface language.
pub fn count(n: u32) -> String {
    let tag = LANGUAGES[ACTIVE.get().map_or(0, |v| v.1)].0;
    let separator = match tag {
        "de-DE" | "es-ES" | "it-IT" | "pt-BR" => '.',
        "fr-FR" => '\u{202f}',
        "pl-PL" | "ru-RU" | "uk-UA" => '\u{a0}',
        _ => ',',
    };
    let mut text = n.to_string();
    let mut i = text.len();
    while i > 3 {
        i -= 3;
        text.insert(i, separator);
    }
    text
}

// Carry the RESW argument count through to each call site at compile time.
pub struct Row<const N: usize>([&'static str; LANGUAGES.len()]);

impl<const N: usize> Row<N> {
    fn active(&self) -> &'static str {
        self.0[ACTIVE.get().map_or(0, |v| v.1)]
    }
    pub fn format(&self, values: [&dyn Display; N]) -> String {
        render(self.active(), &values)
    }
}
pub fn text(row: &Row<0>) -> &'static str {
    row.active()
}

// Format numbered RESW placeholders in a single pass. File names and
// diagnostic text can contain braces and must not be parsed as templates.
fn render(template: &str, args: &[&dyn Display]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((prefix, tail)) = rest.split_once('{') {
        out.push_str(prefix);
        if let Some((token, after)) = tail.split_once('}')
            && let Ok(i) = token.parse::<usize>()
            && let Some(value) = args.get(i)
        {
            let _ = write!(out, "{value}");
            rest = after;
        } else {
            out.push('{');
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

macro_rules! tr {
    ($key:ident) => { $crate::i18n::text(&$crate::i18n::strings::$key) };
    ($key:ident, $($arg:expr),+ $(,)?) => {
        $crate::i18n::strings::$key.format([$(&$arg),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn language_order_and_fallback() {
        assert_eq!(Language::parse("unknown"), Language::default());
        assert_eq!(Language::parse("de-de").index(), 4);
        assert_eq!(match_tag("zh-Hans-CN"), Some(0));
        assert_eq!(match_tag("en-GB"), Some(1));
        assert_eq!(match_tag("pt-PT"), Some(7));
        assert_eq!(match_tag("xx"), None);
        assert!(Language::choice(13).is_none());
        for (i, (tag, _)) in LANGUAGES.iter().enumerate() {
            assert_eq!(Language::choice(i + 1).unwrap().tag(), *tag);
            assert_eq!(Language::parse(tag).index(), i + 1);
        }
    }
    #[test]
    fn filename_braces_remain_literal() {
        assert_eq!(
            render("{1} {0} {0}", &[&"x{1}.jpg", &42]),
            "42 x{1}.jpg x{1}.jpg"
        );
    }
}
