use super::*;
use serde_json::json;

/// A synthetic letterhead as Master Data publishes a company profile revision.
fn letterhead() -> Letterhead {
    serde_json::from_value(json!({
        "id": "6a3c1f0e-0000-4000-8000-000000000001", "revision": 3,
        "legal_name": "Beispiel Maschinenbau GmbH",
        "address": {"street": "Musterstraße 12", "postal_code": "70565",
                    "city": "Stuttgart", "country": "DE"},
        "contact_lines": ["Phone +49 711 000000-0", "info@machine-builder.example.com"],
        "vat_id": "DE000000001", "register_entry": "Amtsgericht Stuttgart HRB 000001",
        "bank": {"bank_name": "Beispielbank Stuttgart", "iban": "DE22600501010001234567",
                 "bic": "SOLADEST600"},
        "footer_text": "Managing directors: Erika Beispiel, Max Muster",
        "accent_color": "#1F4E79",
        "logo": null, "updated_at": "2026-12-14T09:00:00Z",
    }))
    .unwrap()
}

/// A 4 x 2 RGBA PNG with a transparent pixel.
fn logo() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 4, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let mut pixels = [31_u8, 78, 121, 255].repeat(8);
    pixels[3] = 0;
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

fn letter() -> Letter {
    Letter {
        title: "Purchase order".into(),
        number: "PO-00000007".into(),
        facts: vec![("Date".into(), "2026-12-15".into())],
        notice: None,
        recipient: Recipient {
            label: "Supplier".into(),
            name: "Synthetische Teile GmbH".into(),
            lines: vec![
                "Hauptstraße 1".into(),
                "12345 Teilstadt".into(),
                "DE".into(),
            ],
        },
    }
}

fn write(letterhead: Option<&Letterhead>, rows: usize) -> Vec<u8> {
    let mut document = Document::new(letter(), letterhead);
    for row in 0..rows {
        if document.reserve(26.0) {
            document.left(BOLD, 9.0, LEFT, document.y, "Article");
        }
        let y = document.y;
        document.left(REGULAR, 9.0, LEFT, y, &format!("Line {row}"));
        document.y = y - 26.0;
    }
    document.finish()
}

#[test]
fn writes_the_letter_head_and_the_same_bytes_again() {
    let bytes = write(None, 2);
    assert!(bytes.starts_with(b"%PDF-1.4"));
    let text = String::from_utf8_lossy(&bytes);
    for expected in [
        "(Purchase order PO-00000007)",
        "(Supplier)",
        "(Line 1)",
        "Page 1 of 1)",
    ] {
        assert!(text.contains(expected), "{expected}");
    }
    assert!(!text.contains("/Logo") && !text.contains("IBAN"));
    assert_eq!(write(None, 2), bytes);
}

#[test]
fn prints_the_letterhead_logo_and_footer_on_every_page() {
    let mut head = letterhead();
    head.logo = Some(logo());
    assert_eq!(
        head.accent(),
        Some((31.0 / 255.0, 78.0 / 255.0, 121.0 / 255.0))
    );
    let picture = head.picture().expect("logo");
    assert_eq!((picture.width, picture.height), (4, 2));
    assert!(picture.alpha.is_some());
    let bytes = write(Some(&head), 60);
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("/Logo") && text.contains("/SMask"));
    let pages = text.matches("(IBAN DE22 6005 0101 0001 2345 67)").count();
    assert!(pages >= 3, "footer on each page");
    assert_eq!(text.matches("Page ").count(), pages);
    assert!(text.contains("/Author (Beispiel Maschinenbau GmbH)"));
}

#[test]
fn formats_text_for_print() {
    assert_eq!(amount("0.5"), "0.50");
    assert_eq!(amount("1234567.125"), "1,234,567.125");
    assert_eq!(amount("-1000.00"), "-1,000.00");
    assert_eq!(date("2027-01-13T23:00:00.5Z", true), "2027-01-13 23:00 UTC");
    assert_eq!(date("2027-01-13T23:00:00Z", false), "2027-01-13");
    assert_eq!(win_ansi("€ä\u{1F600}\n"), b"\x80\xe4? ");
    let cut = fit(&"W".repeat(80), REGULAR, 9.0, 100.0);
    assert!(cut.ends_with(b"...") && width(&cut, REGULAR, 9.0) <= 100.0);
}
