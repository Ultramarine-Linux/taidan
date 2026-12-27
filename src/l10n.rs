//! Runtime l10n module.
mod keymap;
mod search;

use i18n_embed::fluent::{FluentLanguageLoader, fluent_language_loader};
use i18n_embed::{FileSystemAssets, LanguageLoader as _, unic_langid::LanguageIdentifier};
use icu::experimental::displaynames as dn;
use itertools::Itertools;
use parking_lot::RwLock;
use search::Searchable;
pub use search::fold_search;
#[cfg(test)]
use search::matches;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

#[cfg(not(debug_assertions))]
const PO_PATH: &str = "/usr/share/taidan/po/";

#[cfg(debug_assertions)]
const PO_PATH: &str = "po/";

type B = Box<dyn i18n_embed::I18nAssets + Send + Sync>;

static PO_ASSETS: LazyLock<Arc<B>> = LazyLock::new(|| {
    Arc::new(
        FileSystemAssets::try_new(PO_PATH)
            .inspect_err(|e| tracing::error!(?e, "Cannot load assets in {PO_PATH}"))
            .inspect_err(|_| tracing::warn!("Falling back to global compile-time assets"))
            .map_or_else(|_| Box::new(crate::Localizations) as B, |a| Box::new(a) as B),
    )
});

// i18n_embed's `available_languages` can't list a `FileSystemAssets`
static PO_AVAILABLE_LANGS: LazyLock<Vec<LanguageIdentifier>> =
    LazyLock::new(|| po_langs(&***PO_ASSETS));

fn po_langs(assets: &dyn i18n_embed::I18nAssets) -> Vec<LanguageIdentifier> {
    let loader = fluent_language_loader!();
    let langs = crate::AVAILABLE_LANGS
        .iter()
        .filter(|li| !assets.get_files(&format!("{li}/{}.ftl", loader.domain())).is_empty())
        .cloned()
        .collect_vec();
    if langs.len() < crate::AVAILABLE_LANGS.len() {
        tracing::warn!(?langs, "some translations are missing in {PO_PATH}");
    }
    langs
}

#[must_use]
pub fn new_loader(langs: Vec<LanguageIdentifier>) -> FluentLanguageLoader {
    let loader = fluent_language_loader!();
    let fallback = loader.fallback_language().clone();
    let mut present =
        langs.iter().filter(|li| PO_AVAILABLE_LANGS.contains(li)).cloned().collect_vec();
    if present.is_empty() {
        present = vec![fallback.clone()];
    }
    let Err(e) = loader.load_languages(&***PO_ASSETS, &present) else { return loader };
    tracing::error!(
        ?e,
        ?present,
        "cannot load the translations in {PO_PATH}, using the embedded ones"
    );
    let fresh_loader = fluent_language_loader!();
    let mut embedded =
        langs.into_iter().filter(|li| crate::AVAILABLE_LANGS.contains(li)).collect_vec();
    if embedded.is_empty() {
        embedded = vec![fallback];
    }
    if let Err(e) = fresh_loader.load_languages(&crate::Localizations, &embedded) {
        tracing::error!(?e, ?embedded, "cannot load the embedded translations either");
    }
    fresh_loader
}

pub static PO_LOADER: LazyLock<RwLock<FluentLanguageLoader>> = LazyLock::new(|| {
    RwLock::new(new_loader(
        poly_l10n::system_want_langids()
            .flat_map(|li| crate::LOCALE_SOLVER.solve_locale(li))
            .filter(|li| PO_AVAILABLE_LANGS.contains(li))
            .collect_vec(),
    ))
});

#[derive(Debug)]
pub struct LanguageRow {
    pub locale: &'static str,
    pub native_name: &'static str,
    pub en_name: &'static str,
}

taidan_proc_macros::comptime_localedef_langrows!(LANGS);

impl LanguageRow {
    fn is_legacy_glibc_alias(&self) -> bool {
        let has_territory = self.locale.contains('-');
        let is_bare_language_code = self.locale.len() <= 3;
        !has_territory && !is_bare_language_code
    }

    fn bcp47(&self) -> slint::SharedString {
        self.locale.replace('_', "-").into()
    }
}

