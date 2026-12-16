//! Real models, from `models/cache/mt` (tools/bench/mt/fetch-models.sh).

use std::path::Path;

use talktype_mt::{Lang, Translator};

const MODELS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../models/cache/mt");

#[test]
fn translates_directly_and_through_english() {
    let load = |from, to| Translator::load(Path::new(MODELS), from, to).unwrap();
    let spanish = load(Lang::En, Lang::Es)
        .translate("The weather is very good today.")
        .unwrap();
    let lower = spanish.to_lowercase();
    // Both words can mean "weather"; Bergamot has produced each on Windows.
    assert!(
        (lower.contains("tiempo") || lower.contains("clima")) && lower.contains("hoy"),
        "{spanish}"
    );
    // Two models, with different vocabulary layouts.
    let chinese = load(Lang::Es, Lang::ZhHant)
        .translate("Muchas gracias.")
        .unwrap();
    assert!(chinese.contains('謝'), "{chinese}");
}

#[test]
fn a_missing_model_is_an_error() {
    let error = Translator::load(Path::new("/nonexistent"), Lang::En, Lang::Es)
        .err()
        .unwrap();
    assert!(error.to_string().contains("en_es"), "{error}");
}
