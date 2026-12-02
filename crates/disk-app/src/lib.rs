//! Headless application state and commands (architecture §7, ADR-0015).
//!
//! [`App`] owns the application state and is driven by [`Command`]s from the
//! GUI; [`App::poll`] applies background results without blocking. The GUI
//! crate contains rendering and input only (spec GUI-002).

pub mod text;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use disk_core::snapshot::{NodeId, Snapshot};
use disk_scan::{CancelToken, ScanConfig, ScanEvent, ScanOutcome, ScanProgress};

/// A callback that asks the GUI to repaint.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Platform services injected into [`App`] (ADR-0015).
pub struct Platform {
    /// Scanner for this platform.
    pub scan: Box<dyn ScanBackend>,
}

/// A blocking scan implementation for one platform.
pub trait ScanBackend: Send + Sync {
    /// Runs one scan and reports events through `on_event`.
    fn scan(
        &self,
        config: &ScanConfig,
        cancel: &CancelToken,
        on_event: &(dyn Fn(ScanEvent) + Sync),
    ) -> ScanOutcome;
}

/// User input handled by [`App`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Selects the directory for the next scan.
    ChooseRoot(PathBuf),
    /// Starts a scan of the chosen directory, cancelling a running one first.
    StartScan,
    /// Cancels the running scan.
    CancelScan,
}

/// State of the current or last scan.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScanStatus {
    /// No scan is running.
    #[default]
    Idle,
    /// A scan is running; `progress` is `None` until the first event.
    Running {
        /// Latest coalesced progress.
        progress: Option<ScanProgress>,
    },
    /// The last scan failed; the message is for display.
    Failed(String),
}

/// A message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The message.
    pub msg: text::Msg,
    /// Optional detail, for example an error string.
    pub detail: Option<String>,
}

/// Observable application state (ADR-0015).
#[derive(Debug, Default)]
pub struct AppState {
    /// Current snapshot, if a scan has completed.
    pub snapshot: Option<Arc<Snapshot>>,
    /// Status of the current or last scan.
    pub scan: ScanStatus,
    /// Node shown as the root of the views.
    pub view_root: Option<NodeId>,
    /// Directory chosen for the next scan.
    pub root: Option<PathBuf>,
    /// Notices for the UI, oldest first.
    pub messages: Vec<Notice>,
}

/// Headless application (ADR-0015). Used from one thread only.
pub struct App {
    platform: Arc<Platform>,
    waker: Waker,
    state: AppState,
    tx: Sender<Internal>,
    rx: Receiver<Internal>,
    running: Option<Running>,
}

struct Running {
    cancel: CancelToken,
    handle: JoinHandle<()>,
    restart: bool,
}

enum Internal {
    Event(ScanEvent),
    Finished(Box<ScanOutcome>),
}

impl App {
    /// Creates an app with no scan and no snapshot.
    #[must_use]
    pub fn new(platform: Platform, waker: Waker) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            platform: Arc::new(platform),
            waker,
            state: AppState::default(),
            tx,
            rx,
            running: None,
        }
    }

    /// The current state.
    #[must_use]
    pub const fn state(&self) -> &AppState {
        &self.state
    }

    /// Applies one command.
    pub fn handle(&mut self, command: Command) {
        match command {
            Command::ChooseRoot(root) => self.state.root = Some(root),
            Command::StartScan => self.start_scan(),
            Command::CancelScan => {
                if let Some(running) = &mut self.running {
                    running.cancel.cancel();
                    running.restart = false;
                }
            }
        }
    }

    /// Applies background results without blocking; call once per frame.
    pub fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(Internal::Event(event)) => self.apply_event(&event),
                Ok(Internal::Finished(outcome)) => {
                    let restart = self.running.take().is_some_and(|running| {
                        let _ = running.handle.join();
                        running.restart
                    });
                    self.apply_outcome(*outcome);
                    if restart {
                        self.start_scan();
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }

    fn start_scan(&mut self) {
        if let Some(running) = &mut self.running {
            running.cancel.cancel();
            running.restart = true;
            return;
        }
        let Some(root) = self.state.root.clone() else {
            self.push_notice(text::Msg::NoRootChosen, None);
            return;
        };
        let config = ScanConfig::new(root);
        tracing::debug!(root = ?config.root, "starting scan");
        let cancel = CancelToken::new();
        let thread_cancel = cancel.clone();
        let platform = Arc::clone(&self.platform);
        let tx = self.tx.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("disk-scan".into())
            .spawn(move || {
                let on_event = |event: ScanEvent| {
                    let _ = tx.send(Internal::Event(event));
                    waker();
                };
                let outcome = platform.scan.scan(&config, &thread_cancel, &on_event);
                let label = match &outcome {
                    ScanOutcome::Completed(_) => "completed",
                    ScanOutcome::Cancelled => "cancelled",
                    ScanOutcome::Failed(_) => "failed",
                };
                tracing::debug!(result = label, "scan finished");
                let _ = tx.send(Internal::Finished(Box::new(outcome)));
                waker();
            });
        match spawned {
            Ok(handle) => {
                self.running = Some(Running {
                    cancel,
                    handle,
                    restart: false,
                });
                self.state.scan = ScanStatus::Running { progress: None };
            }
            Err(error) => {
                let detail = error.to_string();
                self.state.scan = ScanStatus::Failed(detail.clone());
                self.push_notice(text::Msg::ScanFailed, Some(detail));
            }
        }
    }

    fn apply_event(&mut self, event: &ScanEvent) {
        match event {
            ScanEvent::Progress(progress) => {
                if matches!(self.state.scan, ScanStatus::Running { .. }) {
                    self.state.scan = ScanStatus::Running {
                        progress: Some(progress.clone()),
                    };
                }
            }
            ScanEvent::Warning(warning) => tracing::debug!(?warning, "scan warning"),
            ScanEvent::Started | ScanEvent::Completed(_) => {}
        }
    }

    fn apply_outcome(&mut self, outcome: ScanOutcome) {
        match outcome {
            ScanOutcome::Completed(snapshot) => {
                let root = snapshot.root();
                self.state.snapshot = Some(Arc::new(snapshot));
                self.state.view_root = Some(root);
                self.state.scan = ScanStatus::Idle;
                self.push_notice(text::Msg::ScanComplete, None);
            }
            ScanOutcome::Cancelled => {
                self.state.scan = ScanStatus::Idle;
                self.push_notice(text::Msg::ScanCancelled, None);
            }
            ScanOutcome::Failed(error) => {
                let detail = error.to_string();
                self.state.scan = ScanStatus::Failed(detail.clone());
                self.push_notice(text::Msg::ScanFailed, Some(detail));
            }
        }
    }

    fn push_notice(&mut self, msg: text::Msg, detail: Option<String>) {
        const MAX_NOTICES: usize = 100;
        if self.state.messages.len() >= MAX_NOTICES {
            self.state.messages.remove(0);
        }
        self.state.messages.push(Notice { msg, detail });
    }
}
