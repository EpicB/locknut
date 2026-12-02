//! **The deploy runbook cannot fall behind the tree** (spec
//! 2026-09-23-deploy-runbook-and-cold-start-budget, technical-spec §13; criteria 1, 5, 11, 12).
//!
//! README.md's `## Deploying` section is prose an operator follows, and prose does not fail a
//! build. These tests make four of its promises fail one:
//!
//! - README.md has exactly one `## Deploying` heading (criterion 1).
//! - Every migration `Migrator::migrations()` registers has a row in the table under
//!   `### Migrations` (criterion 5). The eleventh migration will be written by someone who has
//!   never read the spec. This test is how they find out the runbook has a table.
//! - Each of the five environment-only secrets is named under `### Rotating a secret`
//!   (criterion 11). `.env.example` cites `security.md §1` once per secret, so a sixth citation
//!   fails here until the runbook's entry and [`SECRETS`] are both extended.
//! - No fenced code block in the section is tagged `sql` (criterion 12). The one statement an
//!   operator needs lives under `### Re-queuing or discarding one`, where a test runs it.
//!
//! Beside these runbook tests, the alert pin, `the_alert_rules_match_lines_the_code_writes`,
//! keeps Grafana's alert rules matched to the lines the code writes (spec
//! 2026-11-23-background-loop-alerts, technical-spec §11; criterion 13). Each rule in
//! `observability/grafana/alert-rules.yaml` counts the log lines whose message begins with its
//! phrase, so a reworded line would silence its rule with nothing failing. The pin fails unless
//! each phrase follows a `"` in the source file that writes it and its rule's whole query, in
//! technical-spec §7's shape, is in the rules file: the query holds the phrase twice, and a rule
//! with either copy changed counts the wrong lines. It also fails if `observability/compose.yaml`
//! loses the read-only mount line, if the rules file holds a `$`, or if README.md's `### Alerts`
//! is not inside `## Observability`, found by the same scan as a `## Deploying` subsection
//! (below). It reads its files through a read of its own, and its failures name that spec, not
//! this one.
//!
//! # Why rows and a subsection, not "anywhere in the section"
//!
//! The newest migration's name also appears in the section's prose about `migrate down`, and
//! `APP__DATABASE__URL` also appears under `### First deploy`. A check over the whole section
//! would still pass after deleting that migration's table row or that secret's rotation entry.
//! So a migration counts only when a table row's first cell names it, and a secret counts only
//! when `### Rotating a secret` names it.
//!
//! # What "the section" is
//!
//! Technical-spec §13's definition, and nothing cleverer: the text from the line that is exactly
//! `## Deploying` to the next line starting `## `. A `### ` subsection is found the same way
//! inside it, ending at the next line starting `### `. The scan is line-based and does not track
//! fenced code. A line inside a code block that starts `## ` would end the section early: the
//! row and secret checks would most likely fail, but an `sql` fence after that point would go
//! unseen.
//!
//! No database and no network. `Migrator::migrations()` is a pure list, and the files are
//! read from the crate root at run time, so a failure to read one is a test failure that names
//! the path and the test's spec, not a compile error.

use std::ops::Range;

use rust_backend::migrations::Migrator;
use sea_orm_migration::MigratorTrait;

/// The spec the runbook tests enforce, named in each of their failures so a reader has a folder
/// to open.
const SPEC_FOLDER: &str = ".agent-os/specs/2026-09-23-deploy-runbook-and-cold-start-budget/";

/// The two files the runbook tests read. `env!` is expanded at compile time, so these are fixed
/// paths.
const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");
const ENV_TEMPLATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env.example");

/// The runbook's heading, and the two subsections these tests read (technical-spec §2).
const DEPLOYING: &str = "## Deploying";
const MIGRATIONS: &str = "### Migrations";
const ROTATING: &str = "### Rotating a secret";

/// Where a statement an operator needs belongs, instead of the runbook.
const REQUEUING: &str = "### Re-queuing or discarding one";

/// The environment-only secrets: the ones `.env.example` marks with [`CITATION`].
///
/// Its length is also how many citations `.env.example` must hold. A new secret is added here
/// and under `### Rotating a secret` in the same commit.
const SECRETS: [&str; 5] = [
    "APP__DATABASE__URL",
    "APP__REDIS__URL",
    "APP__AUTH__JWT_SECRET",
    "APP__SMTP__PASSWORD",
    "APP__SMS__AUTH_TOKEN",
];

