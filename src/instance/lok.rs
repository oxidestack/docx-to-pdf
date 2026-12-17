//! The LibreOfficeKit binding: a hand-written declaration of the few members used, not a third-party
//! crate (none is tested against LibreOffice 26.x).
//!
//! Checked against `include/LibreOfficeKit/LibreOfficeKit.h` of core `libreoffice-26-8`: the leading members of
//! `LibreOfficeKitClass` (`:52-82`), and of `LibreOfficeKitDocumentClass` the members through `postUnoCommand`
//! (`:190-276`). `getDocumentType` is the last stable member; the members from `getParts` through `postUnoCommand`
//! the header places behind `LOK_USE_UNSTABLE_API || LIBO_INTERNAL_ONLY` — every member is
//! present in the struct `libmergedlo.so` fills, since the library is built with `LIBO_INTERNAL_ONLY`, and `nSize`
//! is checked before any of them is called. Nothing links at build time: `libmergedlo.so` is `dlopen`ed at run
//! time and `libreofficekit_hook_2` is called as `LibreOfficeKitInit.h:329-380` does.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use super::protocol::{AcceptOutcome, Answer};

#[repr(C)]
struct LokOffice {
    class: *const LokOfficeClass,
}

// Every member is declared so the layout matches; not every one is called.
#[allow(dead_code)]
#[repr(C)]
struct LokOfficeClass {
    n_size: usize,
    destroy: unsafe extern "C" fn(*mut LokOffice),
    document_load: unsafe extern "C" fn(*mut LokOffice, *const c_char) -> *mut LokDocument,
    get_error: unsafe extern "C" fn(*mut LokOffice) -> *mut c_char,
    document_load_with_options:
        unsafe extern "C" fn(*mut LokOffice, *const c_char, *const c_char) -> *mut LokDocument,
    free_error: unsafe extern "C" fn(*mut c_char),
}

#[repr(C)]
struct LokDocument {
    class: *const LokDocumentClass,
}

// Every member is declared so the layout matches; not every one is called. The unstable members between
// `getDocumentType` and `get_view` are declared because the class is one flat table of function pointers and the
// members this binding calls sit past them.
#[allow(dead_code)]
#[repr(C)]
struct LokDocumentClass {
    n_size: usize,
    destroy: unsafe extern "C" fn(*mut LokDocument),
    save_as: unsafe extern "C" fn(
        *mut LokDocument,
        *const c_char,
        *const c_char,
        *const c_char,
    ) -> c_int,
    get_document_type: unsafe extern "C" fn(*mut LokDocument) -> c_int,
    get_parts: unsafe extern "C" fn(*mut LokDocument) -> c_int,
    get_part_page_rectangles: unsafe extern "C" fn(*mut LokDocument) -> *mut c_char,
    get_part: unsafe extern "C" fn(*mut LokDocument) -> c_int,
    set_part: unsafe extern "C" fn(*mut LokDocument, c_int),
    get_part_name: unsafe extern "C" fn(*mut LokDocument, c_int) -> *mut c_char,
    set_part_mode: unsafe extern "C" fn(*mut LokDocument, c_int),
    paint_tile:
        unsafe extern "C" fn(*mut LokDocument, *mut u8, c_int, c_int, c_int, c_int, c_int, c_int),
    get_tile_mode: unsafe extern "C" fn(*mut LokDocument) -> c_int,
    get_document_size: unsafe extern "C" fn(*mut LokDocument, *mut i64, *mut i64),
    initialize_for_rendering: unsafe extern "C" fn(*mut LokDocument, *const c_char),
    register_callback: unsafe extern "C" fn(*mut LokDocument, Option<ViewCallback>, *mut c_void),
    post_key_event: unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int),
    post_mouse_event:
        unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int, c_int, c_int, c_int),
    post_uno_command: unsafe extern "C" fn(*mut LokDocument, *const c_char, *const c_char, bool),
    set_text_selection: unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int),
    get_text_selection:
        unsafe extern "C" fn(*mut LokDocument, *const c_char, *mut *mut c_char) -> *mut c_char,
    paste: unsafe extern "C" fn(*mut LokDocument, *const c_char, *const c_char, usize) -> bool,
    set_graphic_selection: unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int),
    reset_selection: unsafe extern "C" fn(*mut LokDocument),
    get_command_values: unsafe extern "C" fn(*mut LokDocument, *const c_char) -> *mut c_char,
    set_client_zoom: unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int, c_int),
    set_client_visible_area: unsafe extern "C" fn(*mut LokDocument, c_int, c_int, c_int, c_int),
    create_view: unsafe extern "C" fn(*mut LokDocument) -> c_int,
    destroy_view: unsafe extern "C" fn(*mut LokDocument, c_int),
    set_view: unsafe extern "C" fn(*mut LokDocument, c_int),
    get_view: unsafe extern "C" fn(*mut LokDocument) -> c_int,
}

