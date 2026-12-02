//! **`users.email` has exactly one production writer, and it is registration** — the census
//! that makes the worker's read-at-send-time sound, and that fails on the day it stops being
//! (spec 2026-09-21-background-task-runner, technical-spec §7.4, D62; `spec.md` §7's first
//! out-of-band assumption). **Bare `§` references in this file are to that technical spec.**
//!
//! # If you are reading this because it failed
//!
//! The whole of §7.4's limit paragraph, because this file is where it is supposed to be read:
//!
//! - An outbox row stores **`user_id`**, not an address. It structurally cannot hold one (§3).
//!   The worker resolves the recipient by reading **`users.email` at send time**.
//! - Reading it then is equivalent to reading it at **reset time** — which is what the notice
//!   is actually about — **only while the address is immutable**.
//! - Today it is immutable. `users.email` has exactly **one** production writer: registration,
//!   `src/services/general/auth.rs`. `UpdateProfileRequest` carries `full_name` only and denies unknown
//!   fields, which is how a smuggled `email` is refused. **There is no email-change endpoint.**
//! - **The day email becomes mutable, read-at-send-time is a takeover-concealment window.** An
//!   attacker resets the password, changes the address, and a notice that was waiting out a
//!   relay outage — the outage this whole slice exists to survive — is delivered to the
//!   attacker instead of to the account holder. The one message whose job is to tell somebody
//!   their account was taken would be the message the taking suppresses.
//! - **On that day the answer is one of two things**, and both are cheap to build then and
//!   expensive to retrofit after the first notice goes to the wrong mailbox: a **recipient
//!   snapshot** taken inside the reset's own transaction, so the row carries the address the
//!   reset saw; or a **notice to the old address on change** — which the outbound-notifications
//!   spec's §6 already says an email-change endpoint owes, for this exact reason ("if one is
//!   ever added, it needs its own notice to the *old* address").
//!
//! Neither is discoverable from the signature of the endpoint you are about to write, and
//! `cargo build` will not raise either. A red test with the argument written on it is the only
//! thing that can, which is D62's rule: a capability ships with a caller, or with its limit
//! stated **and an instrument that forces the limit to be read**.
//!
//! # Why a census of mentions rather than an assertion about writes
//!
//! This test reads text and cannot resolve a type, a receiver or a control-flow path. So it
//! asserts something it can actually know: **the set of production lines that name the account's
//! email column in a shape that could write it is exactly [`CLASSIFIED_MENTIONS`], and exactly
//! one of them is a write a request can reach.** A read, a filter and a column definition are
//! all in the list, each with what it is; a new line of any shape is red until somebody says
//! which it is. That is stricter than §7.4 needs, and it is the only form in which a text scan
//! can be honest about what it knows — `tests/sms.rs`'s census, whose machinery this is,
//! settles the same question the same way.
//!
//! # The five shapes it looks for
//!
//! A column in this codebase is written through SeaORM or through a raw statement, and either
//! way the column has to be **named**:
//!
//! 1. an active model's field initialised to a value — `email: Set(…)`;
//! 2. an assignment to an active model's field — `account.email = Set(…)`;
//! 3. the SeaORM column identifier — `Column::Email`, which is how `update_many`'s `col_expr`
//!    and every filter alike name it, and a text scan cannot tell those two apart;
//! 4. a migration's column identifier — `Users::Email`;
//! 5. a raw statement that names the column beside an SQL write keyword.
//!
//! # What it cannot see, named rather than left to be found
//!
//! In `tests/sms.rs`'s and `tests/infrastructure/notifications/mod.rs`'s style, because a scanner whose
//! holes are unstated reads as a scanner with none:
//!
//! - **A caller outside `src/`.** `src/` is the whole of the production code today; that is a
//!   layout, not an enforced property.
//! - **A field name assembled rather than written** — `ActiveModel::from_json(json!({"email":
//!   …}))`, a `set` by `Column` looked up through a variable, a macro pasting the identifier
//!   together. None exists here; all would pass.
//! - **A write split across lines** so that neither the field name nor the keyword shares a line
//!   with `Set(`. `cargo fmt --check` runs ahead of `cargo test` in `scripts/ci.sh`, which is
//!   what keeps the layout dependable, and the four shapes above are all rustfmt keeps on one
//!   line at the widths this tree uses.
//! - **A second line byte-for-byte identical to a classified one, in the same file.** The census
//!   is a set, so a duplicate collapses into the entry it matches.
//! - **Production code the `#[cfg(test)]` skip swallows**, and the converse: the skip reads
//!   layout, not Rust, and panics rather than guessing when an item never ends.
//! - **Anything that changes which mailbox an unchanged address reaches.** The census is about
//!   the column; a mail-routing change is somebody else's problem and not a smaller one.
//!
//! # Why the scanner is a second copy
//!
//! `tests/sms.rs` holds the same six functions. An integration test cannot import another
//! integration test, so the choice was between a copy here and a move into `tests/common/`, and
//! the copy wins **today** for one reason: that census is designed to be **deleted whole** by
//! the commit that adds the first SMS caller, and its own doc says the deletion should take its
//! apparatus with it rather than leave an exclusion behind for somebody to wonder about.
//! *The condition under which sharing wins:* a **third** census. Then the scanner is a fixture
//! in `tests/common/`, moved in a commit of its own with both existing censuses passing
//! unmodified as its oracle.
//!
//! # Why it lives outside `src/`
//!
//! Same two reasons `tests/sms.rs` gives. It is an assertion about the production tree rather
//! than about any one module, and — mechanically — **a test in `tests/` is not in its own scan
//! set**: this file names `email: Set(…)` and `Column::Email` a dozen times in prose and in its
//! own fixture, and the same test under `src/` would sit inside the region its own scanner
//! deletes.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The production tree the census reads: every `*.rs` under it, recursively.
const PRODUCTION_SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// The attribute that marks the text below it as test code rather than production code.
///
/// Matched literally. A conditional spelled any other way — `#[cfg(all(test, …))]`, a
/// `cfg_attr` — is **not** recognised and its item is scanned as production, which is the
/// fail-closed direction: the census asks for a classification it might not need rather than
/// skipping code it should have read.
const CFG_TEST: &str = "#[cfg(test)]";

