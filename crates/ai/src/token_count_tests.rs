use super::parse_token_count;

#[test]
fn reads_digits_with_an_optional_thousand_or_million_suffix_in_either_case() {
    for (text, expected) in [
        ("256000", 256_000),
        ("400k", 400_000),
        ("400K", 400_000),
        ("1m", 1_000_000),
        ("1M", 1_000_000),
        (" 128k ", 128_000),
        ("4294967295", u32::MAX),
    ] {
        assert_eq!(parse_token_count(text), Some(expected), "{text:?}");
    }
}

#[test]
fn after_a_suffix_a_fraction_is_read_when_the_count_comes_out_whole() {
    for (text, expected) in [
        ("1.5m", 1_500_000),
        ("1.25M", 1_250_000),
        ("0.5k", 500),
        ("2.000k", 2_000),
        ("1.500000000000000000000000000000000m", 1_500_000),
        ("1.0000000000000000000000000000000000000000k", 1_000),
    ] {
        assert_eq!(parse_token_count(text), Some(expected), "{text:?}");
    }
    for text in ["1.5", "1.2345k", "1.k", ".5m", "1..5m", "1.5.0m"] {
        assert_eq!(parse_token_count(text), None, "{text:?}");
    }
}

#[test]
fn refuses_anything_but_a_count_above_zero_that_fits() {
    for text in [
        "",
        "   ",
        "0",
        "0k",
        "0.0m",
        "-5",
        "+5",
        "12x",
        "k",
        "400 k",
        "256,000",
        "256_000",
        "1e6",
        "4294967296",
        "4295m",
        "99999999999999999999999999999999999999999",
        "1.00000000000000000000000000000000000000001m",
    ] {
        assert_eq!(parse_token_count(text), None, "{text:?}");
    }
}
