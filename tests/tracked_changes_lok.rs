//! Tracked changes accepted on request, on a real instance (this binary in instance mode, hosting
//! LibreOfficeKit): the corpus's `tracked-changes-sections.docx` carries tracked insertions and deletions by two
//! authors; without the flag its PDF renders the revisions inline, as `moalhaddar/docx-to-pdf` renders them, and
//! with the flag the deletions are gone and the insertions are the text. The revisions the assertions look for
//! are read from the document's own `word/document.xml`, so they are the committed document's, whatever the
//! generator wrote. A document without tracked changes converts to the same text with the flag as without it.
//! A document whose revisions a password locks (Word's Restrict Editing) is a self-made fixture: the test asserts
//! the invariant the `tracked_changes` counter is for — the outcome is `accepted` if and only if the PDF text no
//! longer has the deleted words.
//!
//! LibreOfficeKit does not run on macOS: this runs in `tools/instance-test/` (`tools/instance-test/run.sh`). Off
//! Linux the tests are ignored with the reason; on a Linux without LibreOffice they print a skip and pass, unless
//! `DOCX_TO_PDF_REQUIRE_LOK=1` (the container sets it).

use std::io::Read as _;
use std::io::Write as _;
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

/// Tracked table rows and tracked table columns (the corpus's `tracked-table-cells.docx` and
/// `tracked-table-columns.docx`) take their own path in `SwDocShell::Execute` for
/// `FN_REDLINE_ACCEPT_ALL` (`sw/source/uibase/app/docsh2.cxx`); both are accepted on request.
fn tracked_table_documents() -> Vec<PathBuf> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/documents/features");
    ["tracked-table-cells.docx", "tracked-table-columns.docx"]
        .into_iter()
        .map(|name| base.join(name))
        .collect()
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

/// The tracked deletions' words from the document's main part, without asserting they exist: a document
/// whose tracked changes are only insertions has none, and the table tests check what is there.
fn deleted_words(docx: &Path) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(docx).unwrap()).unwrap();
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .expect("the corpus document has its main part")
        .read_to_string(&mut xml)
        .unwrap();
    fragments(&xml, "w:delText")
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

/// A small, self-made DOCX whose revisions a password locks: one paragraph with a tracked insertion
/// (`"inserted"`) and a tracked deletion (`"deleted"`), plus a plain word (`"keep"`), and
/// `w:documentProtection w:edit="trackedChanges" w:enforcement="1"` in `word/settings.xml`. Without
/// `w:enforcement="1"` Word and LibreOffice treat the protection as not applied; the fixture is written
/// the way Word does, so it carries a real lock. The fixture is written here, not generated by a word
/// processor, so it carries exactly the markup the test asserts on.
fn protected_document(dir: &Path) -> PathBuf {
    let path = dir.join("protected.docx");
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(
        std::fs::File::create(&path).unwrap(),
    ));
    let opts = zip::write::SimpleFileOptions::default();
    let content_types = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/settings.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml"/>
</Types>"#;
    zip.start_file("[Content_Types].xml", opts).unwrap();
    zip.write_all(content_types).unwrap();
    let rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
    zip.start_file("_rels/.rels", opts).unwrap();
    zip.write_all(rels).unwrap();
    let doc_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>
</Relationships>"#;
    zip.start_file("word/_rels/document.xml.rels", opts)
        .unwrap();
    zip.write_all(doc_rels).unwrap();
    let document = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body><w:p>
<w:r><w:t xml:space="preserve">keep </w:t></w:r>
<w:ins w:id="1" w:author="a" w:date="2026-01-01T00:00:00Z"><w:r><w:t xml:space="preserve">inserted </w:t></w:r></w:ins>
<w:del w:id="2" w:author="a" w:date="2026-01-01T00:00:00Z"><w:r><w:delText>deleted</w:delText></w:r></w:del>
</w:p></w:body>
</w:document>"#;
    zip.start_file("word/document.xml", opts).unwrap();
    zip.write_all(document).unwrap();
    let settings = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:trackRevisions/>
<w:documentProtection w:edit="trackedChanges" w:enforcement="1" w:cryptProviderType="rsaFull" w:cryptAlgorithmClass="hash" w:cryptAlgorithmType="typeAny" w:cryptAlgorithmSid="14" w:cryptSpinCount="100000" w:hash="vB3zZ6wJ5wL8qH9kM2nF4tX7rP1sY0aE=" w:saltValue="c2FsdHNhbHRzYWx0c2FsdA=="/>
</w:settings>"#;
    zip.start_file("word/settings.xml", opts).unwrap();
    zip.write_all(settings).unwrap();
    zip.finish().unwrap();
    path
}

