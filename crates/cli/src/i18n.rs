//! Every message a person reads, in `en`, `pt-PT`, `es-ES` and `fr`
//! (`i18n/<locale>.json`, the server catalogues' format: nested keys,
//! `{{placeholder}}` values). `--json` output is never translated.

use std::collections::HashMap;

use serde_json::Value;

use crate::ctx::Vars;

const EN: &str = include_str!("../i18n/en.json");
const PT_PT: &str = include_str!("../i18n/pt-PT.json");
const ES_ES: &str = include_str!("../i18n/es-ES.json");
const FR: &str = include_str!("../i18n/fr.json");

/// A shipped language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    /// English, the source.
    En,
    /// European Portuguese.
    PtPt,
    /// Spanish from Spain.
    EsEs,
    /// French.
    Fr,
}

impl Locale {
    /// The full tag, also sent as `Accept-Language`.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtPt => "pt-PT",
            Self::EsEs => "es-ES",
            Self::Fr => "fr",
        }
    }

    const fn source(self) -> &'static str {
        match self {
            Self::En => EN,
            Self::PtPt => PT_PT,
            Self::EsEs => ES_ES,
            Self::Fr => FR,
        }
    }

    /// The shipped language a locale name (`pt_PT.UTF-8`, `fr-CA`, `es`)
    /// maps to: `pt*` is `pt-PT`, `es*` is `es-ES`, `fr*` is `fr`, anything
    /// else English.
    pub fn parse(value: &str) -> Self {
        let lowered = value.trim().to_ascii_lowercase();
        let name = lowered.split(['.', '@']).next().unwrap_or_default();
        match name.split(['-', '_']).next().unwrap_or_default() {
            "pt" => Self::PtPt,
            "es" => Self::EsEs,
            "fr" => Self::Fr,
            _ => Self::En,
        }
    }

    /// The language to use: `--locale`, then `CAMPBOOKS_LOCALE`, `LC_ALL`,
    /// `LC_MESSAGES` and `LANG`; English when none is set.
    pub fn detect(flag: Option<&str>, vars: &Vars) -> Self {
        let chosen = flag.filter(|value| !value.trim().is_empty()).or_else(|| {
            ["CAMPBOOKS_LOCALE", "LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|name| vars.get(name))
        });
        chosen.map_or(Self::En, Self::parse)
    }
}

/// The messages of one language, falling back to English.
pub struct Messages {
    locale: Locale,
    current: HashMap<String, String>,
    english: HashMap<String, String>,
}

impl Messages {
    /// The messages in `locale`.
    pub fn new(locale: Locale) -> Self {
        Self {
            locale,
            current: flatten(locale.source()),
            english: flatten(EN),
        }
    }

    /// The language.
    pub fn locale(&self) -> Locale {
        self.locale
    }

    /// The message `key` with each `{{name}}` replaced by its value in
    /// `args`. A missing key reads as the key itself (a unit test keeps that
    /// from happening).
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let template = self
            .current
            .get(key)
            .or_else(|| self.english.get(key))
            .map_or(key, String::as_str);
        substitute(template, args)
    }
}

/// `{ "a": { "b": "x" } }` as `{ "a.b": "x" }`.
fn flatten(source: &str) -> HashMap<String, String> {
    fn walk(prefix: &str, value: &Value, into: &mut HashMap<String, String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    let path = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    walk(&path, inner, into);
                }
            }
            Value::String(text) => {
                into.insert(prefix.to_owned(), text.clone());
            }
            _ => {}
        }
    }
    let mut messages = HashMap::new();
    if let Ok(value) = serde_json::from_str::<Value>(source) {
        walk("", &value, &mut messages);
    }
    messages
}