/// The entity field, as Rust spells it: `user::Model::email` and `user::ActiveModel::email`.
const FIELD: &str = "email";

/// The column identifier, as every `…::Email` spells it — SeaORM's `Column::Email` and the
/// migrations' `Users::Email` alike.
///
/// Matched on identifier boundaries and only after `::`, so a future `Column::EmailVerified` is
/// a different column and not a hit. That is the right answer and not a hole: this census is
/// about the address the worker sends to.
const COLUMN: &str = "Email";

/// The marker that an active model's field is being **given a value** rather than left alone.
///
/// `Set(` covers `Set`, `ActiveValue::Set` and `sea_orm::ActiveValue::Set`. `Unchanged` and
/// `NotSet` write nothing and are deliberately not here.
const ACTIVE_SET: &str = "Set(";

/// SQL keywords that can write a column, in the uppercase this repository writes SQL in.
///
/// Matched as whole words followed by a space, which is what keeps two lookalikes out: `Set(`,
/// which uppercases to `SET(`, and the `SET` inside the word `password-reset`, which is how
/// `src/services/general/auth.rs` describes its own emails in prose.
const SQL_WRITE_KEYWORDS: &[&str] = &["UPDATE", "INSERT", "SET"];

/// What a classified mention does to `users.email`.
enum Shape {
    /// **Writes the column on a path a request can reach.** §7.4 rests on there being exactly
    /// one of these, and the assertion at the bottom of
    /// [`exactly_one_production_site_writes_the_account_email`] is that fact.
    WrittenByARequest,

