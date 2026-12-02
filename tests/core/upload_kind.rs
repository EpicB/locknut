use super::*;

/// A byte sequence that must not be admitted, and the one error it must be refused as.
#[track_caller]
fn assert_rejected(bytes: &[u8]) {
    match UploadKind::sniff(bytes) {
        Err(AppError::UnsupportedMediaType) => {}
        Err(other) => panic!("{bytes:02X?} was rejected as {other:?}, not as a 415"),
        Ok(kind) => panic!("{bytes:02X?} was accepted as {kind:?}"),
    }
}

#[track_caller]
fn sniffed(bytes: &[u8]) -> UploadKind {
    match UploadKind::sniff(bytes) {
        Ok(kind) => kind,
        Err(err) => panic!("{bytes:02X?} is an allowlisted file but was refused as {err:?}"),
    }
}

/// The eight bytes every PNG begins with.
const PNG: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
/// The three bytes every JPEG begins with.
const JPEG: [u8; 3] = [0xFF, 0xD8, 0xFF];
/// `%PDF-`.
const PDF: [u8; 5] = [0x25, 0x50, 0x44, 0x46, 0x2D];

#[test]
fn each_allowlisted_signature_is_detected() {
    assert_eq!(sniffed(&PNG), UploadKind::Png);
    assert_eq!(sniffed(&JPEG), UploadKind::Jpeg);
    assert_eq!(sniffed(&PDF), UploadKind::Pdf);
}

#[test]
fn a_signature_followed_by_a_body_is_detected() {
    let png = [PNG.as_slice(), b"IHDR\x00\x00\x00 not really a png"].concat();
    let jpeg = [JPEG.as_slice(), b"\xE0\x00\x10JFIF\x00 rubbish"].concat();
    let pdf = [PDF.as_slice(), b"1.7\n%\xE2\xE3\xCF\xD3\n1 0 obj"].concat();

    assert_eq!(sniffed(&png), UploadKind::Png);
    assert_eq!(sniffed(&jpeg), UploadKind::Jpeg);
    assert_eq!(sniffed(&pdf), UploadKind::Pdf);
}

#[test]
fn the_stored_constants_are_the_ones_the_table_names() {
    assert_eq!(UploadKind::Png.content_type(), "image/png");
    assert_eq!(UploadKind::Png.extension(), "png");
    assert_eq!(UploadKind::Jpeg.content_type(), "image/jpeg");
    assert_eq!(UploadKind::Jpeg.extension(), "jpg");
    assert_eq!(UploadKind::Pdf.content_type(), "application/pdf");
    assert_eq!(UploadKind::Pdf.extension(), "pdf");
}

#[test]
fn input_shorter_than_the_shortest_signature_is_refused_and_reads_nothing_past_its_end() {
    assert_rejected(&[]);
    assert_rejected(&[0x89]);
    assert_rejected(&[0x89, 0x50]);
    assert_rejected(&[0xFF, 0xD8]);
}

#[test]
fn a_truncated_signature_is_refused() {
    for kind in UploadKind::ALL {
        let magic = kind.entry().magic;

        for shorter in 0..magic.len() {
            let Some(truncated) = magic.get(..shorter) else {
                unreachable!("`shorter` is below `magic.len()`");
            };

            assert_rejected(truncated);
        }
    }
}

#[test]
fn an_empty_body_is_a_415_and_not_a_validation_failure() {
    let err = UploadKind::sniff(&[]).expect_err("an empty body matches no signature");

    assert!(matches!(err, AppError::UnsupportedMediaType));
}

#[test]
fn a_real_file_of_a_non_allowlisted_type_is_refused() {
    let cases: [(&str, &[u8]); 10] = [
        ("Windows PE / DOS executable", b"MZ\x90\x00\x03\x00\x00\x00"),
        ("ELF executable", b"\x7FELF\x02\x01\x01\x00"),
        ("GIF87a", b"GIF87a\x01\x00"),
        ("GIF89a", b"GIF89a\x01\x00"),
        ("ZIP / docx / jar", b"PK\x03\x04\x14\x00\x00\x00"),
        ("BMP", b"BM\x36\x00\x00\x00\x00\x00"),
        ("TIFF little-endian", b"II\x2A\x00\x08\x00\x00\x00"),
        ("TIFF big-endian", b"MM\x00\x2A\x00\x00\x00\x08"),
        ("RIFF / WEBP", b"RIFF\x24\x00\x00\x00WEBP"),
        ("a shell script", b"#!/bin/sh\nrm -rf /\n"),
    ];

    for (name, bytes) in cases {
        match UploadKind::sniff(bytes) {
            Err(AppError::UnsupportedMediaType) => {}
            Err(other) => panic!("a {name} was rejected as {other:?}, not as a 415"),
            Ok(kind) => panic!("a {name} was accepted as {kind:?}"),
        }
    }
}

