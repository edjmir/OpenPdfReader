//! Desktop environment abstraction (HAL) for OS side effects.
//!
//! All native dialogs, clipboard writes, external launches, and print jobs go
//! through [`Desktop`]. Production wires [`SystemDesktop`]; tests inject
//! [`ScriptedDesktop`] so end-to-end UI flows run deterministically without
//! popping OS dialogs.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use crate::error::AppError;
use crate::print::{PrintOutcome, PrintRequest};

/// Local future for asynchronous desktop operations on the UI thread.
pub type DesktopFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// Kind of native file dialog to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    OpenFile,
    OpenFiles,
    SaveFile,
}

/// File-type filter shown in a file picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    pub name: String,
    pub extensions: &'static [&'static str],
}

/// Parameters describing a file-picker or save-dialog request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePick {
    pub kind: PickKind,
    pub title: String,
    pub filters: Vec<FileFilter>,
    pub directory: Option<PathBuf>,
    pub file_name: Option<String>,
}

impl FilePick {
    pub fn open_file(title: impl Into<String>) -> Self {
        Self::new(PickKind::OpenFile, title)
    }

    pub fn open_files(title: impl Into<String>) -> Self {
        Self::new(PickKind::OpenFiles, title)
    }

    pub fn save_file(title: impl Into<String>) -> Self {
        Self::new(PickKind::SaveFile, title)
    }

    fn new(kind: PickKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            filters: Vec::new(),
            directory: None,
            file_name: None,
        }
    }

    pub fn with_filter(
        mut self,
        name: impl Into<String>,
        extensions: &'static [&'static str],
    ) -> Self {
        self.filters.push(FileFilter {
            name: name.into(),
            extensions,
        });
        self
    }

    pub fn with_directory(mut self, directory: Option<&Path>) -> Self {
        self.directory = directory.map(Path::to_path_buf);
        self
    }

    pub fn with_file_name(mut self, file_name: impl Into<String>) -> Self {
        self.file_name = Some(file_name.into());
        self
    }
}

/// Target handed to the desktop's default external handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalTarget {
    /// A URI that has already passed [`crate::links::openable_uri`].
    Uri(String),
    /// A local folder known to the application.
    Folder(PathBuf),
}

/// Abstraction over OS side effects triggered from the UI bindings.
pub trait Desktop {
    /// Shows a native file open or save dialog.
    /// Returns an empty `Vec` when the user cancels.
    fn pick(&self, request: FilePick) -> DesktopFuture<Vec<PathBuf>>;

    /// Opens a validated URI or a local folder with the desktop handler.
    fn open_external(&self, target: ExternalTarget) -> std::io::Result<()>;

    /// Runs the system print dialog and submits the job.
    fn print(
        &self,
        request: PrintRequest,
        preparing: Box<dyn Fn(bool)>,
    ) -> DesktopFuture<Result<PrintOutcome, AppError>>;

    /// Copies plain text to the system clipboard.
    fn clipboard_set(&self, text: String) -> Result<(), String>;
}

/// Production [`Desktop`] backed by `rfd`, `links`, `print`, and `arboard`.
pub struct SystemDesktop;

impl Desktop for SystemDesktop {
    fn pick(&self, request: FilePick) -> DesktopFuture<Vec<PathBuf>> {
        Box::pin(async move {
            let mut dialog = rfd::AsyncFileDialog::new().set_title(request.title);
            for filter in request.filters {
                dialog = dialog.add_filter(filter.name, filter.extensions);
            }
            if let Some(directory) = request.directory {
                dialog = dialog.set_directory(directory);
            }
            if let Some(file_name) = request.file_name {
                dialog = dialog.set_file_name(file_name);
            }
            match request.kind {
                PickKind::OpenFile => dialog
                    .pick_file()
                    .await
                    .map(|handle| vec![handle.path().to_path_buf()])
                    .unwrap_or_default(),
                PickKind::OpenFiles => dialog
                    .pick_files()
                    .await
                    .map(|handles| {
                        handles
                            .into_iter()
                            .map(|handle| handle.path().to_path_buf())
                            .collect()
                    })
                    .unwrap_or_default(),
                PickKind::SaveFile => dialog
                    .save_file()
                    .await
                    .map(|handle| vec![handle.path().to_path_buf()])
                    .unwrap_or_default(),
            }
        })
    }