const OWO_TAG: &str = "en-Xowo";
const OWO_LOCALE: &str = "en-owo";

#[must_use]
pub fn without_codeset(locale: &str) -> &str {
    locale.split_once('.').map_or(locale, |(name, _)| name)
}

#[must_use]
pub fn icu_tag(locale: &str) -> &str {
    if locale == OWO_LOCALE { "en-US" } else { locale }
}

fn posix_locale(lang: &str) -> Option<String> {
    let tag = without_codeset(lang);
    if tag == OWO_TAG {
        return Some("en_US.UTF-8".to_owned());
    }
    if tag.is_empty() || tag.split('-').any(|part| part.starts_with('X')) {
        return None;
    }
    Some(format!("{}.UTF-8", tag.replace('-', "_")))
}

const CROSS_LANGUAGE_FALLBACKS: &[(&str, &str)] = &[("yue", "zh-Hant")];

fn ui_langs(
    locale: LanguageIdentifier,
    available: &[LanguageIdentifier],
) -> Vec<LanguageIdentifier> {
    let base = locale.language;
    let extra = CROSS_LANGUAGE_FALLBACKS
        .iter()
        .filter(move |(lang, _)| base.as_str() == *lang)
        .filter_map(|(_, fallback)| fallback.parse::<LanguageIdentifier>().ok());
    std::iter::once(locale.clone())
        .chain(
            crate::LOCALE_SOLVER.solve_locale(locale).into_iter().filter(|li| li.language == base),
        )
        .chain(extra)
        .chain("en-US".parse::<LanguageIdentifier>().ok())
        .filter(|li| available.contains(li))
        .unique()
        .collect_vec()
}

pub fn set_lang(lang: &str) -> String {
    let mut shown = "en-US".to_owned();
    if let Ok(locale) = without_codeset(lang)
        .parse::<LanguageIdentifier>()
        .inspect_err(|e| tracing::error!(?e, ?lang, "Cannot apply language"))
    {
        tracing::info!(?locale, lang, "Using selected locale");
        let locales = ui_langs(locale, &crate::AVAILABLE_LANGS);
        if let Some(first) = locales.first() {
            shown = first.to_string();
        }
        *PO_LOADER.write() = new_loader(locales);
    }
    let posix = posix_locale(lang);
    if let Some(posix) = &posix {
        crate::a11y::language_changed(posix);
    }
    crate::SETTINGS.write().locale = posix.unwrap_or_default();
    shown
}

fn is_rtl(lang: &str) -> bool {
    icu::locale::LanguageIdentifier::try_from_str(without_codeset(lang))
        .inspect_err(|e| tracing::error!(?e, lang, "cannot parse locale for its direction"))
        .is_ok_and(|li| icu::locale::LocaleDirectionality::new_extended().is_right_to_left(&li))
}

thread_local! {
    static LANG_DISPLAY_HDL: RefCell<
        Option<(String, dn::multi::LocaleDisplayNamesFormatter)>,
    > = const { RefCell::new(None) };
}

fn display_hdl<T>(
    current_lang: &crate::ui::Language,
    f: impl FnOnce(&dn::multi::LocaleDisplayNamesFormatter) -> T,
) -> T {
    LANG_DISPLAY_HDL.with_borrow_mut(|hdl| {
        if let Some((lang, hdl)) = hdl.as_ref()
            && lang == current_lang.locale.as_str()
        {
            f(hdl)
        } else {
            let mut opt = dn::DisplayNamesOptions::default();
            opt.style = Some(dn::Style::Short);
            let locale = icu::locale::Locale::try_from_str(icu_tag(&current_lang.locale))
                .unwrap_or_else(|e| panic!("cannot parse locale {current_lang:?}: {e}"));
            assert_ne!(locale, icu::locale::Locale::UNKNOWN, "locale {current_lang:?} is unk");

            let fmt = dn::multi::LocaleDisplayNamesFormatter::try_new((&locale).into(), opt)
                .or_else(|e| {
                    tracing::debug!(?e, ?locale, "no display names, using English ones");
                    dn::multi::LocaleDisplayNamesFormatter::try_new(
                        icu::locale::locale!("en-US").into(),
                        opt,
                    )
                })
                .expect("cannot get hdl");
            let res = f(&fmt);
            *hdl = Some((current_lang.locale.to_string(), fmt));
            res
        }
    })
}