    /// Writes the column, and **no request can reach it**: a data migration, immutable after
    /// merge and applied once at deploy. It cannot be provoked by an attacker holding a
    /// session, and it is therefore not a concealment window — but it is a write, and calling
    /// it anything else would be a lie told to make a list shorter.
    WrittenByAMigration,

    /// **Cannot write the column.** A read, a filter, a sort-allowlist entry, a column
    /// definition — the column named for some purpose other than giving it a value.
    NeverWritten,
}

/// One production line that names the account's email column in a shape that could write it.
struct ClassifiedMention {
    /// The file, relative to the manifest directory.
    file: &'static str,

    /// The line, trimmed of indentation. **Exact, not a pattern.** A reworded line is a line
    /// somebody edited, and the whole value of this census is that a human looks at the edit; a
    /// pattern loose enough to survive rewording is one loose enough to match the write this
    /// test exists to notice.
    line: &'static str,

    /// Which of the three it is.
    shape: Shape,

    /// What the line does, in one sentence — printed when the mention **vanishes**, so a stale
    /// entry explains what it used to be auditing rather than just naming a line that is gone.
    what_it_is: &'static str,
}

/// **Every production line that names the account's email column in a shape that could write
/// it, classified.** Eight, of which exactly **one** is a write a request can reach.
///
/// The one is registration's insert. The second write in the list is a migration that ran once
/// and is immutable; the other six are reads, a sort key and the column's own definition.
const CLASSIFIED_MENTIONS: &[ClassifiedMention] = &[
    ClassifiedMention {
        file: "src/services/general/auth.rs",
        line: "email: Set(email.to_owned()),",
        shape: Shape::WrittenByARequest,
        what_it_is: "**the one production write**: `register` builds the `user::ActiveModel` with the \
             canonical address the DTO folded (D27) and inserts it. It is the whole of §7.4's \
             argument — an address written once, at the only moment an account has none yet",
    },
    ClassifiedMention {
        file: "src/migrations/m20260726_000003_canonical_lowercase_email.rs",
        line: "r#\"UPDATE \"users\" SET \"email\" = lower(\"email\") WHERE \"email\" <> \
               lower(\"email\")\"#,",
        shape: Shape::WrittenByAMigration,
        what_it_is: "a one-off canonicalization, folding rows written before the DTO folded for them, \
             so that `ux_users_email_active` on `lower(\"email\")` could be created behind it. \
             A write, and not a mutable address: it changes the casing of a stored value and \
             never which mailbox an account points at, it is immutable after merge, and no \
             request reaches it",
    },
    ClassifiedMention {
        file: "src/migrations/m20260724_000001_create_users.rs",
        line: ".col(ColumnDef::new(Users::Email).string_len(320).not_null())",
        shape: Shape::NeverWritten,
        what_it_is: "the column's definition — `VARCHAR(320) NOT NULL` in the table that \
                     creates it. It brings the column into existence and puts no value in it",
    },
    ClassifiedMention {
        file: "src/core/entities/user.rs",
        line: "\"email\" => Column::Email,",
        shape: Shape::NeverWritten,
        what_it_is: "the sort allowlist: the one place a client-supplied key `\"email\"` is \
                     turned into a column, for `ORDER BY` and nothing else (CLAUDE rule 8). \
                     Reading order, not writing values",
    },
    ClassifiedMention {
        file: "src/services/general/auth.rs",
        line: "repo.get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))",
        shape: Shape::NeverWritten,
        what_it_is: "`account_by_email`, the lookup both password-reset flows share. A filter \
                     on a read, and D16 keeps a soft-deleted account out of it",
    },
    ClassifiedMention {
        file: "src/services/general/auth.rs",
        line: ".get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email)))",
        shape: Shape::NeverWritten,
        what_it_is: "`login`'s lookup of the account presenting a password. A filter on a read",
    },
    ClassifiedMention {
        file: "src/web/cli.rs",
        line: ".get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email.as_str\
               ())))",
        shape: Shape::NeverWritten,
        what_it_is: "the `grant-admin` subcommand's lookup by canonical address. A filter on a \
                     read; the subcommand writes `user_type`, never the address it found the \
                     row by",
    },
    ClassifiedMention {
        file: "src/web/cli.rs",
        line: ".filter(user::Column::Email.eq(email.as_str()))",
        shape: Shape::NeverWritten,
        what_it_is: "the same subcommand's second read, under `.include_deleted()`, which runs \
                     only on a miss and distinguishes \"no such account\" from \"retired\". A \
                     filter on a read",
    },
];