/// Replace each `{{name}}` of `template` in one pass; one with no value is
/// left as it is.
fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = after[..end].trim();
        if let Some((_, value)) = args.iter().find(|(known, _)| *known == name) {
            out.push_str(value);
        } else {
            out.push_str("{{");
            out.push_str(&after[..end]);
            out.push_str("}}");
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const ALL: [Locale; 4] = [Locale::En, Locale::PtPt, Locale::EsEs, Locale::Fr];

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        Vars::from_pairs(pairs.iter().copied())
    }

    /// The placeholder names of `text`.
    fn placeholders(text: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else { break };
            names.insert(after[..end].trim().to_owned());
            rest = &after[end + 2..];
        }
        names
    }

    #[test]
    fn the_four_catalogues_hold_the_same_keys_and_placeholders() {
        let english = flatten(EN);
        assert!(english.len() > 40);
        for locale in ALL {
            let messages = flatten(locale.source());
            for (key, text) in &english {
                let other = messages
                    .get(key)
                    .unwrap_or_else(|| panic!("{} lacks {key}", locale.tag()));
                assert!(!other.trim().is_empty(), "{} {key} is empty", locale.tag());
                assert_eq!(
                    placeholders(text),
                    placeholders(other),
                    "{} {key}",
                    locale.tag()
                );
            }
            for key in messages.keys() {
                assert!(
                    english.contains_key(key),
                    "{} has extra {key}",
                    locale.tag()
                );
            }
        }
    }

    #[test]
    fn every_key_the_code_asks_for_exists() {
        let english = flatten(EN);
        let sources = [
            include_str!("api.rs"),
            include_str!("callback.rs"),
            include_str!("cli.rs"),
            include_str!("commands.rs"),
            include_str!("ctx.rs"),
            include_str!("dates.rs"),
            include_str!("day.rs"),
            include_str!("discovery.rs"),
            include_str!("login.rs"),
            include_str!("net.rs"),
            include_str!("session.rs"),
            include_str!("workspaces.rs"),
        ];
        let mut found = 0;
        for source in sources {
            let production = source.split("#[cfg(test)]").next().unwrap_or_default();
            let mut rest = production;
            while let Some(at) = rest.find(".t(") {
                let after = rest[at + 3..].trim_start();
                rest = after;
                let Some(quoted) = after.strip_prefix('"') else {
                    continue;
                };
                let key = quoted.split('"').next().unwrap_or_default();
                assert!(english.contains_key(key), "no message {key}");
                found += 1;
            }
        }
        assert!(found > 30, "only {found} keys found");
    }

    #[test]
    fn locales_come_from_the_flag_then_the_environment() {
        assert_eq!(Locale::parse("pt_PT.UTF-8"), Locale::PtPt);
        assert_eq!(Locale::parse("pt-BR"), Locale::PtPt);
        assert_eq!(Locale::parse("es_MX"), Locale::EsEs);
        assert_eq!(Locale::parse("fr_CA.UTF-8@euro"), Locale::Fr);
        assert_eq!(Locale::parse("de_DE.UTF-8"), Locale::En);
        assert_eq!(Locale::parse("C"), Locale::En);
        assert_eq!(Locale::parse(""), Locale::En);
        let env = vars(&[("LANG", "fr_FR.UTF-8"), ("LC_ALL", "es_ES.UTF-8")]);
        assert_eq!(Locale::detect(None, &env), Locale::EsEs, "LC_ALL wins");
        assert_eq!(
            Locale::detect(Some("pt"), &env),
            Locale::PtPt,
            "the flag wins"
        );
        let env = vars(&[("CAMPBOOKS_LOCALE", "fr"), ("LC_ALL", "es_ES")]);
        assert_eq!(Locale::detect(None, &env), Locale::Fr);
        assert_eq!(Locale::detect(None, &vars(&[("LANG", "")])), Locale::En);
        assert_eq!(Locale::detect(None, &vars(&[])), Locale::En);
    }

    #[test]
    fn placeholders_are_filled_in_one_pass() {
        assert_eq!(
            substitute("a {{x}} b {{y}} {{z}}", &[("x", "1"), ("y", "{{x}}")]),
            "a 1 b {{x}} {{z}}"
        );
        assert_eq!(substitute("open {{x", &[("x", "1")]), "open {{x");
        let pt = Messages::new(Locale::PtPt);
        assert_eq!(
            pt.t("errors.not_signed_in", &[]),
            "Não tem sessão iniciada. Execute `campbooks login`."
        );
        assert_eq!(
            Messages::new(Locale::En).t("nope.nothing", &[]),
            "nope.nothing"
        );
    }
}