fn strip_legacy_tt_tags(translated: &str) -> String {
    translated.replace("<tt>", "").replace("</tt>", "")
}

fn refresh_localized_time_zone_names(ui: &crate::ui::AppWindow) {
    use slint::ComponentHandle as _;
    let tz = ui.global::<crate::ui::Tz<'_>>();
    if !tz.get_current().id.is_empty() {
        tz.invoke_refresh();
    }
}

pub fn initialize_ui(ui: &slint::Weak<crate::ui::AppWindow>, lang: &crate::ui::Lang<'_>) {
    use crate::ui::{FluentArg, Language};
    use slint::{ComponentHandle, Model, ToSharedString};
    lang.on__t(|id, args, _current_language| {
        tracing::trace!(?id);
        let mut fargs = fluent::FluentArgs::new();
        args.iter().for_each(|FluentArg { key, value }| {
            fargs.set(key.to_string(), value.to_string());
        });
        let s = PO_LOADER.read().get_args_fluent(&id, Some(&fargs));
        strip_legacy_tt_tags(&s).into()
    });
    let initial = poly_l10n::system_want_langids()
        .find_map(|li| {
            let tag = li.to_string();
            LANGS.iter().find(|row| row.bcp47() == tag)
        })
        .or_else(|| LANGS.iter().find(|lang| lang.locale == "en-US"))
        .expect("no english");
    let shown_translation = set_lang(&initial.bcp47());
    lang.set_rtl(is_rtl(&shown_translation));
    lang.set_current_language(Language {
        locale: initial.bcp47(),
        native_name: initial.native_name.to_shared_string(),
    });
    lang.on__name(|lang, current_language| display_name(&lang, &current_language));
    init_language_list(ui, lang);
    lang.on_set_lang({
        let ui = ui.clone();
        move |lang| {
            let loaded = set_lang(if lang.locale == OWO_LOCALE { OWO_TAG } else { &lang.locale });
            if let Some(ui) = ui.upgrade() {
                ui.global::<crate::ui::Lang<'_>>().set_rtl(is_rtl(&loaded));
                crate::ims::follow_locale_unless_picked(&ui);
            }
            crate::ui::on_ui(&ui, |ui| {
                refresh_localized_time_zone_names(&ui);
                ui.window().request_redraw();
            });
        }
    });
    keymap::initialize(ui, lang);
}