/// **The census.** Three assertions, in the order a reader meets them: nothing unclassified,
/// nothing vanished, and exactly one request-reachable write.
///
/// The third is the one §7.4 is about, and it is the one that fires for the person who has just
/// written an email-change endpoint and honestly classified their new line. Its message carries
/// the limit; this file's module doc carries it in full.
#[test]
fn exactly_one_production_site_writes_the_account_email() {
    let found = mentions_in_production_sources();

    let classified: BTreeSet<String> = CLASSIFIED_MENTIONS
        .iter()
        .map(|mention| mention_fingerprint(mention.file, mention.line))
        .collect();

    let unclassified: Vec<&String> = found.difference(&classified).collect();
    assert!(
        unclassified.is_empty(),
        "{unclassified:?} names the account's email column in a shape that could write it, and \
         is classified nowhere in CLASSIFIED_MENTIONS. Add an entry saying which it is — a \
         read, a filter, a column definition and a migration's one-off all belong in the list. \
         **If it writes `users.email` on a path a request can reach, read this file's doc \
         before you add it:** a queued notice stores the account and resolves the address when \
         it sends, which is the address the reset saw only while the address cannot change"
    );

    let vanished: Vec<String> = CLASSIFIED_MENTIONS
        .iter()
        .filter(|mention| !found.contains(&mention_fingerprint(mention.file, mention.line)))
        .map(|mention| {
            format!(
                "{}: `{}` — {}",
                mention.file, mention.line, mention.what_it_is
            )
        })
        .collect();
    assert!(
        vanished.is_empty(),
        "{vanished:?} is classified here but appears in no production source. Either the line \
         was reworded or moved — update the entry — or the field, the column identifier or the \
         way this codebase writes a column was renamed, in which case this census is scanning \
         for tokens that no longer exist and §7.4's assumption is asserted by nothing. This \
         direction exists for the second case"
    );

    let request_writes: Vec<String> = CLASSIFIED_MENTIONS
        .iter()
        .filter(|mention| matches!(mention.shape, Shape::WrittenByARequest))
        .map(|mention| mention_fingerprint(mention.file, mention.line))
        .collect();
    assert_eq!(
        request_writes,
        vec![mention_fingerprint(
            "src/services/general/auth.rs",
            "email: Set(email.to_owned()),"
        )],
        "`users.email` now has more than one writer a request can reach, and the background \
         worker reads that column **at send time** to address a queued password-changed notice \
         (§7.4). That read is equivalent to reading the address the reset saw only while the \
         address is immutable. It no longer is, so a notice waiting out a relay outage is now \
         delivered to whatever address the account has by then — an attacker who resets a \
         password and then changes the address suppresses the one message that would have told \
         the account holder. The fix is a recipient snapshot taken inside the reset's own \
         transaction, or a notice to the **old** address on change, which the \
         outbound-notifications spec's §6 already says an email-change endpoint owes. Do one of \
         them in the commit that adds the writer, then update this census"
    );
}

/// `file: line`, the form all three directions of the census compare and print.
fn mention_fingerprint(file: &str, line: &str) -> String {
    format!("{file}: {line}")
}

