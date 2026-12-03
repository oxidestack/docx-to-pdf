//! Tracked changes accepted on request, on a real instance (this binary in instance mode, hosting
//! LibreOfficeKit): the corpus's `tracked-changes-sections.docx` carries tracked insertions and deletions by two
//! authors; without the flag its PDF renders the revisions inline, as `moalhaddar/docx-to-pdf` renders them, and
//! with the flag the deletions are gone and the insertions are the text. The revisions the assertions look for
//! are read from the document's own `word/document.xml`, so they are the committed document's, whatever the
//! generator wrote. A document without tracked changes converts to the same text with the flag as without it.
//!
//! LibreOfficeKit does not run on macOS: this runs in `tools/instance-test/` (`tools/instance-test/run.sh`). Off
//! Linux the tests are ignored with the reason; on a Linux without LibreOffice they print a skip and pass, unless
//! `DOCX_TO_PDF_REQUIRE_LOK=1` (the container sets it).

use std::io::Read as _;
use std::path::{Path, PathBuf};

use docx_to_pdf::instance::PROGRAM_DIR;
use docx_to_pdf::instance::driver::{Instance, Launcher};
use docx_to_pdf::instance::protocol::{AcceptOutcome, Answer};

/// Why this cannot run here, if it cannot.
fn skip_reason() -> Option<String> {
    let required = std::env::var_os("DOCX_TO_PDF_REQUIRE_LOK").is_some_and(|v| v == "1");
    let missing = if !cfg!(target_os = "linux") {
        Some("LibreOfficeKit runs on Linux only".to_string())
    } else if !Path::new(PROGRAM_DIR).join("libmergedlo.so").exists() {
        Some(format!("no {PROGRAM_DIR}/libmergedlo.so"))
    } else {
        None
    };
    match missing {
        Some(reason) if required => panic!("DOCX_TO_PDF_REQUIRE_LOK=1 but {reason}"),
        other => other,
    }
}

fn document() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus/documents/features/tracked-changes-sections.docx")
}

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("upstream/docx-to-pdf/examples/ex1/input.docx")
}

fn launcher(profiles: &Path) -> Launcher {
    Launcher::new(env!("CARGO_BIN_EXE_docx-to-pdf"), profiles)
}