    fn open_external(&self, target: ExternalTarget) -> std::io::Result<()> {
        match target {
            ExternalTarget::Uri(uri) => crate::links::open_uri(&uri),
            ExternalTarget::Folder(folder) => crate::links::open_folder(&folder),
        }
    }

    fn print(
        &self,
        request: PrintRequest,
        preparing: Box<dyn Fn(bool)>,
    ) -> DesktopFuture<Result<PrintOutcome, AppError>> {
        Box::pin(crate::print::print(request, preparing))
    }

    fn clipboard_set(&self, text: String) -> Result<(), String> {
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text))
            .map_err(|error| error.to_string())
    }
}

/// Recorded invocation observed by [`ScriptedDesktop`].
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopCall {
    Pick(FilePick),
    OpenExternal(ExternalTarget),
    Print {
        title: String,
        page_order: Vec<usize>,
        current_position: usize,
        selected_positions: Vec<usize>,
    },
    ClipboardSet(String),
}

/// Deterministic test [`Desktop`] with FIFO response queues and call recording.
#[cfg(test)]
#[derive(Default)]
pub struct ScriptedDesktop {
    picks: std::cell::RefCell<std::collections::VecDeque<Vec<PathBuf>>>,
    opens: std::cell::RefCell<std::collections::VecDeque<std::io::Result<()>>>,
    prints: std::cell::RefCell<std::collections::VecDeque<Result<PrintOutcome, AppError>>>,
    clipboards: std::cell::RefCell<std::collections::VecDeque<Result<(), String>>>,
    calls: std::cell::RefCell<Vec<DesktopCall>>,
}

#[cfg(test)]
#[allow(dead_code)]
impl ScriptedDesktop {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_pick(&self, paths: Vec<PathBuf>) {
        self.picks.borrow_mut().push_back(paths);
    }

    pub fn push_pick_file(&self, path: impl Into<PathBuf>) {
        self.push_pick(vec![path.into()]);
    }

    pub fn push_cancel(&self) {
        self.push_pick(Vec::new());
    }

    pub fn push_open_external(&self, result: std::io::Result<()>) {
        self.opens.borrow_mut().push_back(result);
    }

    pub fn push_print(&self, result: Result<PrintOutcome, AppError>) {
        self.prints.borrow_mut().push_back(result);
    }

    pub fn push_clipboard(&self, result: Result<(), String>) {
        self.clipboards.borrow_mut().push_back(result);
    }

    pub fn calls(&self) -> Vec<DesktopCall> {
        self.calls.borrow().clone()
    }

    pub fn take_calls(&self) -> Vec<DesktopCall> {
        std::mem::take(&mut *self.calls.borrow_mut())
    }
}

#[cfg(test)]
impl Desktop for ScriptedDesktop {
    fn pick(&self, request: FilePick) -> DesktopFuture<Vec<PathBuf>> {
        self.calls.borrow_mut().push(DesktopCall::Pick(request));
        let answer = self.picks.borrow_mut().pop_front().unwrap_or_default();
        Box::pin(std::future::ready(answer))
    }

    fn open_external(&self, target: ExternalTarget) -> std::io::Result<()> {
        self.calls
            .borrow_mut()
            .push(DesktopCall::OpenExternal(target));
        self.opens.borrow_mut().pop_front().unwrap_or(Ok(()))
    }

    fn print(
        &self,
        request: PrintRequest,
        preparing: Box<dyn Fn(bool)>,
    ) -> DesktopFuture<Result<PrintOutcome, AppError>> {
        self.calls.borrow_mut().push(DesktopCall::Print {
            title: request.title,
            page_order: request.page_order,
            current_position: request.current_position,
            selected_positions: request.selected_positions,
        });
        let outcome = self
            .prints
            .borrow_mut()
            .pop_front()
            .unwrap_or(Ok(PrintOutcome::Cancelled));
        if matches!(outcome, Ok(PrintOutcome::Sent(_))) {
            preparing(true);
            preparing(false);
        }
        Box::pin(std::future::ready(outcome))
    }

