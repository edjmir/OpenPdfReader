//! Page rendering off the UI thread.
//!
//! Rasterizing a page can take seconds (slides full of large photos are the
//! usual culprit, and it does not depend on the zoom), and doing it on the UI
//! thread froze the window for that long — long enough for the desktop to
//! offer to kill the app. This module owns one worker thread that renders on
//! request and hands the pixels back.
//!
//! Poppler objects are thread-affine, so the worker never touches the UI
//! thread's document: it **opens its own** from the same path and uses it
//! only here. Two independent Poppler documents on two threads are fine;
//! one document shared between threads is not.
//!
//! Requests name a slot and a page, and the caller is woken through a plain
//! `Fn`. Pages are drawn straight into the pixel buffer the interface shows
//! ([`Picture`]), so that a large one is never in memory twice.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use pdf_core::{FormValue, PageRect, PdfAnnotation, PdfDocument, Rotation};
use pdf_render::PopplerDocument;

/// The pixels of a rendered page.
pub type Picture = slint::SharedPixelBuffer<slint::Rgba8Pixel>;

/// A picture that is being drawn.
struct Canvas(Picture);

impl AsMut<[u8]> for Canvas {
    fn as_mut(&mut self) -> &mut [u8] {
        self.0.make_mut_bytes()
    }
}

/// Which view a render is for. Declared in priority order: a link preview
/// (someone is waiting on it, with the pointer held still) beats the page
/// being read, which beats the organizer grid, which beats sidebar
/// thumbnails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RenderTarget {
    Preview,
    Canvas,
    Grid,
    Thumbnail,
}

/// One page to rasterize.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderRequest {
    pub target: RenderTarget,
    /// The caller's layout generation for `target`; echoed back so results
    /// of a superseded layout can be told apart and dropped.
    pub generation: u64,
    /// The slot (display position) the pixels are for.
    pub slot: usize,
    /// The page to render, in the document's original order.
    pub page: usize,
    pub scale: f64,
    pub rotation: Rotation,
    /// Render only this part of the page (as displayed under `rotation`;
    /// points, top-left origin) instead of all of it.
    pub region: Option<PageRect>,
}

/// A finished request: the pixels, or why there are none.
pub struct RenderOutcome {
    pub request: RenderRequest,
    pub result: Result<Picture, pdf_core::PdfError>,
}

enum Job {
    /// Replace the worker's document.
    Open {
        path: PathBuf,
        password: Option<String>,
    },
    /// Mirror a display-only form value into the worker's document, so the
    /// pages it renders show what the user typed.
    SetFormField { name: String, value: FormValue },
    /// Mirror a display-only hide/show of an annotation (the preview of a
    /// pending deletion) into the worker's document.
    SetAnnotationHidden {
        annotation: PdfAnnotation,
        hidden: bool,
    },
    Render(RenderRequest),
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    /// Set when the owner is dropped: the worker exits.
    closed: bool,
}

impl Queue {
    /// Takes the next job: document jobs first and in order (a render must
    /// never overtake the `Open` or the form value it depends on), then the
    /// oldest render of the most important target.
    fn take_next(&mut self) -> Option<Job> {
        let position = self
            .jobs
            .iter()
            .position(|job| !matches!(job, Job::Render(_)))
            .or_else(|| {
                self.jobs
                    .iter()
                    .enumerate()
                    .filter_map(|(position, job)| match job {
                        Job::Render(request) => Some((request.target, position)),
                        _ => None,
                    })
                    .min()
                    .map(|(_, position)| position)
            })?;
        self.jobs.remove(position)
    }

    /// Drops the queued renders of `target` that `keep` rejects.
    fn retain(&mut self, target: RenderTarget, keep: impl Fn(&RenderRequest) -> bool) {
        self.jobs.retain(|job| match job {
            Job::Render(request) => request.target != target || keep(request),
            _ => true,
        });
    }
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    /// A panicking worker poisons the lock; the queue itself stays valid
    /// (every mutation is a single push/remove), so keep going.
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Handle to the render thread. Dropping it stops the thread once the page
/// it is on is done.
pub struct RenderWorker {
    shared: Arc<Shared>,
    outcomes: mpsc::Receiver<RenderOutcome>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl RenderWorker {
    /// Starts the worker. `notify` is called **on the worker thread** each
    /// time an outcome is ready to be collected with [`Self::try_recv`]; it
    /// should do nothing but wake the UI thread.
    pub fn spawn(notify: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
        });
        let (sender, outcomes) = mpsc::channel();
        let thread_shared = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("page-render".to_owned())
            .spawn(move || run(&thread_shared, &sender, &notify));
        // Without it nothing will ever be rendered; say so rather than fail
        // later in silence. Pages stay as placeholders.
        let thread = spawned
            .inspect_err(|error| eprintln!("could not start the page render thread: {error}"))
            .ok();
        Self { shared, outcomes, thread }
    }

