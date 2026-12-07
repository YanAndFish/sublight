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