type Hook2 = unsafe extern "C" fn(*const c_char, *const c_char) -> *mut LokOffice;

/// LOK's view callback: registered only because a dispatch with a notification waits for a listener, and
/// nothing here reads the events.
type ViewCallback = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);

/// `saveAs`'s format: `pdf` maps to `writer_pdf_Export` for a text document (`init.cxx:307`).
const FORMAT: &str = "pdf";
/// `saveAs`'s options. `{}` keeps `FilterData` empty, which is upstream's store descriptor exactly
/// (`UnoService.kt:79-83`), so the export takes its options from the profile's configuration
/// (`child::registry_modifications`). Any `FilterData` would replace all of them by the filter's own defaults
/// (no tagged PDF, comments as annotations).
const FILTER_OPTIONS: &str = "{}";

/// LibreOfficeKit, initialised once in this process (it cannot be initialised twice, `init.cxx:8449-8468`).
pub struct Office {
    office: *mut LokOffice,
}

fn cstring(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| format!("a NUL byte in {s:?}"))
}

/// A `file:` URL for an absolute path, every byte outside the unreserved set and `/` percent-encoded.
pub fn file_url(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut url = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            url.push(b as char);
        } else {
            let _ = write!(url, "%{b:02X}");
        }
    }
    url
}

impl Office {
    /// `dlopen`s `<program_dir>/libmergedlo.so` and initialises LOK with the profile at `profile_dir`.
    pub fn init(program_dir: &str, profile_dir: &Path) -> Result<Self, String> {
        let lib = cstring(&format!("{program_dir}/libmergedlo.so"))?;
        let program_dir = cstring(program_dir)?;
        let profile_url = cstring(&file_url(profile_dir))?;
        // SAFETY: dlopen/dlsym are called with NUL-terminated strings; the symbol is LOK's documented entry
        // point with the `Hook2` signature (`LibreOfficeKitInit.h`); the class size is checked before any
        // member past `n_size` is used.
        unsafe {
            let handle = libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL);
            if handle.is_null() {
                return Err(format!("dlopen: {}", dl_error()));
            }
            let sym = libc::dlsym(handle, c"libreofficekit_hook_2".as_ptr());
            if sym.is_null() {
                return Err(format!("no entry point: {}", dl_error()));
            }
            let hook: Hook2 = std::mem::transmute::<*mut libc::c_void, Hook2>(sym);
            let office = hook(program_dir.as_ptr(), profile_url.as_ptr());
            if office.is_null() {
                return Err("the entry point returned null".into());
            }
            let size = (*(*office).class).n_size;
            let need = std::mem::size_of::<LokOfficeClass>();
            if size < need {
                return Err(format!("the function table is too small: {size} < {need}"));
            }
            Ok(Self { office })
        }
    }

    /// Loads `input`, stores it as a PDF at `output`, and accepts all tracked changes first when
    /// `accept_tracked_changes` asks for it, then destroys the document. The reported `load` time covers
    /// `documentLoad` and, when the request asked for it, the accept step, so `load + export` is the whole
    /// conversion; the accept step does not fall in the gap between the two.
    pub fn convert(&mut self, input: &Path, output: &Path, accept_tracked_changes: bool) -> Answer {
        let (input_url, output_url) = match (cstring(&file_url(input)), cstring(&file_url(output)))
        {
            (Ok(i), Ok(o)) => (i, o),
            (Err(e), _) | (_, Err(e)) => return Answer::BadRequest(e),
        };
        // SAFETY: `self.office` came from a successful init and its class was size-checked; the document
        // pointer is checked for null and destroyed exactly once; every string is NUL-terminated and lives
        // across the call.
        unsafe {
            let class = &*(*self.office).class;
            let started = Instant::now();
            let doc =
                (class.document_load_with_options)(self.office, input_url.as_ptr(), c"".as_ptr());
            if doc.is_null() {
                return Answer::NotLoaded(self.error());
            }
            // `save_as` and `destroy` sit in every version of the table, so they are called through the raw
            // pointer; a reference to the whole class is formed only once its size is checked.
            let doc_class = (*doc).class;
            let accepted = accept_tracked_changes
                .then(|| Self::accept_all_tracked_changes(self, doc_class, doc));
            let load = started.elapsed();
            let started = Instant::now();
            let format = cstring(FORMAT).expect("a constant");
            let options = cstring(FILTER_OPTIONS).expect("a constant");
            let stored =
                ((*doc_class).save_as)(doc, output_url.as_ptr(), format.as_ptr(), options.as_ptr());
            let export = started.elapsed();
            let answer = if stored == 0 {
                Answer::ExportFailed(self.error())
            } else {
                Answer::Converted {
                    load,
                    export,
                    accepted,
                }
            };
            ((*doc_class).destroy)(doc);
            answer
        }
    }

    /// Posts `.uno:AcceptAllTrackedChanges` on `doc` (Writer's `FN_REDLINE_ACCEPT_ALL`) and reports what
    /// accepting ended in. The command takes no arguments, and `postUnoCommand` returns void: its handler
    /// clears LOK's last error text on entry and sets it again — "Failed to dispatch `<command>`"
    /// (`init.cxx`) — only when the dispatch found no one to run the command, so the empty text is the
    /// success and any other text names the failure ([`AcceptOutcome::Failed`]). On a document without
    /// tracked changes the command dispatches and changes nothing, so there is no need to look for
    /// revisions first.
    ///
    /// After the command runs, `getCommandValues(".uno:AcceptTrackedChanges")` is asked for the redlines that
    /// remain: a document whose revisions a password locks (Word's Restrict Editing) keeps them — the
    /// backend refuses to touch revisions a password locks — and the JSON it returns still lists them. The
    /// response is `{"redlines": [ … ]}` (one entry per remaining revision); a non-empty list is
    /// [`AcceptOutcome::Protected`], an empty one [`AcceptOutcome::Accepted`]. If the call gives no text or
    /// text that is not the JSON we expect, the outcome is [`AcceptOutcome::Failed`]: the command ran, but
    /// we could not verify it, and counting an unverifiable acceptance as `accepted` would hide a LOK shape
    /// change behind a success.
    ///
    /// Two things a bare load leaves undone, and both are needed for the command to run at all, let alone
    /// before the export:
    ///
    /// - The dispatch goes through the desktop's active frame (`comphelper::dispatchCommand`), which a bare
    ///   load leaves unset. `setView` sets the frame, but only for a view that is not the current one
    ///   (`SfxLokHelper::setView`: "Make `comphelper::dispatchCommand()` find the correct frame"), so a second
    ///   view is created first to make the loaded one not current. The second view is destroyed right after:
    ///   it holds a layout of its own, which a big document should not pay for.
    /// - The command is an `Asynchron` slot, and LOK's own dispatch argument is `SynchronMode=false`; a plain
    ///   post leaves the acceptance pending on a scheduler nothing pumps headless, so the export races it.
    ///   With a view callback registered and the notification flag on, the dispatch carries a result
    ///   listener, and a dispatch with a listener runs synchronously (`unoctitm.cxx`: "Overwrite possible
    ///   detected synchron argument, if real listener exists") — the standard LOK route for commands whose
    ///   result must be in hand before the next call. `getError` is read right after the dispatch, before
    ///   anything else runs: `registerCallback`, `getCommandValues`, `destroyView`, `setView` and `getView`
    ///   all clear the last-error text on entry the same way `postUnoCommand` does (`init.cxx`), so a
    ///   refused dispatch would be unreadable once one of those ran first. The callback is unregistered
    ///   right after, so it is not live through the export; nothing here reads the events.
    fn accept_all_tracked_changes(
        &self,
        doc_class: *const LokDocumentClass,
        doc: *mut LokDocument,
    ) -> AcceptOutcome {
        // SAFETY: `n_size` is the table's first member, present in every version; it is read through the raw
        // pointer, and the reference to the whole class is formed only once the table is known to hold it.
        let doc_class = unsafe {
            if (*doc_class).n_size < std::mem::size_of::<LokDocumentClass>() {
                eprintln!("instance: the backend is too old to accept tracked changes");
                return AcceptOutcome::Failed;
            }
            &*doc_class
        };
        // SAFETY: as `convert`; the view ids come from the document itself, `setView`, `destroyView` and
        // `registerCallback` ask for a document that exists until `convert` destroys it, and the callback
        // touches none of its arguments. `getCommandValues` returns a string LOK allocated, freed with the
        // office's `freeError` (the header names it the generic deallocator for LOK-returned memory).
        unsafe {
            let view = (doc_class.get_view)(doc);
            let extra = (doc_class.create_view)(doc);
            (doc_class.set_view)(doc, view);
            (doc_class.register_callback)(doc, Some(ignore_view_events), std::ptr::null_mut());
            (doc_class.post_uno_command)(
                doc,
                c".uno:AcceptAllTrackedChanges".as_ptr(),
                std::ptr::null(),
                true,
            );
            let error = self.last_error().filter(|text| !text.is_empty());
            (doc_class.register_callback)(doc, None, std::ptr::null_mut());
            let outcome = match error {
                Some(text) => {
                    eprintln!("instance: the tracked changes were not accepted: {text}");
                    AcceptOutcome::Failed
                }
                None => self.remaining_redlines(doc_class, doc),
            };
            if extra != -1 {
                (doc_class.destroy_view)(doc, extra);
            }
            outcome
        }
    }

    /// The redlines `getCommandValues(".uno:AcceptTrackedChanges")` still lists after the acceptance:
    /// [`AcceptOutcome::Protected`] when any remain, [`AcceptOutcome::Accepted`] when none do. A null answer
    /// or text that is not the expected JSON is logged and taken as [`AcceptOutcome::Failed`]: the command
    /// ran, but we could not verify the acceptance, and counting an unverifiable answer as `accepted` would
    /// hide a LOK shape change behind a success.
    fn remaining_redlines(
        &self,
        doc_class: &LokDocumentClass,
        doc: *mut LokDocument,
    ) -> AcceptOutcome {
        let values = self.command_values(doc_class, doc, ".uno:AcceptTrackedChanges");
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&values) else {
            eprintln!(
                "instance: AcceptTrackedChanges did not answer JSON ({} bytes); counting the acceptance as \
                 failed",
                values.len()
            );
            return AcceptOutcome::Failed;
        };
        match json.get("redlines").and_then(|r| r.as_array()) {
            Some(redlines) if !redlines.is_empty() => AcceptOutcome::Protected,
            Some(_) => AcceptOutcome::Accepted,
            None => {
                eprintln!(
                    "instance: AcceptTrackedChanges answered {} bytes, expected a redlines array; counting \
                     the acceptance as failed",
                    values.len()
                );
                AcceptOutcome::Failed
            }
        }
    }

    /// `getCommandValues(pCommand)`: the string LOK returns, freed with the office's `freeError`, or empty
    /// when the call gave none.
    fn command_values(
        &self,
        doc_class: &LokDocumentClass,
        doc: *mut LokDocument,
        command: &str,
    ) -> String {
        let Ok(command) = cstring(command) else {
            return String::new();
        };
        // SAFETY: as `accept_all_tracked_changes`; the returned string is LOK's and is freed with `freeError`.
        unsafe {
            let text = (doc_class.get_command_values)(doc, command.as_ptr());
            if text.is_null() {
                return String::new();
            }
            let s = CStr::from_ptr(text).to_string_lossy().into_owned();
            let class = &*(*self.office).class;
            (class.free_error)(text);
            s
        }
    }

    /// LOK's last error text: `None` when `getError` gave no text, an empty text included.
    fn last_error(&self) -> Option<String> {
        // SAFETY: as in `convert`; the returned string is LOK's and is freed with LOK's `freeError`.
        unsafe {
            let class = &*(*self.office).class;
            let text = (class.get_error)(self.office);
            if text.is_null() {
                return None;
            }
            let s = CStr::from_ptr(text).to_string_lossy().into_owned();
            (class.free_error)(text);
            Some(s)
        }
    }

    /// LOK's last error text.
    fn error(&self) -> String {
        match self.last_error() {
            None => "(no error text)".into(),
            Some(s) if s.is_empty() => "(empty error text)".into(),
            Some(s) => s,
        }
    }
}

fn dl_error() -> String {
    // SAFETY: dlerror returns null or a NUL-terminated string owned by the C library.
    unsafe {
        let e = libc::dlerror();
        if e.is_null() {
            "(no dlerror)".into()
        } else {
            CStr::from_ptr(e).to_string_lossy().into_owned()
        }
    }
}

/// LOK's view callback: registered only because a dispatch with a notification waits for a listener, and
/// nothing here reads the events. SAFETY: touches none of its arguments.
unsafe extern "C" fn ignore_view_events(_type: c_int, _payload: *const c_char, _data: *mut c_void) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_path_is_a_plain_url() {
        assert_eq!(
            file_url(Path::new("/tmp/c-1/input.docx")),
            "file:///tmp/c-1/input.docx"
        );
    }

    #[test]
    fn reserved_bytes_are_percent_encoded() {
        assert_eq!(
            file_url(Path::new("/tmp/a b#c%d?é")),
            "file:///tmp/a%20b%23c%25d%3F%C3%A9"
        );
    }
}
