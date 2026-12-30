//! Accent-insensitive filtering shared by language and keyboard models.

use std::{cell::RefCell, rc::Rc};

const LATIN_GREEK_CYRILLIC_COMBINING_DIACRITICS: std::ops::RangeInclusive<char> =
    '\u{300}'..='\u{36f}';

/// Normalize case and accents without discarding CJK or Hangul distinctions.
#[must_use]
pub fn fold_search(text: &str) -> String {
    use icu::normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
    let lower = text.to_lowercase();
    let stripped = DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&lower)
        .chars()
        .filter(|c| !LATIN_GREEK_CYRILLIC_COMBINING_DIACRITICS.contains(c))
        .collect::<String>();
    ComposingNormalizerBorrowed::new_nfc().normalize(&stripped).into_owned()
}

pub(super) fn matches(
    folded_query: &str,
    haystacks: impl IntoIterator<Item = impl AsRef<str>>,
) -> bool {
    folded_query.is_empty()
        || haystacks.into_iter().any(|h| fold_search(h.as_ref()).contains(folded_query))
}

type Filter<T> = Box<dyn Fn(&T) -> bool>;

/// A source model with a separately retained, normalized search query.
pub(super) struct Searchable<T: Clone + 'static> {
    query: Rc<RefCell<String>>,
    source: Rc<slint::VecModel<T>>,
    filtered: Rc<slint::FilterModel<Rc<slint::VecModel<T>>, Filter<T>>>,
}

impl<T: Clone + 'static> Searchable<T> {
    pub(super) fn new(
        items: Vec<T>,
        haystacks: impl Fn(&T) -> Vec<slint::SharedString> + 'static,
    ) -> Self {
        let query = Rc::new(RefCell::new(String::new()));
        let source = Rc::new(slint::VecModel::from(items));
        let filter: Filter<T> = {
            let query = Rc::clone(&query);
            Box::new(move |item| {
                let query = query.borrow();
                query.is_empty() || matches(&query, haystacks(item))
            })
        };
        let filtered = Rc::new(slint::FilterModel::new(Rc::clone(&source), filter));
        Self { query, source, filtered }
    }

    pub(super) fn model(&self) -> slint::ModelRc<T> {
        slint::ModelRc::from(Rc::clone(&self.filtered))
    }

    pub(super) fn search(&self, query: &str) {
        *self.query.borrow_mut() = fold_search(query);
        self.filtered.reset();
    }

    pub(super) fn replace_items(&self, items: Vec<T>) {
        self.query.borrow_mut().clear();
        self.source.set_vec(items);
    }
}