/// The citation `.env.example` gives each environment-only secret.
const CITATION: &str = "security.md §1";

/// The lines of the one section headed exactly `heading`, as a range of indices into `lines`.
///
/// The section starts at the line that is exactly `heading` (trailing whitespace aside). It runs
/// up to, not including, the next line starting with the heading's own marker (`## ` for
/// `## Deploying`, `### ` for a subsection), or to the end of `lines`. A `### ` line does not end
/// a `## ` section, and a `## ` line does not end a `### ` one, so a subsection is looked for
/// only inside the section that holds it.
///
/// `Err` carries how many lines are exactly `heading` when that is not one.
fn section(lines: &[&str], heading: &str) -> Result<Range<usize>, usize> {
    let marker = heading.split_inclusive(' ').next().unwrap_or(heading);
    let headings: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim_end() == heading)
        .map(|(index, _)| index)
        .collect();
    let [start] = headings[..] else {
        return Err(headings.len());
    };
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.starts_with(marker))
        .map_or(lines.len(), |offset| start + 1 + offset);
    Ok(start..end)
}

/// Whether `line` is a Markdown table row whose first cell names `migration`, with or without
/// backticks.
fn is_row_for(line: &str, migration: &str) -> bool {
    line.trim_start()
        .strip_prefix('|')
        .and_then(|cells| cells.split('|').next())
        .is_some_and(|first| first.trim().trim_matches('`') == migration)
}

/// Whether `line` opens a fenced code block tagged `sql`. After trimming, it starts with three or
/// more backticks, and the first word of the info string after them is `sql` in any case.
fn opens_sql_fence(line: &str) -> bool {
    line.trim()
        .strip_prefix("```")
        .and_then(|info| info.trim_start_matches('`').split_whitespace().next())
        .is_some_and(|language| language.eq_ignore_ascii_case("sql"))
}

/// How many times `text` cites [`CITATION`] itself. `security.md §12` is a different section and
/// does not count.
fn section_one_citations(text: &str) -> usize {
    text.match_indices(CITATION)
        .filter(|(at, found)| {
            !text[at + found.len()..].starts_with(|next: char| next.is_ascii_digit())
        })
        .count()
}

/// The file at `path`, or a failure naming it and this spec.
fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| {
        panic!(
            "cannot read {path}: {error}. tests/runbook.rs checks the deploy runbook against the \
             tree and needs this file (spec {SPEC_FOLDER})."
        )
    })
}

/// The failure for a README.md with other than one `## Deploying` heading.
fn deploying_heading_failure(found: usize) -> String {
    format!(
        "README.md has {found} lines that are exactly `{DEPLOYING}`, and it must have exactly \
         one. The deploy runbook is that one section, from its heading to the next line starting \
         `## `, after the worker's `### Shutdown` and before `## Checks` (spec {SPEC_FOLDER}, \
         technical-spec §2 and §13, criterion 1)."
    )
}

/// The range of `lines` that is README.md's `## Deploying` section, or a failure naming the
/// heading and this spec.
fn deploying(lines: &[&str]) -> Range<usize> {
    section(lines, DEPLOYING).unwrap_or_else(|found| panic!("{}", deploying_heading_failure(found)))
}

/// The range of `lines` that is `heading`'s subsection of the `## Deploying` section, or a
/// failure naming both headings and this spec.
fn subsection(lines: &[&str], heading: &str) -> Range<usize> {
    let deploying = deploying(lines);
    let within = section(&lines[deploying.clone()], heading).unwrap_or_else(|found| {
        panic!(
            "README.md's `{DEPLOYING}` section has {found} lines that are exactly `{heading}`, \
             and it must have exactly one. Technical-spec §2 names the section's seven \
             subsections, in order (spec {SPEC_FOLDER})."
        )
    });
    deploying.start + within.start..deploying.start + within.end
}

#[test]
fn the_readme_has_exactly_one_deploying_heading() {
    // arrange
    let readme = read(README);
    let lines: Vec<&str> = readme.lines().collect();

    // act
    let found = section(&lines, DEPLOYING);

    // assert
    if let Err(count) = found {
        panic!("{}", deploying_heading_failure(count));
    }
}

