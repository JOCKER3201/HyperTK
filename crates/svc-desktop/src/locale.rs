//! HyperTK, no upstream counterpart: locale matching of localised keys
//! (Desktop Entry Specification 1.5, "Localized values for keys").

use std::ffi::OsString;

/// A POSIX locale name `lang_COUNTRY.ENCODING@MODIFIER`, split.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct Locale {
    pub lang: String,
    pub country: Option<String>,
    pub encoding: Option<String>,
    pub modifier: Option<String>,
}

impl Locale {
    /// Parses a locale name; `None` for an empty name, `C` and `POSIX`
    /// (no localisation).
    pub fn parse(name: &str) -> Option<Locale> {
        let name = name.trim();
        // `lang_COUNTRY.ENCODING@MODIFIER`: the modifier is split off first,
        // then the encoding, then the country.
        let (rest, modifier) = match name.split_once('@') {
            Some((rest, modifier)) => (rest, Some(modifier)),
            None => (name, None),
        };
        let (rest, encoding) = match rest.split_once('.') {
            Some((rest, encoding)) => (rest, Some(encoding)),
            None => (rest, None),
        };
        let (lang, country) = match rest.split_once('_') {
            Some((lang, country)) => (lang, Some(country)),
            None => (rest, None),
        };
        if lang.is_empty() || lang == "C" || lang == "POSIX" {
            return None;
        }
        let some = |part: Option<&str>| part.filter(|part| !part.is_empty()).map(str::to_owned);
        Some(Locale {
            lang: lang.to_owned(),
            country: some(country),
            encoding: some(encoding),
            modifier: some(modifier),
        })
    }

    /// The messages locale of the environment: the first non-empty of
    /// `LC_ALL`, `LC_MESSAGES`, `LANG` (no `setlocale`).
    pub fn from_env() -> Option<Locale> {
        Locale::from_lookup(|name| std::env::var_os(name))
    }

    /// [`Locale::from_env`] with another environment lookup.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Option<Locale> {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(lookup)
            .map(|value| value.to_string_lossy().into_owned())
            .find(|value| !value.is_empty())
            .and_then(|value| Locale::parse(&value))
    }

    /// The `[locale]` suffixes to try, best first, as the specification
    /// orders them: `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`,
    /// `lang` (each only when its parts exist; the encoding never takes part).
    pub fn candidates(&self) -> Vec<String> {
        let mut candidates = Vec::with_capacity(4);
        if let (Some(country), Some(modifier)) = (&self.country, &self.modifier) {
            candidates.push(format!("{}_{country}@{modifier}", self.lang));
        }
        if let Some(country) = &self.country {
            candidates.push(format!("{}_{country}", self.lang));
        }
        if let Some(modifier) = &self.modifier {
            candidates.push(format!("{}@{modifier}", self.lang));
        }
        candidates.push(self.lang.clone());
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(name: &str) -> Locale {
        Locale::parse(name).expect("a locale")
    }

    #[test]
    fn parses_every_part() {
        let full = locale("sr_YU.UTF-8@Latn");
        assert_eq!(full.lang, "sr");
        assert_eq!(full.country.as_deref(), Some("YU"));
        assert_eq!(full.encoding.as_deref(), Some("UTF-8"));
        assert_eq!(full.modifier.as_deref(), Some("Latn"));
        let plain = locale("de");
        assert_eq!(plain.country, None);
        assert_eq!(plain.encoding, None);
        assert_eq!(plain.modifier, None);
    }

    #[test]
    fn c_and_posix_mean_none() {
        for name in ["", "C", "POSIX", "C.UTF-8", "POSIX.UTF-8", ".UTF-8"] {
            assert_eq!(Locale::parse(name), None, "{name}");
        }
    }

    // The specification's example: `LC_MESSAGES=sr_YU@Latn` tries
    // `sr_YU@Latn`, `sr_YU`, `sr@Latn`, `sr`.
    #[test]
    fn candidates_follow_the_specification() {
        assert_eq!(
            locale("sr_YU.UTF-8@Latn").candidates(),
            ["sr_YU@Latn", "sr_YU", "sr@Latn", "sr"]
        );
        assert_eq!(locale("sr_YU").candidates(), ["sr_YU", "sr"]);
        assert_eq!(locale("sr@Latn").candidates(), ["sr@Latn", "sr"]);
        assert_eq!(locale("sr.UTF-8").candidates(), ["sr"]);
    }

    #[test]
    fn environment_order() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(*value))
            }
        };
        let all = env(&[("LC_ALL", "de_DE"), ("LC_MESSAGES", "fr"), ("LANG", "pl")]);
        assert_eq!(Locale::from_lookup(all), Some(locale("de_DE")));
        let messages = env(&[("LC_ALL", ""), ("LC_MESSAGES", "fr"), ("LANG", "pl")]);
        assert_eq!(Locale::from_lookup(messages), Some(locale("fr")));
        let lang = env(&[("LANG", "pl_PL.UTF-8")]);
        assert_eq!(Locale::from_lookup(lang), Some(locale("pl_PL.UTF-8")));
        // The first non-empty variable decides, even when it says "C".
        let c = env(&[("LC_ALL", "C"), ("LANG", "pl")]);
        assert_eq!(Locale::from_lookup(c), None);
        assert_eq!(Locale::from_lookup(env(&[])), None);
    }
}