/// Every production line under [`PRODUCTION_SRC`] that could write the column, as fingerprints.
///
/// "Production" is three exclusions, each a statement about what the code *is* rather than a
/// convenience: a `//` comment cannot write anything, a `#[cfg(test)]` item is not compiled into
/// the binary, and a module declared `#[cfg(test)] mod name;` is a whole file of test code that
/// happens to live under `src/` — none does since D99, and one is discovered from the declaration
/// rather than named here, so it needs no edit.
fn mentions_in_production_sources() -> BTreeSet<String> {
    let root = Path::new(PRODUCTION_SRC);
    let sources: Vec<(PathBuf, String)> = rust_sources_under(root)
        .into_iter()
        .map(|path| {
            let source = fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} is readable: {error}", path.display()));
            (path, source)
        })
        .collect();

    let mut test_only: Vec<PathBuf> = Vec::new();
    let mut production: Vec<(&PathBuf, Vec<&str>)> = Vec::new();
    for (path, source) in &sources {
        let text = production_text(path, source);
        let directory = path.parent().unwrap_or(root);
        // `mod name;` reaches `name.rs` or `name/mod.rs` and everything under the second.
        test_only.extend(
            text.test_only_modules
                .iter()
                .map(|name| directory.join(name)),
        );
        production.push((path, text.lines));
    }

    let mut mentions = BTreeSet::new();
    for (path, lines) in production {
        if is_test_only(path, &test_only) {
            continue;
        }

        let file = relative_to_manifest(path);
        for line in lines
            .into_iter()
            .filter(|line| could_write_the_column(line))
        {
            mentions.insert(mention_fingerprint(&file, line.trim()));
        }
    }

    mentions
}

/// Whether `line` names the account's email column in any of the five shapes (module doc).
fn could_write_the_column(line: &str) -> bool {
    initialises_the_field(line)
        || assigns_the_field(line)
        || names_the_column(line)
        || writes_it_in_raw_sql(line)
}

/// `email: Set(…)` — an active model's field given a value in a struct literal.
fn initialises_the_field(line: &str) -> bool {
    line.contains(ACTIVE_SET)
        && identifier_positions(line, FIELD)
            .into_iter()
            .any(|index| line[index + FIELD.len()..].trim_start().starts_with(':'))
}

/// `account.email = …` — an assignment to the field, and never a comparison `==` to it.
fn assigns_the_field(line: &str) -> bool {
    identifier_positions(line, FIELD).into_iter().any(|index| {
        let after = line[index + FIELD.len()..].trim_start();

        line[..index].ends_with('.') && after.starts_with('=') && !after.starts_with("==")
    })
}

/// `Column::Email`, `user::Column::Email`, `Users::Email` — the column named as an identifier.
///
/// The `::` is required, so a local called `Email` or a field called `email` is not a hit here;
/// the identifier boundary after it is what keeps a future `Column::EmailVerified` out.
fn names_the_column(line: &str) -> bool {
    identifier_positions(line, COLUMN)
        .into_iter()
        .any(|index| line[..index].ends_with("::"))
}

/// A raw statement naming the column beside a keyword that writes.
///
/// Both halves are needed: the tree is full of SQL that names `email` to read it, and full of
/// `Set(` that has nothing to do with SQL.
fn writes_it_in_raw_sql(line: &str) -> bool {
    let shouted = line.to_ascii_uppercase();
    let field = FIELD.to_ascii_uppercase();

    !identifier_positions(&shouted, &field).is_empty()
        && SQL_WRITE_KEYWORDS.iter().any(|keyword| {
            identifier_positions(&shouted, keyword)
                .into_iter()
                .any(|index| shouted[index + keyword.len()..].starts_with(' '))
        })
}

/// Every byte index at which `line` names `identifier` as a whole identifier.
///
/// The boundary check is what tells `email` from `email_verified` and `Email` from
/// `EmailVerified` — two columns this census is deliberately not about.
fn identifier_positions(line: &str, identifier: &str) -> Vec<usize> {
    let bytes = line.as_bytes();

    line.match_indices(identifier)
        .filter(|(index, _)| {
            let before = index.checked_sub(1).map(|previous| bytes[previous]);
            let after = bytes.get(index + identifier.len()).copied();

            !before.is_some_and(is_identifier_byte) && !after.is_some_and(is_identifier_byte)
        })
        .map(|(index, _)| index)
        .collect()
}