#[test]
fn every_registered_migration_has_a_row_in_the_runbooks_migration_table() {
    // arrange
    let readme = read(README);
    let lines: Vec<&str> = readme.lines().collect();
    let table = &lines[subsection(&lines, MIGRATIONS)];
    let migrations = Migrator::migrations();

    // act
    let missing: Vec<&str> = migrations
        .iter()
        .map(|migration| migration.name())
        .filter(|name| !table.iter().any(|line| is_row_for(line, name)))
        .collect();

    // assert
    let failures: Vec<String> = missing
        .iter()
        .map(|name| {
            format!(
                "`{name}` is registered in `Migrator::migrations()` (src/migrations/mod.rs) but \
                 has no row in the migration table under `{MIGRATIONS}` in README.md's \
                 `{DEPLOYING}` section. Add a row for it to that table, newest first: the \
                 migration's name in the first cell, what its `down` destroys, whether the \
                 current binary runs without it, and whether a release older than it runs on a \
                 schema that has it (spec {SPEC_FOLDER}, technical-spec §4, criterion 5)."
            )
        })
        .collect();
    assert!(missing.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn every_environment_only_secret_is_named_under_rotating_a_secret() {
    // arrange
    let readme = read(README);
    let lines: Vec<&str> = readme.lines().collect();
    let rotating = lines[subsection(&lines, ROTATING)].join("\n");

    // act
    let missing: Vec<&str> = SECRETS
        .into_iter()
        .filter(|secret| !rotating.contains(secret))
        .collect();

    // assert
    let failures: Vec<String> = missing
        .iter()
        .map(|secret| {
            format!(
                "`{secret}` is not named under `{ROTATING}` in README.md's `{DEPLOYING}` \
                 section. Every environment-only secret has an entry there: what rotating it \
                 does to a running instance, and the order to do it in (spec {SPEC_FOLDER}, \
                 technical-spec §6, criterion 11)."
            )
        })
        .collect();
    assert!(missing.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn the_environment_template_cites_security_section_one_once_per_listed_secret() {
    // arrange
    let template = read(ENV_TEMPLATE);

    // act
    let citations = section_one_citations(&template);

    // assert
    assert_eq!(
        citations,
        SECRETS.len(),
        ".env.example cites `{CITATION}` {citations} times, but tests/runbook.rs lists {} \
         environment-only secrets ({}). The template cites that section once for each secret, \
         so a secret was probably added or removed. For a new secret, add an entry for it under \
         `{ROTATING}` in README.md's `{DEPLOYING}` section and add its name to `SECRETS` in \
         tests/runbook.rs. For a removed one, take it out of both. If no secret changed, the \
         template gained or lost a citation and should cite the section once per secret \
         (spec {SPEC_FOLDER}, technical-spec §13, criterion 11).",
        SECRETS.len(),
        SECRETS.join(", ")
    );
}

#[test]
fn no_fenced_block_in_the_deploying_section_is_tagged_sql() {
    // arrange
    let readme = read(README);
    let lines: Vec<&str> = readme.lines().collect();
    let deploying = deploying(&lines);

    // act
    let fences: Vec<String> = lines[deploying.clone()]
        .iter()
        .enumerate()
        .filter(|(_, line)| opens_sql_fence(line))
        .map(|(index, line)| format!("  README.md:{}: {}", deploying.start + index + 1, line))
        .collect();

    // assert
    assert!(
        fences.is_empty(),
        "README.md's `{DEPLOYING}` section opens a fenced code block tagged `sql`:\n{}\nThe \
         runbook prints no SQL. A statement an operator needs belongs under `{REQUEUING}`, where \
         a test runs it, and the runbook links there. Demotion is D47's gap and has no \
         statement (spec {SPEC_FOLDER}, technical-spec §2, criterion 12).",
        fences.join("\n")
    );
}

/// The spec the alert pin enforces, named in each of its failures.
const ALERTS_SPEC_FOLDER: &str = ".agent-os/specs/2026-11-23-background-loop-alerts/";

/// The files the alert pin reads besides [`README`], fixed paths in the same way.
const ALERT_RULES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/observability/grafana/alert-rules.yaml"
);
const OBSERVABILITY_COMPOSE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/observability/compose.yaml");
const WORKER_SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/utilities/workflows/worker.rs"
);
const MAIN_SOURCE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs");

/// The `grafana` service's line that mounts the rules file read-only (technical-spec §6).
const ALERT_RULES_MOUNT: &str =
    "- ./grafana/alert-rules.yaml:/etc/grafana/provisioning/alerting/rust-backend.yaml:ro";

/// README.md's section on the local stack, and the subsection each rule's annotation sends a
/// reader to.
const OBSERVABILITY: &str = "## Observability";
const ALERTS: &str = "### Alerts";

/// The file at `path`, or a failure naming it and the alerts spec.
fn read_for_alerts(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|error| {
        panic!(
            "cannot read {path}: {error}. tests/runbook.rs checks Grafana's alert rules against \
             the lines the code writes and needs this file (spec {ALERTS_SPEC_FOLDER}, \
             technical-spec §11)."
        )
    })
}

#[test]
fn the_alert_rules_match_lines_the_code_writes() {
    // arrange
    let rules = read_for_alerts(ALERT_RULES);
    let compose = read_for_alerts(OBSERVABILITY_COMPOSE);
    let worker_source = read_for_alerts(WORKER_SOURCE);
    let main_source = read_for_alerts(MAIN_SOURCE);
    let readme = read_for_alerts(README);
    let lines: Vec<&str> = readme.lines().collect();
    let phrases = [
        (
            "the notice is undeliverable",
            "src/utilities/workflows/worker.rs",
            &worker_source,
        ),
        (
            "a worker tick panicked",
            "src/utilities/workflows/worker.rs",
            &worker_source,
        ),
        (
            "a background loop ended before shutdown was asked for",
            "src/main.rs",
            &main_source,
        ),
    ];

    // act
    let mut failures = Vec::new();
    for (phrase, source, text) in phrases {
        if !text.contains(&format!("\"{phrase}")) {
            failures.push(format!(
                "{source} holds no `\"{phrase}`: no string literal in it has the phrase straight \
                 after its opening quote. The phrase's alert rule counts the log lines whose \
                 message begins with it, so a reworded line would silence the rule with nothing \
                 else failing. Put the phrase back at the start of the line's literal, or change \
                 it in one commit in {source}, in its rule's query in \
                 observability/grafana/alert-rules.yaml, under `{ALERTS}` in README.md and in \
                 tests/runbook.rs (spec {ALERTS_SPEC_FOLDER}, technical-spec §6 and §11, \
                 criterion 13)."
            ));
        }
        let query = format!(
            r#"sum(count_over_time({{service_name="rust-backend"}} |= "{phrase}" | json message | message =~ "{phrase}.*" [5m]))"#
        );
        if !rules.contains(&query) {
            failures.push(format!(
                "observability/grafana/alert-rules.yaml does not hold the query of the rule for \
                 `{phrase}`, which is technical-spec §7's shape with the phrase in both \
                 places:\n  {query}\nA change to either place, the line filter after `|=` or \
                 the anchored match after `=~`, makes the rule count something other than the \
                 lines it is for. The file is read as text, so the query must appear there \
                 exactly as printed above, unescaped, as in a single-quoted YAML scalar \
                 (spec {ALERTS_SPEC_FOLDER}, technical-spec §7, criterion 13)."
            ));
        }
    }
    if !compose.lines().any(|line| line.trim() == ALERT_RULES_MOUNT) {
        failures.push(format!(
            "observability/compose.yaml has no line that is exactly `{ALERT_RULES_MOUNT}`, \
             indentation aside. That line, in the `grafana` service's `volumes`, mounts the rules \
             file read-only into Grafana's alerting provisioning: without it Grafana does not \
             load the rules from the file, and without its `:ro` the mount is read-write \
             (spec {ALERTS_SPEC_FOLDER}, technical-spec §6, criterion 13)."
        ));
    }
    let dollars: Vec<String> = rules
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains('$'))
        .map(|(index, line)| {
            format!(
                "  observability/grafana/alert-rules.yaml:{}: {line}",
                index + 1
            )
        })
        .collect();
    if !dollars.is_empty() {
        failures.push(format!(
            "observability/grafana/alert-rules.yaml holds a `$`:\n{}\nGrafana expands environment \
             variables in provisioning files, so the file must hold no `$` anywhere, a comment \
             included (spec {ALERTS_SPEC_FOLDER}, technical-spec §6, criterion 13).",
            dollars.join("\n")
        ));
    }
    let alerts =
        section(&lines, OBSERVABILITY).map(|observability| section(&lines[observability], ALERTS));
    match alerts {
        Err(found) => failures.push(format!(
            "README.md has {found} lines that are exactly `{OBSERVABILITY}`, and it must have \
             exactly one. `{ALERTS}` is looked for only inside that section, from its heading to \
             the next line starting `## ` (spec {ALERTS_SPEC_FOLDER}, technical-spec §9, \
             criterion 13)."
        )),
        Ok(Err(found)) => failures.push(format!(
            "README.md's `{OBSERVABILITY}` section has {found} lines that are exactly \
             `{ALERTS}`, and it must have exactly one. Each alert rule's annotation sends a \
             reader there for what the rule means and what to do (spec {ALERTS_SPEC_FOLDER}, \
             technical-spec §6 and §9, criterion 13)."
        )),
        Ok(Ok(_)) => {}
    }

    // assert
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// `markdown` split into lines, for the unit tests' fixtures.
fn lines_of(markdown: &str) -> Vec<&str> {
    markdown.lines().collect()
}

#[test]
fn a_file_with_two_deploying_headings_has_no_section_and_reports_two() {
    // arrange
    let lines = lines_of("# Project\n\n## Deploying\n\nFirst.\n\n## Deploying\n\nSecond.\n");

    // act
    let found = section(&lines, DEPLOYING);

    // assert
    assert_eq!(found, Err(2));
}

#[test]
fn a_file_with_no_deploying_heading_has_no_section_and_reports_none() {
    // arrange: near misses, none of them exactly the heading
    let lines = lines_of("# Project\n\n## Deploying the worker\n\n### Deploying\n\n## Checks\n");

    // act
    let found = section(&lines, DEPLOYING);

    // assert
    assert_eq!(found, Err(0));
}

#[test]
fn a_section_runs_from_its_heading_to_the_next_line_starting_a_level_two_heading() {
    // arrange
    let lines = lines_of(
        "# Project\n## Before\n## Deploying\nIntro.\n### Migrations\nRow.\n## Checks\nRun.\n",
    );

    // act
    let found = section(&lines, DEPLOYING).map(|range| &lines[range]);

    // assert
    assert_eq!(
        found,
        Ok(&["## Deploying", "Intro.", "### Migrations", "Row."][..])
    );
}

#[test]
fn a_section_with_no_heading_after_it_runs_to_the_end_of_the_file() {
    // arrange
    let lines = lines_of("# Project\n## Deploying\nIntro.\n### First deploy\nLast line.\n");

    // act
    let found = section(&lines, DEPLOYING).map(|range| &lines[range]);

    // assert
    assert_eq!(
        found,
        Ok(&["## Deploying", "Intro.", "### First deploy", "Last line."][..])
    );
}

#[test]
fn a_subsection_runs_to_the_next_line_starting_a_level_three_heading() {
    // arrange
    let lines = lines_of("## Deploying\n### Migrations\n| `m1` |\n#### Detail\n### Rolling back\n");

    // act
    let found = section(&lines, MIGRATIONS).map(|range| &lines[range]);

    // assert
    assert_eq!(
        found,
        Ok(&["### Migrations", "| `m1` |", "#### Detail"][..])
    );
}

#[test]
fn a_migration_has_a_row_only_when_a_rows_first_cell_names_it() {
    // arrange
    let named = "| `m20260921_000010_create_outbox_messages` | the table | serves | yes |";
    let bare = "| m20260921_000010_create_outbox_messages | the table | serves | yes |";
    let prose = "leaves `m20260921_000010_create_outbox_messages` pending.";
    let later_cell =
        "| `m20260728_000009_create_uploads` | see m20260921_000010_create_outbox_messages |";

    // act
    let verdicts = [named, bare, prose, later_cell]
        .map(|line| is_row_for(line, "m20260921_000010_create_outbox_messages"));

    // assert
    assert_eq!(verdicts, [true, true, false, false]);
}

#[test]
fn a_backtick_fence_tagged_sql_in_any_case_opens_an_sql_fence() {
    // arrange
    let openers = [
        "```sql",
        "```SQL",
        "  ```Sql",
        "````sql",
        "``` sql",
        "```sql title=x",
    ];

    // act
    let verdicts = openers.map(opens_sql_fence);

    // assert
    assert_eq!(verdicts, [true; 6], "for {openers:?}");
}

#[test]
fn other_fences_and_prose_mentioning_sql_do_not_open_an_sql_fence() {
    // arrange
    let lines = [
        "```",
        "```bash",
        "```sh",
        "Never paste a ```sql block here.",
        "sql",
        "`sql`",
    ];

    // act
    let verdicts = lines.map(opens_sql_fence);

    // assert
    assert_eq!(verdicts, [false; 6], "for {lines:?}");
}

#[test]
fn a_citation_of_section_twelve_is_not_a_citation_of_section_one() {
    // arrange
    let text = "(security.md §1) and (security.md §12) and (security.md §10) and security.md §1.";

    // act
    let citations = section_one_citations(text);

    // assert
    assert_eq!(citations, 2);
}