    fn clipboard_set(&self, text: String) -> Result<(), String> {
        self.calls.borrow_mut().push(DesktopCall::ClipboardSet(text));
        self.clipboards.borrow_mut().pop_front().unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    fn block_on<T>(mut future: DesktopFuture<T>) -> T {
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("scripted future should resolve immediately"),
        }
    }

    #[test]
    fn scripted_pick_returns_queued_paths_then_cancels() {
        let desktop = ScriptedDesktop::new();
        desktop.push_pick_file("/tmp/a.pdf");
        desktop.push_pick(vec![PathBuf::from("/tmp/b.pdf"), PathBuf::from("/tmp/c.pdf")]);

        let first_req = FilePick::open_file("Open").with_filter("PDF", &["pdf"]);
        let second_req = FilePick::open_files("Merge").with_directory(Some(Path::new("/tmp")));
        let third_req = FilePick::save_file("Save").with_file_name("out.pdf");

        assert_eq!(block_on(desktop.pick(first_req.clone())), vec![PathBuf::from("/tmp/a.pdf")]);
        assert_eq!(
            block_on(desktop.pick(second_req.clone())),
            vec![PathBuf::from("/tmp/b.pdf"), PathBuf::from("/tmp/c.pdf")]
        );
        assert!(block_on(desktop.pick(third_req.clone())).is_empty());

        assert_eq!(
            desktop.take_calls(),
            vec![
                DesktopCall::Pick(first_req),
                DesktopCall::Pick(second_req),
                DesktopCall::Pick(third_req),
            ]
        );
        assert!(desktop.calls().is_empty());
    }

    #[test]
    fn scripted_open_external_and_clipboard_record_and_propagate_errors() {
        let desktop = ScriptedDesktop::new();
        desktop.push_open_external(Err(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")));
        desktop.push_clipboard(Err("unavailable".to_owned()));

        assert!(desktop.open_external(ExternalTarget::Uri("https://example.org".to_owned())).is_err());
        assert!(desktop.open_external(ExternalTarget::Folder(PathBuf::from("/tmp"))).is_ok());
        assert_eq!(desktop.clipboard_set("hello".to_owned()), Err("unavailable".to_owned()));
        assert_eq!(desktop.clipboard_set("world".to_owned()), Ok(()));

        assert_eq!(
            desktop.calls(),
            vec![
                DesktopCall::OpenExternal(ExternalTarget::Uri("https://example.org".to_owned())),
                DesktopCall::OpenExternal(ExternalTarget::Folder(PathBuf::from("/tmp"))),
                DesktopCall::ClipboardSet("hello".to_owned()),
                DesktopCall::ClipboardSet("world".to_owned()),
            ]
        );
    }

    #[test]
    fn scripted_print_toggles_preparing_when_sent() {
        let desktop = ScriptedDesktop::new();
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/three-pages.pdf");
        let mut state = crate::app::AppState::default();
        state.set_document(crate::app::Document::open(&corpus).unwrap());
        let request = PrintRequest {
            output: crate::outputs::Output::of(&state).unwrap(),
            page_order: vec![0, 1, 2],
            current_position: 1,
            selected_positions: vec![0, 2],
            title: "Print test".to_owned(),
        };

        desktop.push_print(Ok(PrintOutcome::Sent(crate::print::Printed::Document)));
        let events = Rc::new(RefCell::new(Vec::new()));
        let events_cb = events.clone();
        let outcome = block_on(desktop.print(
            request,
            Box::new(move |writing| events_cb.borrow_mut().push(writing)),
        ));

        assert!(matches!(outcome, Ok(PrintOutcome::Sent(crate::print::Printed::Document))));
        assert_eq!(*events.borrow(), vec![true, false]);
        assert_eq!(
            desktop.calls(),
            vec![DesktopCall::Print {
                title: "Print test".to_owned(),
                page_order: vec![0, 1, 2],
                current_position: 1,
                selected_positions: vec![0, 2],
            }]
        );
    }
}