fn init_language_list(ui: &slint::Weak<crate::ui::AppWindow>, lang: &crate::ui::Lang<'_>) {
    use crate::ui::Language;
    use slint::{ComponentHandle, ToSharedString};
    let all_langs = LANGS
        .iter()
        .filter(|row| row.locale == OWO_LOCALE || !row.is_legacy_glibc_alias())
        .map(|row| Language {
            locale: row.bcp47(),
            native_name: row.native_name.to_shared_string(),
        })
        .collect_vec();
    let query_lang = Rc::new(RefCell::new(None::<Language>));
    let languages = Searchable::new(all_langs, {
        let query_lang = Rc::clone(&query_lang);
        move |row: &Language| {
            let shown_in = query_lang.borrow().clone().unwrap_or_else(|| row.clone());
            vec![row.locale.clone(), row.native_name.clone(), display_name(row, &shown_in)]
        }
    });
    lang.set_languages(languages.model());
    lang.on_filter_languages({
        let ui = ui.clone();
        move |q| {
            *query_lang.borrow_mut() =
                ui.upgrade().map(|ui| ui.global::<crate::ui::Lang<'_>>().get_current_language());
            languages.search(&q);
        }
    });
}

fn display_name(
    lang: &crate::ui::Language,
    current_language: &crate::ui::Language,
) -> slint::SharedString {
    use slint::ToSharedString;
    if lang.locale == OWO_LOCALE {
        return "OWO".into();
    }
    let Ok(locale) = icu::locale::Locale::try_from_str(&lang.locale)
        .inspect_err(|e| tracing::error!(?lang, ?e, "cannot parse locale"))
    else {
        return lang.native_name.clone();
    };
    display_hdl(current_language, |hdl| hdl.of(&locale).to_shared_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ignores_accents() {
        let found = |query: &str, text: &str| matches(&fold_search(query), [text]);
        assert!(found("sao paulo", "São Paulo"));
        assert!(found("SÃO", "sao paulo"));
        assert!(found("francais", "Français"));
        assert!(found("mexico", "México"));
        assert!(found("cestina", "Čeština"));
        assert!(found("ελληνικα", "Ελληνικά"));
        assert!(found("istanbul", "İstanbul"));
    }

    #[test]
    fn search_leaves_cjk_and_hangul_alone() {
        let found = |query: &str, text: &str| matches(&fold_search(query), [text]);
        assert!(found("日本", "日本語"));
        assert!(found("が", "がっこう"));
        assert!(!found("か", "が"));
        assert!(found("한국", "한국어"));
        assert!(!found("하", "한"));
        assert_eq!(fold_search("東京"), "東京");
    }

    #[test]
    fn languages_without_icu_names_are_listed() {
        let has = |tag: &str| LANGS.iter().any(|row| row.bcp47() == tag);
        let build_machine_has_ka_ge = std::process::Command::new("localedef")
            .arg("--list-archive")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l == "ka_GE.utf8"));
        if build_machine_has_ka_ge {
            assert!(has("ka-GE"));
        }
        assert!(LANGS.len() > 200, "{}", LANGS.len());
    }

    #[test]
    fn translations_load_from_disk() {
        let assets = FileSystemAssets::try_new("po/").unwrap();
        let langs = po_langs(&assets);
        let fr: LanguageIdentifier = "fr".parse().unwrap();
        assert!(langs.contains(&fr), "{langs:?}");
        assert_eq!(langs.len(), crate::AVAILABLE_LANGS.len(), "{langs:?}");
        let loader = fluent_language_loader!();
        loader.load_languages(&assets, std::slice::from_ref(&fr)).unwrap();
        assert_eq!(loader.current_language(), fr);
        let en = fluent_language_loader!();
        en.load_languages(&assets, &[en.fallback_language().clone()]).unwrap();
        assert_ne!(loader.get("page-welcome-go"), en.get("page-welcome-go"));
    }

    #[test]
    fn ui_fallbacks() {
        let langs = |tag: &str| {
            ui_langs(tag.parse().unwrap(), &crate::AVAILABLE_LANGS)
                .iter()
                .map(ToString::to_string)
                .collect_vec()
        };
        assert_eq!(langs("pt-BR"), ["en-US"]);
        assert_eq!(langs("es-MX").first().map(String::as_str), Some("es"));
        assert_eq!(langs("es-MX").last().map(String::as_str), Some("en-US"));
        assert_eq!(langs("en-Xowo"), ["en-Xowo", "en-US"]);
        assert_eq!(langs("zh-TW").first().map(String::as_str), Some("zh-Hant"));
        let yue = langs("yue-HK");
        assert_eq!(yue.last().map(String::as_str), Some("en-US"));
        assert!(yue.contains(&"zh-Hant".to_owned()), "{yue:?}");
        for tag in ["pt-BR", "es-MX", "zh-TW", "yue-HK", "de-DE"] {
            assert!(langs(tag).iter().all(|l| {
                l == "en-US" || l.split('-').next() == tag.split('-').next() || l == "zh-Hant"
            }));
        }
    }

    #[test]
    fn rtl_languages() {
        for lang in ["ar", "ar-EG", "fa-IR", "he-IL", "ur-PK", "ps", "yi", "ckb-IQ", "ug-CN", "dv"]
        {
            assert!(is_rtl(lang), "{lang} is right to left");
        }
        for lang in ["en-US", "de-DE", "ja-JP", "zh-TW", "en-owo", "uz-UZ"] {
            assert!(!is_rtl(lang), "{lang} is left to right");
        }
    }

    #[test]
    fn posix_locales() {
        assert_eq!(posix_locale("pt-BR").as_deref(), Some("pt_BR.UTF-8"));
        assert_eq!(posix_locale("eo").as_deref(), Some("eo.UTF-8"));
        assert_eq!(posix_locale("en-Xowo").as_deref(), Some("en_US.UTF-8"));
    }
}
