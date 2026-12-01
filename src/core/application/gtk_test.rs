//! Single-threaded GTK test funnel (test-support infrastructure).
//!
//! GTK (and libadwaita) must initialize exactly once, and every widget
//! operation must happen on the initializing thread. The libtest harness
//! runs `#[test]`s on independent worker threads, so display-backed widget
//! tests funnel their bodies through one dedicated thread that owns GTK.
//!
//! Without a usable GDK display (plain headless CI) the funnel refuses to
//! start and [`run`] returns `false` after printing a skip notice — the
//! display-backed verification is then covered by `scripts/gui_smoke.sh`
//! under Xvfb instead.

use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};

type Job = Box<dyn FnOnce() + Send>;

static FUNNEL: OnceLock<Result<Sender<Job>, String>> = OnceLock::new();

/// Run `body` on the dedicated GTK thread (initializing GTK + libadwaita on
/// first use). Returns `false` (after a skip notice) when no usable display
/// exists; `body` never runs in that case.
///
/// A panic inside `body` propagates here, failing the calling test while
/// keeping the funnel alive for subsequent tests.
pub fn run<F>(body: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    let sender = match FUNNEL
        .get_or_init(start_funnel)
        .as_ref()
        .map_err(|reason| reason.clone())
    {
        Ok(sender) => sender.clone(),
        Err(reason) => {
            eprintln!("skipping widget test: {reason}");
            return false;
        }
    };

    let (done_tx, done_rx) = channel();
    sender
        .send(Box::new(move || {
            // The panic hook below records the *formatted* panic info for any
            // panic raised on this thread; libtest's own hook captures it
            // otherwise and the original message would be lost to
            // `catch_unwind` when the payload is not a `String`/`&str`.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
            let recorded = PANIC_INFO.with(|slot| slot.borrow_mut().take());
            let message = outcome
                .err()
                .map(|_| recorded.unwrap_or_else(|| "unrecorded panic".to_string()))
                .unwrap_or_default();
            let _ = done_tx.send(message);
        }))
        .expect("gtk funnel thread terminated unexpectedly");

    let panic_message = done_rx
        .recv()
        .expect("gtk funnel thread dropped the job result");
    assert!(
        panic_message.is_empty(),
        "widget test body panicked: {panic_message}"
    );
    true
}

thread_local! {
    /// Whether the current thread owns GTK (the funnel thread).
    static IS_FUNNEL_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Last panic message raised on this thread (funnel threads only).
    static PANIC_INFO: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Install the funnel's recording panic hook (funnel thread, once).
fn install_panic_recorder() {
    IS_FUNNEL_THREAD.with(|flag| flag.set(true));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let on_funnel = IS_FUNNEL_THREAD.with(|flag| flag.get());
        if on_funnel {
            // The full formatted record covers string and non-string
            // payloads alike (MSRV-safe: no `payload_as_str`).
            PANIC_INFO.with(|slot| {
                *slot.borrow_mut() = Some(info.to_string());
            });
        }
        previous(info);
    }));
}

fn start_funnel() -> Result<Sender<Job>, String> {
    let (ready_tx, ready_rx): (Sender<Result<Sender<Job>, String>>, Receiver<_>) = channel();
    let (job_tx, job_rx) = channel::<Job>();

    std::thread::Builder::new()
        .name("gtk-test-funnel".to_string())
        .spawn(move || {
            install_panic_recorder();
            let outcome = (|| -> Result<(), String> {
                gtk4::init().map_err(|err| format!("GTK init failed: {err}"))?;
                if gtk4::gdk::Display::default().is_none() {
                    return Err("no open GDK display; run under Xvfb for widget tests".to_string());
                }
                let _ = libadwaita::init();
                Ok(())
            })();

            match outcome {
                Ok(()) => {
                    let _ = ready_tx.send(Ok(job_tx.clone()));
                    // Execute jobs strictly sequentially on this thread.
                    // Panic isolation happens inside the job wrapper (see
                    // `run`), so a failing test cannot kill the funnel.
                    for job in job_rx {
                        job();
                    }
                }
                Err(reason) => {
                    let _ = ready_tx.send(Err(reason));
                }
            }
        })
        .expect("failed to spawn gtk test funnel thread");

    ready_rx
        .recv()
        .unwrap_or_else(|_| Err("gtk test funnel thread died before signaling".to_string()))
}