    /// Points the worker at a new document. Renders still queued belong to
    /// the previous one and are dropped.
    pub fn open(&self, path: &Path, password: Option<&str>) {
        let mut queue = self.shared.lock();
        queue.jobs.retain(|job| !matches!(job, Job::Render(_)));
        queue.jobs.push_back(Job::Open {
            path: path.to_path_buf(),
            password: password.map(str::to_owned),
        });
        self.shared.wake.notify_one();
    }

    /// Mirrors a display-only form value into the worker's document.
    pub fn set_form_field(&self, name: &str, value: &FormValue) {
        self.shared.lock().jobs.push_back(Job::SetFormField {
            name: name.to_owned(),
            value: value.clone(),
        });
        self.shared.wake.notify_one();
    }

    /// Mirrors a display-only hide/show of an annotation into the worker's
    /// document.
    pub fn set_annotation_hidden(&self, annotation: &PdfAnnotation, hidden: bool) {
        self.shared.lock().jobs.push_back(Job::SetAnnotationHidden {
            annotation: annotation.clone(),
            hidden,
        });
        self.shared.wake.notify_one();
    }

    /// Queues a render.
    pub fn request(&self, request: RenderRequest) {
        self.shared.lock().jobs.push_back(Job::Render(request));
        self.shared.wake.notify_one();
    }

    /// Drops the queued renders of `target` that `keep` rejects — the pages
    /// scrolled away before their turn came. The one already being
    /// rendered cannot be recalled; its outcome still arrives.
    pub fn retain(&self, target: RenderTarget, keep: impl Fn(&RenderRequest) -> bool) {
        self.shared.lock().retain(target, keep);
    }

    /// The next finished render, if any (never blocks).
    pub fn try_recv(&self) -> Option<RenderOutcome> {
        self.outcomes.try_recv().ok()
    }
}

impl Drop for RenderWorker {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_one();
        // The page it is drawing is waited for: at the end of the program,
        // Poppler goes away and a thread still using it would crash.
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                eprintln!("the page render thread stopped halfway");
            }
        }
    }
}

