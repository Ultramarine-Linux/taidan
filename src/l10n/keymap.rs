//! Keyboard selection, persistence, and coalesced application.

use std::rc::Rc;

use super::search::Searchable;

/// A complete keyboard selection and whether it also updates the system layout.
#[derive(Debug, PartialEq, Eq)]
struct KeymapRequest {
    layout: String,
    variant: Option<String>,
    also_system: bool,
}

impl KeymapRequest {
    /// Keep the latest selection without losing a pending system update.
    fn merge(self, newer: Self) -> Self {
        Self { also_system: self.also_system || newer.also_system, ..newer }
    }

    /// Save the selection without invoking desktop configuration tools.
    fn save(&self) {
        let mut settings = crate::SETTINGS.write();
        settings.kb_layout.clone_from(&self.layout);
        settings.kb_variant.clone_from(&self.variant);
        if self.also_system {
            settings.kb_picked = true;
        }
    }

    /// Whether this selection needs a second, Latin keyboard layout.
    fn has_latin_fallback(&self) -> bool {
        libtaidan::i18n::XkbKeymap::new(&self.layout, self.variant.as_deref()).has_latin_fallback()
    }

    /// Apply the selection on the worker and publish system-save status.
    fn apply(self, ui: &slint::Weak<crate::ui::AppWindow>) {
        let Self { layout, variant, also_system } = self;
        let request = libtaidan::i18n::KeymapRequest {
            user: None,
            layout: &layout,
            variant: variant.as_deref(),
            also_system,
        };
        let saved = crate::RT
            .block_on(request.apply())
            .inspect_err(|e| tracing::error!(?e, layout, ?variant, "cannot set keymap"))
            .unwrap_or(true);
        if also_system {
            crate::ui::on_ui(ui, move |ui| {
                use slint::ComponentHandle as _;
                ui.global::<crate::ui::Lang<'_>>().set_keymap_not_saved(!saved);
            });
        }
    }
}

/// Serializes keyboard updates while coalescing rapid changes.
struct KeymapSetter(std::sync::mpsc::Sender<KeymapRequest>);

impl KeymapSetter {
    fn new(ui: slint::Weak<crate::ui::AppWindow>) -> Self {
        Self(crate::ui::latest_worker(KeymapRequest::merge, move |req: KeymapRequest| {
            req.apply(&ui);
        }))
    }

    /// Persist and enqueue one complete request, then update the fallback indicator.
    fn set(&self, lang: &crate::ui::Lang<'_>, request: KeymapRequest) {
        request.save();
        let fallback = request.has_latin_fallback();
        if let Err(e) = self.0.send(request) {
            tracing::error!(?e, "keymap worker is gone");
        }
        lang.set_latin_fallback(fallback);
    }
}

/// Select the first layout or variant from a system comma-separated list.
fn first_of_comma_list(list: &str) -> Option<String> {
    let first = list.split(',').next().unwrap_or_default().trim();
    (!first.is_empty()).then(|| first.to_owned())
}

/// Read the initial layout and variant without replacing a multi-layout system configuration.
fn system_keymap() -> Option<(String, Option<String>)> {
    let km = crate::RT.block_on(libtaidan::i18n::XkbKeymap::system())?;
    let keymap = first_of_comma_list(&km.layouts).map(|l| (l, first_of_comma_list(&km.variants)));
    tracing::debug!(?keymap, "System keymap");
    keymap
}

/// Build alphabetically sorted layouts and variants, placing US first.
fn sorted_keymaps() -> Vec<crate::ui::Keymap> {
    use crate::ui::{Keymap, KeymapVariant};
    use itertools::Itertools;
    use slint::{ModelRc, ToSharedString, VecModel};
    libtaidan::i18n::LAYOUTS
        .entries()
        .map(|(id, layout)| Keymap {
            id: id.to_shared_string(),
            name: layout.name.to_shared_string(),
            variants: ModelRc::new(
                layout
                    .variants
                    .entries()
                    .map(|(id, name)| KeymapVariant {
                        id: id.to_shared_string(),
                        name: name.to_shared_string(),
                    })
                    .sorted_by(|a, b| a.name.cmp(&b.name))
                    .collect::<VecModel<_>>(),
            ),
        })
        .sorted_by_key(|km| (km.id != "us", km.name.clone()))
        .collect_vec()
}

