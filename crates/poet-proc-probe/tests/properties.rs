//! Properties of the probe's parsers, with a fixed seed and a fixed number of cases, so each run
//! gives the same inputs: neither the text of a probe nor an answer from the network makes them
//! panic, and a valid probe is read back from the text it is written as.

use poet_proc_probe::{status_of, NetProbe};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

fn config() -> Config {
    Config {
        cases: 512,
        rng_seed: RngSeed::Fixed(0x7365_7175_6573_7472),
        failure_persistence: None,
        ..Config::default()
    }
}

fn host() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z][a-z0-9-]{0,12}(\\.[a-z][a-z0-9-]{0,8}){0,2}",
        Just("127.0.0.1".to_string()),
        Just("::1".to_string()),
    ]
}

fn probe() -> impl Strategy<Value = NetProbe> {
    prop_oneof![
        (host(), 1u16..).prop_map(|(host, port)| NetProbe::Tcp { host, port }),
        (
            host(),
            1u16..,
            "(/[a-zA-Z0-9._~-]{0,10}){1,3}(\\?[a-z=&0-9]{1,10})?"
        )
            .prop_map(|(host, port, path)| NetProbe::Http { host, port, path }),
    ]
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn any_text_is_read_or_refused_without_a_panic(text in ".{0,64}") {
        let _ = NetProbe::parse(&text);
    }

    #[test]
    fn a_text_near_a_probe_is_read_or_refused_without_a_panic(
        kind in prop_oneof![Just("tcp:"), Just("http://"), Just("https://"), Just("")],
        rest in "[\\[\\]:/?a-z0-9.]{0,24}",
    ) {
        let _ = NetProbe::parse(&format!("{kind}{rest}"));
    }

    #[test]
    fn a_valid_probe_is_read_back_from_its_text(probe in probe()) {
        prop_assert_eq!(NetProbe::parse(&probe.to_string()), Ok(probe));
    }

    #[test]
    fn any_answer_gives_a_status_or_none_without_a_panic(answer in prop::collection::vec(any::<u8>(), 0..64)) {
        let _ = status_of(&answer);
    }

    #[test]
    fn a_status_line_gives_its_code(code in 100u16..600, reason in "[A-Za-z ]{0,20}") {
        let line = format!("HTTP/1.1 {code} {reason}\r\n");
        prop_assert_eq!(status_of(line.as_bytes()), Some(code));
    }
}