/// The worker loop: sleep until there is a job, do it, repeat.
fn run(shared: &Shared, outcomes: &mpsc::Sender<RenderOutcome>, notify: &dyn Fn()) {
    let mut document: Option<PopplerDocument> = None;
    // Why the document is missing, reported with each render that needs it.
    let mut open_error = "no document is open".to_owned();

    loop {
        let job = {
            let mut queue = shared.lock();
            loop {
                if queue.closed {
                    return;
                }
                if let Some(job) = queue.take_next() {
                    break job;
                }
                queue = shared
                    .wake
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };

        match job {
            Job::Open { path, password } => {
                let opened = match password.as_deref() {
                    Some(password) => PopplerDocument::open_with_password(&path, password),
                    None => PopplerDocument::open(&path),
                };
                match opened {
                    Ok(opened) => document = Some(opened),
                    Err(error) => {
                        document = None;
                        open_error = error.to_string();
                    }
                }
            }
            Job::SetFormField { name, value } => {
                if let Some(document) = &document {
                    document.set_form_field(&name, &value);
                }
            }
            Job::SetAnnotationHidden { annotation, hidden } => {
                if let Some(document) = &document {
                    document.set_annotation_hidden(&annotation, hidden);
                }
            }
            Job::Render(request) => {
                let result = match &document {
                    Some(document) => document
                        .render_into(
                            request.page,
                            request.region,
                            request.scale,
                            request.rotation,
                            |width, height| Some(Canvas(Picture::new(width, height))),
                        )
                        .map(|canvas| canvas.0),
                    None => Err(pdf_core::PdfError::Open(open_error.clone())),
                };
                if outcomes.send(RenderOutcome { request, result }).is_err() {
                    return; // the owner is gone
                }
                notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    fn corpus(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus")
            .join(name)
    }

    fn request(target: RenderTarget, slot: usize) -> RenderRequest {
        RenderRequest {
            target,
            generation: 7,
            slot,
            page: slot,
            scale: 1.0,
            rotation: Rotation::R0,
            region: None,
        }
    }

    /// A worker whose notifications land on a channel the test can wait on.
    fn worker() -> (RenderWorker, mpsc::Receiver<()>) {
        let (sender, ready) = mpsc::channel();
        let worker = RenderWorker::spawn(move || {
            let _ = sender.send(());
        });
        (worker, ready)
    }

    fn next_outcome(worker: &RenderWorker, ready: &mpsc::Receiver<()>) -> RenderOutcome {
        ready
            .recv_timeout(Duration::from_secs(30))
            .expect("the worker notifies when a render is done");
        worker.try_recv().expect("a notification means an outcome is waiting")
    }

    #[test]
    fn renders_a_page_of_the_opened_document_and_echoes_the_request() {
        let (worker, ready) = worker();
        worker.open(&corpus("three-pages.pdf"), None);
        let asked = RenderRequest {
            scale: 2.0,
            rotation: Rotation::R90,
            ..request(RenderTarget::Canvas, 1)
        };
        worker.request(asked.clone());

        let outcome = next_outcome(&worker, &ready);
        assert_eq!(outcome.request, asked);
        let page = outcome.result.unwrap();
        // Same pixels the UI thread's own document would produce.
        let expected = PopplerDocument::open(&corpus("three-pages.pdf"))
            .unwrap()
            .render_page(1, 2.0, Rotation::R90)
            .unwrap();
        assert_eq!((page.width(), page.height()), (expected.width, expected.height));
        assert_eq!(page.as_bytes(), expected.pixels);
    }

    #[test]
    fn a_region_request_renders_just_that_part() {
        let (worker, ready) = worker();
        worker.open(&corpus("links.pdf"), None);
        // Page 3 of links.pdf has a black 40x20 box at top-left (20, 70).
        let region = PageRect { x: 20.0, y: 70.0, width: 40.0, height: 20.0 };
        worker.request(RenderRequest {
            region: Some(region),
            page: 2,
            scale: 2.0,
            ..request(RenderTarget::Preview, 0)
        });
        let outcome = next_outcome(&worker, &ready);
        assert_eq!(outcome.request.target, RenderTarget::Preview);
        let page = outcome.result.unwrap();
        assert_eq!((page.width(), page.height()), (80, 40));
        assert!(page.as_bytes().chunks_exact(4).all(|pixel| pixel[..3] == [0, 0, 0]));
    }

    #[test]
    fn a_render_without_a_document_or_past_the_end_reports_an_error() {
        let (worker, ready) = worker();
        worker.request(request(RenderTarget::Canvas, 0));
        assert!(next_outcome(&worker, &ready).result.is_err());

        worker.open(&corpus("three-pages.pdf"), None);
        worker.request(request(RenderTarget::Canvas, 99));
        assert!(next_outcome(&worker, &ready).result.is_err());

        // The worker survives both and keeps serving.
        worker.request(request(RenderTarget::Canvas, 0));
        assert!(next_outcome(&worker, &ready).result.is_ok());
    }

    /// The reference images (`tests/support/golden.rs`) are drawn with
    /// `render_into` at 96 / 72. That must be what the window shows at 100 %.
    #[test]
    fn the_window_shows_what_the_reference_images_check() {
        let scale = crate::app::raster_scale((612.0, 792.0), crate::app::scale_of_percent(100.0), 1.0);
        assert_eq!(scale, 96.0 / 72.0);
        for (file, page, rotation) in [
            ("golden/fonts.pdf", 0, Rotation::R0),
            ("golden/drawing.pdf", 0, Rotation::R0),
            ("golden/turned.pdf", 0, Rotation::R0),
            ("golden/form.pdf", 0, Rotation::R0),
            ("images.pdf", 1, Rotation::R0),
            ("text.pdf", 0, Rotation::R90),
            ("typeset_libreoffice.pdf", 0, Rotation::R0),
        ] {
            let (worker, ready) = worker();
            worker.open(&corpus(file), None);
            worker.request(RenderRequest { scale, rotation, ..request(RenderTarget::Canvas, page) });
            let shown = next_outcome(&worker, &ready).result.unwrap();
            let allocate = |width: u32, height: u32| Some(vec![0; width as usize * height as usize * 4]);
            let checked = PopplerDocument::open(&corpus(file))
                .unwrap()
                .render_into(page, None, 96.0 / 72.0, rotation, allocate)
                .unwrap();
            assert!(shown.as_bytes() == checked, "{file}");
        }
    }

    #[test]
    fn an_encrypted_document_renders_with_its_password() {
        let (worker, ready) = worker();
        worker.open(&corpus("encrypted.pdf"), Some("secret"));
        worker.request(request(RenderTarget::Canvas, 0));
        assert!(next_outcome(&worker, &ready).result.is_ok());
    }

    #[test]
    fn rendering_runs_alongside_a_busy_document_on_another_thread() {
        // The premise of this module: the worker's document and the UI
        // thread's are independent, so both may be used at once. Hammer
        // both and check the pixels still come out right.
        //
        // A heavy real-world document makes the race more likely to show,
        // but none may be redistributed with the repository. If you keep a
        // multi-page PDF at `tests/corpus/local-heavy.pdf` (git-ignored), it
        // is used; otherwise the small corpus file stands in.
        let heavy = corpus("local-heavy.pdf");
        let path = if heavy.exists() { heavy } else { corpus("three-pages.pdf") };
        let ui_document = PopplerDocument::open(&path).unwrap();
        let pages = ui_document.page_count().min(6);
        let (worker, ready) = worker();
        worker.open(&path, None);
        for round in 0..2 {
            for page in 0..pages {
                worker.request(RenderRequest { scale: 0.5 + round as f64, ..request(RenderTarget::Canvas, page) });
            }
        }

        let mut finished = 0;
        while finished < pages * 2 {
            // What the UI thread does while pages render: search, select,
            // and rasterize a page of its own (presentation, export).
            for page in 0..pages {
                ui_document.find_text(page, "the").unwrap();
                ui_document.select_text(page, (0.0, 0.0), (400.0, 400.0)).unwrap();
            }
            ui_document.render_page(finished % pages, 0.5, Rotation::R0).unwrap();
            while ready.try_recv().is_ok() {
                let outcome = worker.try_recv().unwrap();
                let page = outcome.result.unwrap();
                let expected = ui_document
                    .render_page(outcome.request.page, outcome.request.scale, Rotation::R0)
                    .unwrap();
                assert_eq!(page.as_bytes(), expected.pixels, "page {}", outcome.request.page);
                finished += 1;
            }
        }
    }

    #[test]
    fn document_jobs_go_first_then_renders_by_target_priority() {
        let mut queue = Queue::default();
        queue.jobs.push_back(Job::Render(request(RenderTarget::Thumbnail, 0)));
        queue.jobs.push_back(Job::Render(request(RenderTarget::Canvas, 1)));
        queue.jobs.push_back(Job::Render(request(RenderTarget::Grid, 2)));
        queue.jobs.push_back(Job::Open { path: PathBuf::new(), password: None });
        queue.jobs.push_back(Job::Render(request(RenderTarget::Canvas, 3)));

        let order: Vec<Option<usize>> = std::iter::from_fn(|| queue.take_next())
            .map(|job| match job {
                Job::Render(request) => Some(request.slot),
                _ => None,
            })
            .collect();
        // The Open, then both canvas pages oldest first, the grid, the thumb.
        assert_eq!(order, vec![None, Some(1), Some(3), Some(2), Some(0)]);

        // A link preview jumps the whole queue of renders — but not a
        // document job it may depend on.
        let mut queue = Queue::default();
        queue.jobs.push_back(Job::Render(request(RenderTarget::Canvas, 5)));
        queue.jobs.push_back(Job::Render(request(RenderTarget::Preview, 9)));
        queue.jobs.push_back(Job::SetFormField { name: String::new(), value: FormValue::Checkbox(true) });
        let order: Vec<Option<usize>> = std::iter::from_fn(|| queue.take_next())
            .map(|job| match job {
                Job::Render(request) => Some(request.slot),
                _ => None,
            })
            .collect();
        assert_eq!(order, vec![None, Some(9), Some(5)]);
    }

    #[test]
    fn retain_drops_only_the_rejected_slots_of_that_target() {
        let mut queue = Queue::default();
        for slot in 0..4 {
            queue.jobs.push_back(Job::Render(request(RenderTarget::Thumbnail, slot)));
        }
        queue.jobs.push_back(Job::Render(request(RenderTarget::Grid, 0)));
        queue.jobs.push_back(Job::Open { path: PathBuf::new(), password: None });

        queue.retain(RenderTarget::Thumbnail, |request| (1..3).contains(&request.slot));

        let left: Vec<Option<(RenderTarget, usize)>> = queue
            .jobs
            .iter()
            .map(|job| match job {
                Job::Render(request) => Some((request.target, request.slot)),
                _ => None,
            })
            .collect();
        // Other targets and document jobs are never pruned.
        assert_eq!(
            left,
            vec![
                Some((RenderTarget::Thumbnail, 1)),
                Some((RenderTarget::Thumbnail, 2)),
                Some((RenderTarget::Grid, 0)),
                None,
            ]
        );
    }

    #[test]
    fn opening_a_document_drops_renders_queued_for_the_previous_one() {
        let (worker, _ready) = worker();
        let mut queue = worker.shared.lock();
        queue.jobs.push_back(Job::Render(request(RenderTarget::Canvas, 0)));
        drop(queue);
        // Racy by nature (the worker may already have taken the render), so
        // assert only what `open` guarantees: no render is left behind it.
        worker.open(&corpus("three-pages.pdf"), None);
        let queue = worker.shared.lock();
        assert!(queue.jobs.iter().all(|job| !matches!(job, Job::Render(_))));
    }
}
