//! The schema of `--ready` and its parser agree: a text is accepted by the pattern that
//! `poet-proc schema` prints exactly when the probe crate reads it. Fixed seed, fixed cases.

use poet_proc_probe::NetProbe;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

fn config() -> Config {
    Config {
        cases: 2048,
        rng_seed: RngSeed::Fixed(0x7365_7175_6573_7472),
        failure_persistence: None,
        ..Config::default()
    }
}

fn validator() -> jsonschema::Validator {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_poet-proc"))
        .arg("schema")
        .output()
        .expect("run poet-proc schema");
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut probe = document["input"]["ready_probe"].clone();
    probe["$schema"] = document["$schema"].clone();
    jsonschema::validator_for(&probe).expect("a valid schema")
}

/// Texts near a probe: each kind, then pieces that are valid, or nearly.
fn near_probe() -> impl Strategy<Value = String> {
    let kind = prop_oneof![
        Just("tcp:"),
        Just("http://"),
        Just("https://"),
        Just("tcp"),
        Just("")
    ];
    let piece = prop_oneof![
        Just("127.0.0.1".to_string()),
        Just("localhost".to_string()),
        Just("[::1]".to_string()),
        Just("[]".to_string()),
        Just(":".to_string()),
        Just("/".to_string()),
        Just("?".to_string()),
        Just("[".to_string()),
        Just("]".to_string()),
        Just(" ".to_string()),
        Just("\u{e9}".to_string()),
        "[0-9]{1,6}",
        "[a-z.]{1,6}",
        "[!-~]{1,4}",
    ];
    (kind, prop::collection::vec(piece, 0..6))
        .prop_map(|(kind, pieces)| format!("{kind}{}", pieces.concat()))
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_schema_and_the_parser_accept_the_same_probes(text in near_probe()) {
        thread_local! { static VALIDATOR: jsonschema::Validator = validator(); }
        let by_schema = VALIDATOR.with(|v| v.is_valid(&serde_json::json!(text)));
        let by_parser = NetProbe::parse(&text).is_ok();
        prop_assert_eq!(by_schema, by_parser, "{:?}", text);
    }
}