/// Initialize keyboard models and callbacks using complete selection requests.
pub(super) fn initialize(ui: &slint::Weak<crate::ui::AppWindow>, lang: &crate::ui::Lang<'_>) {
    use crate::ui::{Keymap, KeymapVariant};
    use slint::{ComponentHandle, Model};
    let keymaps = sorted_keymaps();
    let system = system_keymap();
    let initial = system
        .as_ref()
        .and_then(|(layout, _)| keymaps.iter().find(|km| km.id == layout.as_str()))
        .or_else(|| keymaps.first())
        .expect("no keymaps")
        .clone();
    let initial_variant = system
        .and_then(|(layout, variant)| (layout == initial.id.as_str()).then_some(variant)?)
        .and_then(|variant| initial.variants.iter().find(|v| v.id == variant.as_str()))
        .unwrap_or_default();

    let keymaps = Searchable::new(keymaps, |km: &Keymap| vec![km.id.clone(), km.name.clone()]);
    lang.set_keymaps(keymaps.model());
    lang.on_filter_keymaps(move |q| keymaps.search(&q));

    let variants =
        Rc::new(Searchable::new(initial.variants.iter().collect(), |v: &KeymapVariant| {
            vec![v.id.clone(), v.name.clone()]
        }));
    lang.set_variants(variants.model());
    lang.on_filter_variants({
        let variants = Rc::clone(&variants);
        move |q| variants.search(&q)
    });

    let setter = Rc::new(KeymapSetter::new(ui.clone()));
    let request = KeymapRequest {
        layout: initial.id.to_string(),
        variant: (!initial_variant.id.is_empty()).then(|| initial_variant.id.to_string()),
        also_system: false,
    };
    if crate::install::is_dev_session() {
        request.save();
        lang.set_latin_fallback(request.has_latin_fallback());
    } else {
        // KWin doesn't follow the system's layout.
        setter.set(lang, request);
    }
    lang.set_current_keymap(initial);
    lang.set_current_variant(initial_variant);
    lang.on_select_keymap({
        let (ui, setter) = (ui.clone(), Rc::clone(&setter));
        move |km| {
            let Some(ui) = ui.upgrade() else { return };
            let lang = ui.global::<crate::ui::Lang<'_>>();
            if km.id == lang.get_current_keymap().id {
                return;
            }
            variants.replace_items(km.variants.iter().collect());
            lang.set_current_variant(KeymapVariant::default());
            setter.set(
                &lang,
                KeymapRequest { layout: km.id.to_string(), variant: None, also_system: true },
            );
            lang.set_current_keymap(km);
        }
    });
    lang.on_select_variant({
        let ui = ui.clone();
        move |variant| {
            let Some(ui) = ui.upgrade() else { return };
            let lang = ui.global::<crate::ui::Lang<'_>>();
            setter.set(
                &lang,
                KeymapRequest {
                    layout: lang.get_current_keymap().id.to_string(),
                    variant: (!variant.id.is_empty()).then(|| variant.id.to_string()),
                    also_system: true,
                },
            );
            lang.set_current_variant(variant);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_selection_keeps_a_pending_system_update() {
        let old = KeymapRequest { layout: "us".to_owned(), variant: None, also_system: true };
        let new = KeymapRequest {
            layout: "de".to_owned(),
            variant: Some("nodeadkeys".to_owned()),
            also_system: false,
        };
        assert_eq!(
            old.merge(new),
            KeymapRequest {
                layout: "de".to_owned(),
                variant: Some("nodeadkeys".to_owned()),
                also_system: true,
            }
        );
    }

    #[test]
    fn latin_fallback_belongs_to_the_selected_layout() {
        let request = |layout: &str| KeymapRequest {
            layout: layout.to_owned(),
            variant: None,
            also_system: false,
        };
        assert!(!request("us").has_latin_fallback());
        assert!(request("ru").has_latin_fallback());
    }
}
