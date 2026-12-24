//! RED specification: routing data to the model.
//!
//! The main invariant of the project: personal data do not go to the provider with external
//! retention — that is, they never fall into a cheap external fallback.
//! `DataClass::permits_model` announced `todo!()`; tests must fail.

use stellwerk_core::contract::{DataClass, ModelBinding, RetentionClass};

fn binding(id: &str, data_class: DataClass, retention: RetentionClass) -> ModelBinding {
    ModelBinding {
        id: id.to_owned(),
        provider: "neuraldeep".to_owned(),
        model_id: id.to_owned(),
        data_class,
        retention,
        context_window: 46_112,
        max_output: 8_192,
        budget_tokens_per_task: 40_000,
    }
}

/// Personal data cannot be given to models with retention.
/// Big Pickle in `.omo/omo.jsonc` — exactly such fallback: cheap and external.
#[test]
fn personal_data_never_goes_to_third_party_retention() {
    for model in ["big-pickle", "external-cheap", "public-fallback"] {
        let target = binding(model, DataClass::Personal, RetentionClass::ThirdParty);
        assert!(
            !DataClass::Personal.permits_model(&target),
            "Personal data should not go into {model}"
        );
    }
}

/// Personal data are allowed to be processed by their model.
#[test]
fn personal_data_is_allowed_on_first_party_models() {
    let own = binding(
        "qwen-local",
        DataClass::Personal,
        RetentionClass::FirstParty,
    );
    assert!(DataClass::Personal.permits_model(&own));
}

/// Internal project data are also not for outsiders.
#[test]
fn internal_data_does_not_go_to_third_party_retention() {
    let external = binding("mimo", DataClass::Internal, RetentionClass::ThirdParty);
    assert!(!DataClass::Internal.permits_model(&external));
    let own = binding(
        "qwen-local",
        DataClass::Internal,
        RetentionClass::FirstParty,
    );
    assert!(DataClass::Internal.permits_model(&own));
}

/// Public data are allowed anywhere — otherwise, they cannot be used effectively.
/// External models are completely ignored.
#[test]
fn public_data_is_allowed_anywhere() {
    for retention in [RetentionClass::FirstParty, RetentionClass::ThirdParty] {
        let target = binding("space-bunny", DataClass::Public, retention);
        assert!(DataClass::Public.permits_model(&target));
    }
}

/// Binding declares a sensitivity threshold: binding, declared as Public,
/// It cannot process Internal even with FirstParty retention.
#[test]
fn binding_cannot_exceed_its_declared_data_class() {
    let narrow = binding("public-only", DataClass::Public, RetentionClass::FirstParty);
    assert!(!DataClass::Internal.permits_model(&narrow));
    assert!(!DataClass::Personal.permits_model(&narrow));
    assert!(DataClass::Public.permits_model(&narrow));
}

/// The "data × provider" matrix is read as a table to interpret the rule.
#[test]
fn routing_matrix() {
    let mut matrix = Vec::new();
    for data in [DataClass::Public, DataClass::Internal, DataClass::Personal] {
        for retention in [RetentionClass::FirstParty, RetentionClass::ThirdParty] {
            for declared in [DataClass::Public, DataClass::Internal, DataClass::Personal] {
                let target = binding("m", declared, retention);
                matrix.push((data, retention, declared, data.permits_model(&target)));
            }
        }
    }
    // Two rules covering the entire matrix:
    //  (1) data cannot exceed the binding threshold;
    //  (2) Public — the only class allowed for ThirdParty.
    for (data, retention, declared, actual) in matrix {
        let expected = data <= declared
            && (retention == RetentionClass::FirstParty || data == DataClass::Public);
        assert_eq!(
            actual, expected,
            "data={data:?} retention={retention:?} declared={declared:?}"
        );
    }
}

#[test]
fn data_class_is_ordered() {
    assert!(DataClass::Public < DataClass::Internal);
    assert!(DataClass::Internal < DataClass::Personal);
}