/// A byte Rust would read as part of an identifier.
fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Every `*.rs` under `directory`, recursively.
fn rust_sources_under(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).unwrap_or_else(|error| {
        panic!(
            "{} is readable from the checkout this test binary was built from: {error}",
            directory.display()
        )
    });

    let mut sources = Vec::new();
    for entry in entries {
        let path = entry
            .expect("a directory entry under src/ is readable")
            .path();

        if path.is_dir() {
            sources.extend(rust_sources_under(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            sources.push(path);
        }
    }

    sources
}

/// Whether `path` is a module some file declared under `#[cfg(test)]`, or lives inside one.
fn is_test_only(path: &Path, test_only: &[PathBuf]) -> bool {
    test_only
        .iter()
        .any(|module| path == module.with_extension("rs") || path.starts_with(module))
}

/// A path as the classification writes it: relative to the manifest directory.
fn relative_to_manifest(path: &Path) -> String {
    path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or(path)
        .display()
        .to_string()
}

/// One source file, reduced to the text that can actually do something.
///
/// Separated from the files it is aimed at so it can be tested against input designed to break
/// it — the difference between a scanner known to skip a test module and one that has merely
/// never met one.
struct ProductionText<'a> {
    /// Every line outside a `//` comment and outside a [`CFG_TEST`] item.
    lines: Vec<&'a str>,

    /// The modules this file declares as `#[cfg(test)] mod name;` — whole files of test code
    /// under `src/`, which the caller drops from the scan entirely.
    test_only_modules: Vec<&'a str>,
}

/// Split `source` into the lines that ship and the test-only modules it declares.
///
/// `//` lines go first and unconditionally: `src/` discusses the email column in prose
/// constantly — the entity's own doc, two migrations' module docs, the DTO's canonicalization
/// argument — and every one of those mentions is a sentence about the column rather than a
/// write to it.
///
/// A [`CFG_TEST`] item is then skipped whole — to the closing brace **at the attribute's own
/// indentation**, or to the first `;` for an item that opens no block (every test-module
/// declaration, since D99). Indentation rather than brace counting, for the reason
/// `tests/sms.rs` records against this same function: `src/services/general/localization.rs`'s test
/// module contains a `{` inside a string literal, and a counter that does not lex string
/// literals runs from there to the end of the file. `cargo fmt --check` is the first line of
/// `scripts/ci.sh`, which is what makes the layout dependable.
fn production_text<'a>(path: &Path, source: &'a str) -> ProductionText<'a> {
    let lines: Vec<&str> = source.lines().collect();
    let mut kept = Vec::new();
    let mut test_only_modules = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let line = lines[index];

        if line.trim_start().starts_with("//") {
            index += 1;
        } else if line.trim_start().starts_with(CFG_TEST) {
            let (end, declared) = end_of_item(path, &lines, index);
            test_only_modules.extend(declared);
            index = end + 1;
        } else {
            kept.push(line);
            index += 1;
        }
    }

    ProductionText {
        lines: kept,
        test_only_modules,
    }
}

/// The index of the last line of the item beginning at `start`, and the module it declares if it
/// is a `mod name;` rather than a block.
///
/// # Panics
/// Panics when the item never ends, rather than guessing: a skip that silently ran to the end of
/// a file would swallow production code and take the census quietly green with it.
fn end_of_item<'a>(path: &Path, lines: &[&'a str], start: usize) -> (usize, Option<&'a str>) {
    let attribute = lines[start];
    let indent = &attribute[..attribute.len() - attribute.trim_start().len()];
    let closing_brace = format!("{indent}}}");
    let mut opened = false;

    for (index, line) in lines.iter().enumerate().skip(start) {
        if line.trim_start().starts_with("//") {
            continue;
        }

        // Before any block opens, a `;` ends the item: `mod name;`, a `use`, a `const`.
        if !opened && line.trim_end().ends_with(';') {
            return (index, module_declared_in(line));
        }

        opened |= line.contains('{');
        if opened && line.trim_end() == closing_brace {
            return (index, None);
        }
    }

    panic!(
        "{}: the `{CFG_TEST}` item at line {} never ends — nothing below it is a `}}` at its own \
         indentation. This scanner reads layout rather than parsing Rust, and it is `cargo fmt \
         --check` that makes layout dependable; a hand-formatted item, or a multi-line string \
         literal holding such a line, is the likely cause",
        path.display(),
        start + 1
    )
}

