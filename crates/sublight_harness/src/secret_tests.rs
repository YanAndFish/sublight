use super::Secret;

#[test]
fn formatting_never_shows_the_value() {
    let secret = Secret::new("sk-live-1234");

    assert!(!format!("{secret:?}").contains("sk-live-1234"));
    assert!(!format!("{secret:#?}").contains("sk-live-1234"));
    assert!(!format!("{secret}").contains("sk-live-1234"));
    assert!(!format!("{:?}", Some(secret.clone())).contains("sk-live-1234"));
    assert_eq!(secret.expose(), "sk-live-1234");
}

#[test]
fn a_key_of_16_characters_or_more_is_found_by_either_end() {
    let long = Secret::new("sk-fixture-0a1b2c3d4e5f-Qz7X");
    let echoes = [
        "Key sk-fixture-0a1b2c3d4e5f-Qz7X",
        "Key sk-fixtu****",
        "Key sk-fi****Qz7X",
        "Key ****Qz7X",
    ];
    for text in echoes {
        assert!(long.appears_in(text), "{text}");
    }
    for text in [
        "Key sk-fixt****",
        "Key ****z7X",
        "Key ****qz7x",
        "Key ****0a1b2c3d",
    ] {
        assert!(!long.appears_in(text), "{text}");
    }

    assert!(Secret::new("0123456789abQz7X").appears_in("Key ****Qz7X"));
    let short = Secret::new("123456789abQz7X");
    assert!(!short.appears_in("Key ****Qz7X"));
    assert!(!short.appears_in("Key 12345678****"));
    assert!(short.appears_in("Key 123456789abQz7X"));
}