#[test]
fn a_pdf_signature_that_is_not_at_offset_zero_is_refused() {
    assert_rejected(b"\n%PDF-1.7");
    assert_rejected(b"   %PDF-1.7");
    assert_rejected(b"GIF89a%PDF-1.7");
    assert_rejected(b"\x00%PDF-");
}

#[test]
fn a_polyglot_is_decided_by_its_first_bytes_and_never_by_what_it_also_contains() {
    let polyglot = [PNG.as_slice(), b"IHDR", PDF.as_slice(), b"1.7"].concat();

    let kind = sniffed(&polyglot);

    assert_eq!(kind, UploadKind::Png);
    assert_eq!(kind.extension(), "png");
}

#[test]
fn sniff_has_no_parameter_for_a_declared_content_type() {
    const SNIFF: fn(&[u8]) -> Result<UploadKind, AppError> = UploadKind::sniff;

    assert_eq!(SNIFF(&PNG).ok(), Some(UploadKind::Png));
}

#[test]
fn bytes_that_disagree_with_a_declared_type_are_decided_by_the_bytes_in_both_directions() {
    let parts: [(&str, &[u8], UploadKind); 4] = [
        ("image/png", &PDF, UploadKind::Pdf),
        ("application/pdf", &PNG, UploadKind::Png),
        ("image/jpeg", &PNG, UploadKind::Png),
        ("text/plain", &JPEG, UploadKind::Jpeg),
    ];

    for (declared, bytes, expected) in parts {
        assert_eq!(
            sniffed(bytes),
            expected,
            "the declared type {declared:?} changed the verdict, and nothing may"
        );
    }
}

#[test]
fn a_declared_type_cannot_rescue_bytes_that_match_no_row() {
    assert_rejected(b"MZ\x90\x00\x03\x00\x00\x00");
}

#[test]
fn the_stored_strings_are_compile_time_constants_of_this_crate() {
    const PNG_CONTENT_TYPE: &str = UploadKind::Png.content_type();
    const PNG_EXTENSION: &str = UploadKind::Png.extension();
    const JPEG_CONTENT_TYPE: &str = UploadKind::Jpeg.content_type();
    const JPEG_EXTENSION: &str = UploadKind::Jpeg.extension();
    const PDF_CONTENT_TYPE: &str = UploadKind::Pdf.content_type();
    const PDF_EXTENSION: &str = UploadKind::Pdf.extension();

    assert_eq!(
        [
            PNG_CONTENT_TYPE,
            PNG_EXTENSION,
            JPEG_CONTENT_TYPE,
            JPEG_EXTENSION,
            PDF_CONTENT_TYPE,
            PDF_EXTENSION,
        ],
        [
            "image/png",
            "png",
            "image/jpeg",
            "jpg",
            "application/pdf",
            "pdf",
        ]
    );
}

#[test]
fn every_extension_is_one_the_storage_name_constraint_admits() {
    for kind in UploadKind::ALL {
        let extension = kind.extension();

        assert!(
            (2..=4).contains(&extension.len()),
            "{kind:?}'s extension {extension:?} is outside the constraint's {{2,4}}"
        );
        assert!(
            extension
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()),
            "{kind:?}'s extension {extension:?} is outside the constraint's [a-z0-9]"
        );
    }
}

#[test]
fn every_content_type_fits_the_column() {
    for kind in UploadKind::ALL {
        let content_type = kind.content_type();

        assert!(
            content_type.len() <= 64,
            "{kind:?}'s content type {content_type:?} does not fit varchar(64)"
        );
        assert!(content_type.is_ascii());
    }
}

#[test]
fn all_lists_every_kind() {
    for kind in [UploadKind::Png, UploadKind::Jpeg, UploadKind::Pdf] {
        match kind {
            UploadKind::Png | UploadKind::Jpeg | UploadKind::Pdf => {}
        }

        assert!(
            UploadKind::ALL.contains(&kind),
            "{kind:?} is missing from `ALL` and can never be sniffed"
        );
    }

    assert_eq!(UploadKind::ALL.len(), 3);
}

#[test]
fn every_kind_sniffs_back_to_itself_from_its_own_signature() {
    for kind in UploadKind::ALL {
        assert_eq!(sniffed(kind.entry().magic), kind);
    }
}

#[test]
fn no_two_kinds_share_a_signature_a_content_type_or_an_extension() {
    for (index, kind) in UploadKind::ALL.iter().enumerate() {
        for other in UploadKind::ALL.iter().skip(index + 1) {
            assert_ne!(kind.entry().magic, other.entry().magic);
            assert_ne!(kind.content_type(), other.content_type());
            assert_ne!(kind.extension(), other.extension());
        }
    }
}

#[test]
fn the_order_of_the_allowlist_cannot_change_a_verdict() {
    for (index, kind) in UploadKind::ALL.iter().enumerate() {
        for other in UploadKind::ALL.iter().skip(index + 1) {
            let one = kind.entry().magic;
            let two = other.entry().magic;

            assert!(
                !one.starts_with(two) && !two.starts_with(one),
                "{kind:?} and {other:?} have signatures where one prefixes the other"
            );
        }
    }
}
