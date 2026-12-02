use super::*;

/// The whole rejection contract in one place: the variant, and the one field name the
/// operator's log line gets. Callers are separate `#[test]`s so a failure names the
/// shape in the test name; the message names the exact input inside a shape.
#[track_caller]
fn assert_rejected(raw: &str) {
    match UploadFilename::parse(raw) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(
                fields,
                vec![UploadFilename::FIELD],
                "{raw:?} was rejected, but not as the `filename` field"
            );
        }
        Err(other) => {
            panic!("{raw:?} was rejected as {other:?}, not as a boundary validation failure")
        }
        Ok(filename) => panic!("{raw:?} was accepted as {:?}", filename.as_str()),
    }
}

#[track_caller]
fn parsed(raw: &str) -> UploadFilename {
    match UploadFilename::parse(raw) {
        Ok(filename) => filename,
        Err(err) => panic!("{raw:?} is a valid filename but was rejected as {err:?}"),
    }
}

#[test]
fn an_ordinary_filename_is_accepted_unchanged() {
    assert_eq!(parsed("report.pdf").as_str(), "report.pdf");
}

#[test]
fn a_non_ascii_filename_is_accepted_and_returned_exactly_as_given() {
    for raw in [
        "résumé.pdf",
        "報告書.pdf",
        "Отчёт.pdf",
        "قائمة.pdf",
        "naïve café ☕.png",
    ] {
        assert_eq!(parsed(raw).as_str(), raw);
    }
}

#[test]
fn spaces_and_several_dots_are_accepted() {
    for raw in [
        "my holiday photo.png",
        "archive.tar.gz",
        "2026.07.28 minutes.pdf",
        "a.b.c.d.e",
    ] {
        assert_eq!(parsed(raw).as_str(), raw);
    }
}

#[test]
fn an_interior_space_or_dot_is_not_a_boundary_space_or_dot() {
    assert_eq!(parsed("a .b").as_str(), "a .b");
    assert_eq!(parsed("a. b").as_str(), "a. b");
}

#[test]
fn a_single_character_filename_is_accepted() {
    assert_eq!(parsed("a").as_str(), "a");
    assert_eq!(parsed("7").as_str(), "7");
}

#[test]
fn a_filename_of_exactly_the_byte_bound_is_accepted() {
    let longest = "a".repeat(UploadFilename::MAX_LEN);

    assert_eq!(parsed(&longest).as_str().len(), UploadFilename::MAX_LEN);
}

#[test]
fn a_filename_whose_extension_disagrees_with_its_bytes_is_still_a_valid_label() {
    assert_eq!(parsed("totally-a-png.exe").as_str(), "totally-a-png.exe");
}

#[test]
fn an_empty_filename_is_rejected() {
    assert_rejected("");
}

#[test]
fn an_all_whitespace_filename_is_rejected() {
    assert_rejected(" ");
    assert_rejected("   ");
    assert_rejected("\u{00A0}");
    assert_rejected("\u{3000}\u{3000}");
}

#[test]
fn a_filename_over_the_byte_bound_is_rejected() {
    let over_long = "a".repeat(UploadFilename::MAX_LEN + 1);

    assert_rejected(&over_long);
}

#[test]
fn a_filename_over_the_byte_bound_in_multi_byte_characters_is_rejected() {
    let multi_byte = "é".repeat(128);

    assert_eq!(multi_byte.len(), 256);
    assert_eq!(multi_byte.chars().count(), 128);
    assert_rejected(&multi_byte);
}

#[test]
fn a_filename_containing_a_separator_is_rejected() {
    for raw in [
        "../../etc/passwd",
        "..\\..\\windows\\system32",
        "a/b.png",
        "a\\b.png",
        "/etc/passwd",
        "photo.png/",
        "C:\\photo.png",
    ] {
        assert_rejected(raw);
    }
}

#[test]
fn a_filename_containing_a_nul_is_rejected() {
    assert_rejected("photo\u{0000}.png");
    assert_rejected("\u{0000}");
    assert_rejected("photo.png\u{0000}.exe");
}

#[test]
fn a_filename_containing_any_other_control_character_is_rejected() {
    for code_point in 0x00..=0x1Fu32 {
        let Some(control) = char::from_u32(code_point) else {
            continue;
        };

        assert_rejected(&format!("photo{control}.png"));
    }

    assert_rejected("photo\u{007F}.png");
}