/// The module `line` declares, if it declares one: the identifier in `mod name;`.
fn module_declared_in(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("mod ")?;
    let rest = rest.trim_start();
    let end =
        rest.find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))?;
    let (name, remainder) = rest.split_at(end);

    remainder.trim_start().starts_with(';').then_some(name)
}

/// The fixture the two scanner tests read: every shape the census has to catch and every
/// near-miss it has to let through, in one string.
///
/// The near-misses are the interesting half. `let email = canonical_email(email);` rebinds a
/// local; `&account.email` reads the field; `req.email == other` compares it; the `warn!` is
/// prose that happens to contain both the word `email` and — inside `password-reset` — the
/// letters `SET`, which is a false positive the real tree served up the first time this test
/// ran; and `email_verified` and `Column::EmailVerified` are a **different column**, which this
/// census is deliberately not about and which an identifier-boundary bug would swallow.
const SCANNER_FIXTURE: &str = "//! A module doc naming email: Set(…) and Column::Email in \
                               prose.\n\
                               /// An intra-doc link to [`user::Column::Email`].\n\
                               #[cfg(test)]\n\
                               mod message_invariants;\n\
                               email: Set(email.to_owned()),\n\
                               account.email = Set(canonical);\n\
                               .filter(user::Column::Email.eq(email))\n\
                               .col(ColumnDef::new(Users::Email).string_len(320).not_null())\n\
                               r#\"UPDATE \"users\" SET \"email\" = lower(\"email\")\"#,\n\
                               let email = canonical_email(email);\n\
                               mail.send_password_changed(&account.email).await;\n\
                               if req.email == other {\n\
                               warn!(\"the password-reset email was not sent\");\n\
                               email_verified: Set(true),\n\
                               .filter(user::Column::EmailVerified.eq(true))\n\
                               #[cfg(test)]\n\
                               mod tests {\n\
                               email: Set(\"nobody@example.com\".to_owned()),\n\
                               }\n";

#[test]
fn the_scanner_sees_every_write_shape_and_skips_prose_test_blocks_and_the_neighbouring_column() {
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    let named: Vec<&str> = production
        .lines
        .into_iter()
        .filter(|line| could_write_the_column(line))
        .collect();

    assert_eq!(
        named,
        vec![
            "email: Set(email.to_owned()),",
            "account.email = Set(canonical);",
            ".filter(user::Column::Email.eq(email))",
            ".col(ColumnDef::new(Users::Email).string_len(320).not_null())",
            "r#\"UPDATE \"users\" SET \"email\" = lower(\"email\")\"#,",
        ],
        "the census reads the five lines that could write the column and skips the two doc \
         comments, the write inside `#[cfg(test)]`, a local rebind, a read of the field, a \
         comparison against it, a log line whose prose contains both `email` and the letters \
         `SET`, and both mentions of a different column whose name starts with this one's"
    );
}

#[test]
fn the_scanner_reports_a_cfg_test_module_declaration_as_test_only() {
    let production = production_text(Path::new("fixture.rs"), SCANNER_FIXTURE);

    assert_eq!(
        production.test_only_modules,
        vec!["message_invariants"],
        "a module declared under `#[cfg(test)]` is a whole file of test code, and the census has \
         to drop the file rather than the declaration"
    );
}