/// The document's text as `pdftotext` reads it from the PDF at `path`.
fn text_of(path: &Path) -> String {
    let out = std::process::Command::new("pdftotext")
        .arg(path)
        .arg("-")
        .output()
        .expect("pdftotext runs; the instance-test container has poppler-utils");
    assert!(
        out.status.success(),
        "pdftotext {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// How many times `word` stands alone in `text`: one token each, punctuation around a token and around
/// the word itself aside.
fn occurrences(text: &str, word: &str) -> usize {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric());
    text.split_whitespace()
        .filter(|token| token.trim_matches(|c: char| !c.is_alphanumeric()) == word)
        .count()
}

/// The raw inner XML of every `<tag>…</tag>` element of `xml`, in order. A tag that merely starts the same
/// (`w:t` against `w:tab`) does not count. The corpus document is written by the generator, not parsed from
/// hostile input, so this reads exactly as far as its own markup goes.
fn inner_of(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(offset) = rest.find(&open) {
        let after = &rest[offset + open.len()..];
        if !after.starts_with(['>', ' ']) {
            rest = &rest[offset + 1..];
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        let body = &after[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        out.push(body[..end].to_owned());
        rest = &body[end + close.len()..];
    }
    out
}

/// The text of every `<tag>…</tag>` element, entities unescaped.
fn fragments(xml: &str, tag: &str) -> Vec<String> {
    inner_of(xml, tag)
        .iter()
        .map(|body| unescape(body.trim()))
        .collect()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The tracked deletions' and the tracked insertions' words, from the document's own main part: what the PDF
/// must carry while the revisions render inline (the deletions) and after they are accepted (the insertions).
fn revisions(docx: &Path) -> (Vec<String>, Vec<String>) {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(docx).unwrap()).unwrap();
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .expect("the corpus document has its main part")
        .read_to_string(&mut xml)
        .unwrap();
    let deleted = fragments(&xml, "w:delText");
    let inserted: Vec<String> = inner_of(&xml, "w:ins")
        .iter()
        .flat_map(|run| fragments(run, "w:t"))
        .collect();
    assert!(!deleted.is_empty(), "the document has tracked deletions");
    assert!(!inserted.is_empty(), "the document has tracked insertions");
    (deleted, inserted)
}

#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "LibreOfficeKit runs on Linux only: tools/instance-test/run.sh"
)]
async fn without_the_flag_the_revisions_render_inline_and_with_it_the_deletions_are_gone() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipped: {reason}");
        return;
    }
    let (profiles, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut instance = Instance::start(&launcher(profiles.path())).await.unwrap();

    // Without the flag: the revisions render inline, as today, and the answer says nothing was asked.
    let revisions_rendered = work.path().join("revisions.pdf");
    let answer = instance
        .convert(&document(), &revisions_rendered, false)
        .await
        .unwrap();
    assert!(
        matches!(answer, Answer::Converted { accepted: None, .. }),
        "{answer:?}"
    );

    // With the flag: the deletions are gone, the insertions are the text.
    let accepted = work.path().join("accepted.pdf");
    let answer = instance
        .convert(&document(), &accepted, true)
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            Answer::Converted {
                accepted: Some(AcceptOutcome::Accepted),
                ..
            }
        ),
        "{answer:?}"
    );

    let (rendered, final_text) = (text_of(&revisions_rendered), text_of(&accepted));
    assert_ne!(rendered, final_text, "accepting changed nothing");
    let (deleted, inserted) = revisions(&document());
    // The revisions are counted per word, punctuation aside: a word deleted with a period and the same
    // word without one are the same word in the PDF's text, and their deletions add up.
    let mut deleted_times = std::collections::BTreeMap::new();
    for word in &deleted {
        *deleted_times
            .entry(word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
            .or_default() += 1;
    }
    assert!(!deleted_times.is_empty());
    for (word, deleted_times) in deleted_times {
        let rendered_times = occurrences(&rendered, &word);
        let final_times = occurrences(&final_text, &word);
        assert!(
            rendered_times >= deleted_times,
            "{word:?}: the revisions are not rendered inline: {rendered}"
        );
        assert_eq!(
            final_times + deleted_times,
            rendered_times,
            "{word:?}: the deletions are not accepted"
        );
    }
    // An insertion survives the acceptance, whatever else happened to its word elsewhere: the final text
    // still carries at least as many of it as the document inserted.
    let mut inserted_times = std::collections::BTreeMap::new();
    for word in &inserted {
        *inserted_times
            .entry(word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
            .or_default() += 1;
    }
    for (word, inserted_times) in inserted_times {
        assert!(
            occurrences(&final_text, &word) >= inserted_times,
            "{word:?}: an insertion did not survive the acceptance"
        );
    }

    instance.stop().await.unwrap();
}

#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "LibreOfficeKit runs on Linux only: tools/instance-test/run.sh"
)]
async fn a_document_without_tracked_changes_converts_to_the_same_text_with_the_flag() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipped: {reason}");
        return;
    }
    let (profiles, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut instance = Instance::start(&launcher(profiles.path())).await.unwrap();

    let asked = work.path().join("asked.pdf");
    let answer = instance.convert(&example(), &asked, true).await.unwrap();
    assert!(
        matches!(
            answer,
            Answer::Converted {
                accepted: Some(AcceptOutcome::Accepted),
                ..
            }
        ),
        "{answer:?}: the command is a no-op on a document without revisions, not a failure"
    );
    let plain = work.path().join("plain.pdf");
    let answer = instance.convert(&example(), &plain, false).await.unwrap();
    assert!(
        matches!(answer, Answer::Converted { accepted: None, .. }),
        "{answer:?}"
    );
    assert_eq!(
        text_of(&asked),
        text_of(&plain),
        "accepting on a document without revisions changed its text"
    );

    // And asking twice answers the same text again.
    let again = work.path().join("again.pdf");
    let answer = instance.convert(&document(), &again, true).await.unwrap();
    assert!(
        matches!(
            answer,
            Answer::Converted {
                accepted: Some(AcceptOutcome::Accepted),
                ..
            }
        ),
        "{answer:?}"
    );
    let once_more = work.path().join("once-more.pdf");
    instance
        .convert(&document(), &once_more, true)
        .await
        .unwrap();
    assert_eq!(text_of(&again), text_of(&once_more), "not idempotent");

    instance.stop().await.unwrap();
}

/// A flagged conversion sets up an extra view and a no-op callback to make the dispatch run, then tears them
/// down. The next, unflagged conversion on the same instance must render the revisions inline again — the
/// extra view and callback the flag needed did not leak into the pooled instance's state.
#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "LibreOfficeKit runs on Linux only: tools/instance-test/run.sh"
)]
async fn a_flagged_conversion_leaves_the_next_unflagged_one_rendering_revisions_inline() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipped: {reason}");
        return;
    }
    let (profiles, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut instance = Instance::start(&launcher(profiles.path())).await.unwrap();

    // Flagged first: the revisions are accepted, the deletions are gone.
    let accepted = work.path().join("accepted.pdf");
    let answer = instance
        .convert(&document(), &accepted, true)
        .await
        .unwrap();
    assert!(
        matches!(
            answer,
            Answer::Converted {
                accepted: Some(AcceptOutcome::Accepted),
                ..
            }
        ),
        "{answer:?}"
    );

    // Unflagged next, on the same instance: the revisions render inline again, as today.
    let revisions_pdf = work.path().join("revisions.pdf");
    let answer = instance
        .convert(&document(), &revisions_pdf, false)
        .await
        .unwrap();
    assert!(
        matches!(answer, Answer::Converted { accepted: None, .. }),
        "{answer:?}"
    );
    let (rendered, final_text) = (text_of(&revisions_pdf), text_of(&accepted));
    assert_ne!(
        rendered, final_text,
        "the unflagged conversion accepted too"
    );
    let (deleted, _) = revisions(&document());
    let mut deleted_times = std::collections::BTreeMap::new();
    for word in &deleted {
        *deleted_times
            .entry(word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
            .or_default() += 1;
    }
    for (word, n) in &deleted_times {
        assert!(
            occurrences(&rendered, word) >= *n,
            "{word:?}: the unflagged conversion does not render the deletions inline: {rendered}"
        );
    }

    instance.stop().await.unwrap();
}