#[test]
fn a_filename_containing_a_bidi_embedding_or_isolate_is_rejected() {
    assert_rejected("photo\u{202E}gnp.exe");

    for code_point in (0x202A..=0x202Eu32).chain(0x2066..=0x2069) {
        let Some(bidi) = char::from_u32(code_point) else {
            continue;
        };

        assert_rejected(&format!("photo{bidi}.png"));
    }
}

#[test]
fn the_two_directory_names_are_rejected() {
    assert_rejected(".");
    assert_rejected("..");
}

#[test]
fn a_filename_starting_or_ending_with_a_space_or_a_dot_is_rejected() {
    for raw in [
        " photo.png",
        "photo.png ",
        ".photo.png",
        "photo.png.",
        ".hidden",
        "trailing.",
    ] {
        assert_rejected(raw);
    }
}

#[test]
fn a_dotfile_name_is_rejected_and_that_is_the_tables_decision() {
    assert_rejected(".gitignore");
    assert_rejected(".env.example");
}

#[test]
fn the_length_bound_is_the_column_width() {
    assert_eq!(
        UploadFilename::MAX_LEN,
        255,
        "`uploads.original_filename` is varchar(255)"
    );
}

#[test]
fn no_accepted_filename_can_carry_a_path_separator() {
    for byte in u8::MIN..=u8::MAX {
        let candidate = format!("a{}b", char::from(byte));

        let Ok(filename) = UploadFilename::parse(&candidate) else {
            continue;
        };

        assert!(
            !filename.as_str().contains(['/', '\\', '\u{0000}']),
            "a filename containing byte {byte:#04x} was accepted as {:?}",
            filename.as_str()
        );
        assert!(
            !filename
                .as_str()
                .chars()
                .any(|c| matches!(c, '\u{0000}'..='\u{001F}' | '\u{007F}')),
            "a filename containing byte {byte:#04x} was accepted as {:?}, which carries a control character",
            filename.as_str()
        );
    }
}

#[test]
fn c1_control_characters_are_accepted_because_the_table_stops_at_u007f() {
    assert_eq!(parsed("photo\u{0085}.png").as_str(), "photo\u{0085}.png");
    assert_eq!(parsed("photo\u{009B}.png").as_str(), "photo\u{009B}.png");
}

#[test]
fn no_accepted_filename_can_carry_a_bidi_control() {
    for code_point in 0x2000..=0x20FFu32 {
        let Some(ch) = char::from_u32(code_point) else {
            continue;
        };
        let candidate = format!("a{ch}b");

        let Ok(filename) = UploadFilename::parse(&candidate) else {
            continue;
        };

        assert!(
            !filename.as_str().chars().any(|c| matches!(
                c,
                '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )),
            "a filename containing {code_point:#06x} was accepted as {:?}",
            filename.as_str()
        );
    }

    assert_eq!(parsed("a\u{2030}b").as_str(), "a\u{2030}b");
    assert_eq!(parsed("a\u{2060}b").as_str(), "a\u{2060}b");
}

#[test]
fn an_accepted_filename_re_parses_to_itself() {
    for raw in ["report.pdf", "報告書.pdf", "my holiday photo.png", "a"] {
        let once = parsed(raw);
        let twice = parsed(once.as_str());

        assert_eq!(once.as_str(), twice.as_str());
        assert!(once == twice);
    }
}

#[test]
fn a_rejection_carries_the_field_name_and_never_the_value() {
    let sentinel = "secret_patient_name_ZZZ/../etc/passwd";

    match UploadFilename::parse(sentinel) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(fields, vec![UploadFilename::FIELD]);
            assert!(
                !fields.iter().any(|field| field.contains("secret_patient")),
                "the rejected value reached the field list: {fields:?}"
            );
        }
        other => panic!("expected a validation rejection, got {other:?}"),
    }

    let err = AppError::Validation {
        fields: vec![UploadFilename::FIELD],
    };
    assert_eq!(err.to_string(), "validation failed");
}

#[test]
fn the_debug_impl_redacts_the_held_filename() {
    let sentinel = "2026-mri-results-jane-doe.pdf";
    let filename = parsed(sentinel);

    let rendered = format!("{filename:?}");

    assert!(
        !rendered.contains(sentinel) && !rendered.contains("jane"),
        "Debug must redact the filename: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the filename: {rendered}"
    );
    assert_eq!(filename.as_str(), sentinel);
}
