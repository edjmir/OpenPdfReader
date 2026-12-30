//! The dates of a signature are in the time of this computer. Alone in its
//! file: the time zone belongs to the whole process.

use std::path::Path;

use pdf_core::PdfDocument;
use pdf_render::PopplerDocument;

/// signed.pdf as `openssl` reads it: when it was signed, and when its
/// certificate ends, both in UTC.
#[test]
fn both_dates_are_in_the_time_of_this_computer() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/signed.pdf");
    let dates = |zone: &str| {
        std::env::set_var("TZ", zone);
        let signature = PopplerDocument::open(&path).unwrap().signatures().remove(0);
        (signature.signed_at.unwrap(), signature.certificate.unwrap().expires.unwrap())
    };
    let (signed, expires) = dates("UTC0");
    // No zone database needed: six hours behind, and five and a half ahead.
    assert_eq!(dates("XXX6"), (shifted(&signed, -360), shifted(&expires, -360)));
    assert_eq!(dates("XXX-5:30"), (shifted(&signed, 330), shifted(&expires, 330)));
    assert_eq!((signed.as_str(), expires.as_str()), ("2026-12-29 23:03", "2036-12-26 23:03"));
}

/// "2026-12-29 17:03" some minutes later or earlier.
fn shifted(date: &str, minutes: i32) -> String {
    let number = |range: std::ops::Range<usize>| date[range].parse::<i32>().unwrap();
    let time = glib::DateTime::from_utc(number(0..4), number(5..7), number(8..10), number(11..13), number(14..16), 0.0)
        .unwrap();
    time.add_minutes(minutes).unwrap().format("%Y-%m-%d %H:%M").unwrap().to_string()
}