/// A document whose revisions a password locks (Word's Restrict Editing, `w:documentProtection
/// w:edit="trackedChanges" w:enforcement="1"` with `<w:trackRevisions/>`) is converted with the flag.
/// The test asserts the outcome the lock gives and the invariant that goes with it: on LibreOffice
/// 26.8.2.2 the lock is enforced, the redlines remain, the outcome is `protected`, and the deleted
/// words are still in the PDF. It also checks that without the flag the same document's PDF carries
/// the deleted words, so the fixture proves something.
#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "LibreOfficeKit runs on Linux only: tools/instance-test/run.sh"
)]
async fn a_protected_document_accepts_iff_the_deletions_are_gone() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipped: {reason}");
        return;
    }
    let (profiles, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut instance = Instance::start(&launcher(profiles.path())).await.unwrap();
    let docx = protected_document(work.path());

    // Without the flag the deleted words are in the PDF — otherwise the fixture proves nothing.
    let plain = work.path().join("protected-plain.pdf");
    let answer = instance.convert(&docx, &plain, false).await.unwrap();
    assert!(
        matches!(answer, Answer::Converted { accepted: None, .. }),
        "{answer:?}"
    );
    let plain_text = text_of(&plain);
    assert!(
        occurrences(&plain_text, "deleted") > 0,
        "without the flag the deleted words are gone: the fixture has no deletions to protect: {plain_text}"
    );

    // With the flag: the invariant — accepted iff the deleted words are gone.
    let accepted = work.path().join("protected-accepted.pdf");
    let answer = instance.convert(&docx, &accepted, true).await.unwrap();
    let outcome = match answer {
        Answer::Converted { accepted, .. } => accepted.unwrap(),
        other => panic!("not converted: {other:?}"),
    };
    let text = text_of(&accepted);
    let deleted_gone = occurrences(&text, "deleted") == 0;
    assert_eq!(
        outcome == AcceptOutcome::Accepted,
        deleted_gone,
        "the invariant: outcome {outcome:?}, PDF text: {text}"
    );
    assert_eq!(
        outcome,
        AcceptOutcome::Protected,
        "the lock keeps the redlines, so the outcome should be protected: PDF text: {text}"
    );
    assert!(
        !deleted_gone,
        "the outcome was protected but the deleted words are gone: {text}"
    );

    instance.stop().await.unwrap();
}

/// Tracked table rows and columns take their own path in the accept-all handler. Both convert with the
/// flag to `accepted`, and any tracked deletions the document carries are gone from the PDF text — the
/// same invariant the other tracked-changes tests assert. If some table revisions stay in the PDF, that
/// is a LibreOffice limit, not something this PR has to fix.
#[tokio::test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "LibreOfficeKit runs on Linux only: tools/instance-test/run.sh"
)]
async fn tracked_table_rows_and_columns_are_accepted() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipped: {reason}");
        return;
    }
    let (profiles, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut instance = Instance::start(&launcher(profiles.path())).await.unwrap();

    for docx in tracked_table_documents() {
        let name = docx.file_stem().unwrap().to_str().unwrap();

        // The tracked deletions from the document, if any.
        let deleted = deleted_words(&docx);

        // Without the flag: the deleted words are in the PDF (revisions render inline).
        let plain = work.path().join(format!("{name}-plain.pdf"));
        let answer = instance.convert(&docx, &plain, false).await.unwrap();
        assert!(
            matches!(answer, Answer::Converted { accepted: None, .. }),
            "{name}: {answer:?}"
        );
        let plain_text = text_of(&plain);
        for word in &deleted {
            assert!(
                plain_text.contains(word.as_str()),
                "{name}: without the flag the deleted text {word:?} is gone: {plain_text}"
            );
        }

        // With the flag: the deleted words are gone (accepted), and the outcome is `accepted`.
        let accepted = work.path().join(format!("{name}-accepted.pdf"));
        let answer = instance.convert(&docx, &accepted, true).await.unwrap();
        assert!(
            matches!(
                answer,
                Answer::Converted {
                    accepted: Some(AcceptOutcome::Accepted),
                    ..
                }
            ),
            "{name}: {answer:?}"
        );
        let final_text = text_of(&accepted);
        for word in &deleted {
            assert!(
                !final_text.contains(word.as_str()),
                "{name}: with the flag the deleted text {word:?} is still in the PDF: {final_text}"
            );
        }
    }

    instance.stop().await.unwrap();
}
