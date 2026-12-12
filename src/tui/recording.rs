use super::{
    capture::{Message, Session},
    editor::TextField,
    feature::{Feature, QuitState},
    theme::theme,
    widgets::{
        self, Hint, Notice, Tone, display_path, field, heading, truncate, truncate_start, width,
    },
};
use crate::{
    catalog::{Catalog, Recording},
    cli::{RecordArgs, Source},
    recorder::Event,
    transcription::{self, Job, Segment},
};
use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    prelude::*,
    widgets::{
        Block, BorderType, HighlightSpacing, List, ListItem, ListState, Padding, Paragraph, Wrap,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

const SOURCES: [(Source, &str, &str); 3] = [
    (
        Source::Both,
        "System audio + microphone",
        "Mix Mac playback and your voice into one stereo WAV",
    ),
    (
        Source::System,
        "System audio",
        "Everything playing on this Mac",
    ),
    (Source::Mic, "Microphone", "The default input device only"),
];

/// Side-by-side panes need room for a readable list and detail grid.
const SPLIT_MIN_WIDTH: u16 = 84;
const LABEL_WIDTH: usize = 11;

/// Whether the default microphone needed by the mic sources is present.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Mic {
    Available(String),
    Missing,
    /// Devices cannot be listed (unsupported platform); let capture report why.
    Unknown,
}

fn detect_mic() -> Mic {
    match crate::backend::devices() {
        Ok(devices) => devices
            .into_iter()
            .find(|device| device.is_default)
            .map_or(Mic::Missing, |device| Mic::Available(device.name)),
        Err(_) => Mic::Unknown,
    }
}

enum Modal {
    Source {
        index: usize,
        mic: Mic,
        name: TextField,
        name_focus: bool,
        live_transcription: bool,
    },
    Rename {
        id: i64,
        value: TextField,
    },
    Delete {
        id: i64,
        path: PathBuf,
        name: String,
    },
    Import(TextField),
    Transcript {
        id: i64,
        segments: Vec<Segment>,
        scroll: u16,
    },
    Edit {
        id: i64,
        key: TextField,
        value: TextField,
        value_focus: bool,
    },
    Quit,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Starting,
    Recording,
    Stopping,
}

struct Capture {
    phase: Phase,
    source: Source,
    path: Option<PathBuf>,
    elapsed: Duration,
}

/// A capture that ended with an error. It stays on screen, where the live
/// banner was, until dismissed or replaced by the next recording.
struct Failure {
    source: Source,
    message: String,
}

pub struct RecordingTab {
    catalog: Catalog,
    recordings: Vec<Recording>,
    selected: ListState,
    list_hit: super::mouse::ListHit,
    metadata: Vec<(String, String)>,
    modal: Option<Modal>,
    session: Option<Session>,
    capture: Option<Capture>,
    failure: Option<Failure>,
    saved_path: Option<PathBuf>,
    notice: Option<Notice>,
    scroll: u16,
    exit_after_save: bool,
    exit: bool,
    detect_mic: fn() -> Mic,
    trash: fn(&Path) -> Result<()>,
    start_session: fn(RecordArgs) -> Session,
    speech_check: Option<Receiver<Result<()>>>,
    speech_unavailable: Option<String>,
    has_transcript: bool,
    transcription: Option<(i64, Job)>,
    transcription_status: String,
    live_preview: Option<String>,
    clipboard: Option<arboard::Clipboard>,
}

impl RecordingTab {
    pub fn new() -> Result<Self> {
        let mut tab = Self::with_catalog(Catalog::open_default()?);
        tab.refresh(true)?;
        tab.speech_check = Some(transcription::check());
        Ok(tab)
    }

    #[cfg(test)]
    pub(super) fn for_tests(catalog: Catalog) -> Self {
        Self::with_catalog(catalog)
    }

    /// A library tab with color and a named microphone, for help screenshots.
    #[cfg(feature = "screenshots")]
    pub(crate) fn for_shots(catalog: Catalog) -> Self {
        let mut tab = Self::with_catalog(catalog);
        tab.speech_unavailable = None;
        tab.detect_mic = || Mic::Available("MacBook Pro Microphone".into());
        tab
    }

    /// Reload the catalog without scanning the real recordings folder.
    #[cfg(feature = "screenshots")]
    pub(crate) fn reload_shots(&mut self) -> Result<()> {
        self.refresh(false)
    }

    #[cfg(test)]
    pub(super) fn notify_for_tests(&mut self, tone: Tone, text: &str) {
        self.notify(tone, text);
    }

    /// Start a fixture capture that runs until it is stopped.
    #[cfg(any(test, feature = "screenshots"))]
    pub(crate) fn record_for_tests(&mut self) {
        self.start_session = |_| {
            Session::spawn(|stop, mut emit| {
                emit(Event::Progress(Duration::from_secs(5)));
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::park_timeout(Duration::from_millis(1));
                }
                Ok(())
            })
        };
        self.start(Source::System, String::new(), false);
    }

    fn with_catalog(catalog: Catalog) -> Self {
        Self {
            catalog,
            recordings: vec![],
            selected: ListState::default(),
            list_hit: Default::default(),
            metadata: vec![],
            modal: None,
            session: None,
            capture: None,
            failure: None,
            saved_path: None,
            notice: None,
            scroll: 0,
            exit_after_save: false,
            exit: false,
            detect_mic,
            trash: crate::backend::move_to_trash,
            start_session: Session::start,
            speech_check: None,
            speech_unavailable: Some("Checking Apple transcription…".into()),
            has_transcript: false,
            transcription: None,
            transcription_status: String::new(),
            live_preview: None,
            clipboard: None,
        }
    }

    fn open_source_picker(&mut self) {
        // Listing devices is cheap but not free, so do it once per dialog
        // rather than on every frame.
        let mic = (self.detect_mic)();
        let index = if mic == Mic::Missing { 1 } else { 0 };
        self.modal = Some(Modal::Source {
            index,
            mic,
            name: TextField::default(),
            name_focus: false,
            live_transcription: false,
        });
    }

    fn current(&self) -> Option<&Recording> {
        self.selected
            .selected()
            .and_then(|index| self.recordings.get(index))
    }

    fn notify(&mut self, tone: Tone, text: impl Into<String>) {
        self.notice = Some(Notice::new(tone, text));
    }

    /// Add to the current notice so earlier context (such as the saved path)
    /// stays visible next to a later warning or failure.
    fn append(&mut self, tone: Tone, text: &str) {
        match &mut self.notice {
            Some(notice) => {
                notice.text.push_str(" · ");
                notice.text.push_str(text);
                notice.tone = notice.tone.max(tone);
            }
            None => self.notify(tone, text),
        }
    }

    fn refresh(&mut self, discover: bool) -> Result<()> {
        let id = self.current().map(|r| r.id);
        if discover {
            let discovery = crate::paths::recordings_dir()
                .and_then(|directory| self.catalog.discover(&directory));
            if let Err(error) = discovery {
                self.notify(Tone::Error, format!("Discovery failed: {error:#}"));
            }
        }
        self.recordings = self.catalog.list()?;
        let index = self
            .saved_path
            .take()
            .as_ref()
            .and_then(|path| std::fs::canonicalize(path).ok())
            .and_then(|path| self.recordings.iter().position(|r| r.path == path))
            .or_else(|| self.recordings.iter().position(|r| Some(r.id) == id))
            .or(if self.recordings.is_empty() {
                None
            } else {
                Some(0)
            });
        self.selected.select(index);
        self.load_metadata()
    }

    fn load_metadata(&mut self) -> Result<()> {
        self.metadata = match self.current() {
            Some(recording) => self.catalog.metadata(recording.id)?,
            None => vec![],
        };
        self.has_transcript = match self.current() {
            Some(recording) => self.catalog.has_transcript(recording.id)?,
            None => false,
        };
        self.scroll = 0;
        Ok(())
    }

    fn tick_transcription(&mut self) {
        if let Some(check) = &self.speech_check {
            self.speech_unavailable = match check.try_recv() {
                Ok(result) => result.err().map(|error| format!("{error:#}")),
                Err(TryRecvError::Disconnected) => Some("Cannot check Apple transcription".into()),
                Err(TryRecvError::Empty) => return,
            };
            self.speech_check = None;
        }
        let Some((id, job)) = &self.transcription else {
            return;
        };
        if let Some(update) = job.take_update() {
            self.transcription_status = update;
        }
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("Transcription worker stopped")),
        };
        let id = *id;
        self.transcription = None;
        self.transcription_status.clear();
        match result.and_then(|segments| self.catalog.save_transcript(id, &segments)) {
            Ok(()) => {
                if self.current().is_some_and(|recording| recording.id == id) {
                    self.has_transcript = true;
                }
                self.notify(Tone::Success, "Transcript saved · press t to view it");
            }
            Err(error) => self.notify(Tone::Warning, format!("Transcript not saved: {error:#}")),
        }
    }

    fn open_or_transcribe(&mut self) -> Result<()> {
        let Some(recording) = self.current() else {
            return Ok(());
        };
        let id = recording.id;
        let path = recording.path.clone();
        let segments = self.catalog.transcript(id)?;
        if !segments.is_empty() {
            self.has_transcript = true;
            self.modal = Some(Modal::Transcript {
                id,
                segments,
                scroll: 0,
            });
            return Ok(());
        }
        self.has_transcript = false;
        if let Some(reason) = &self.speech_unavailable {
            self.notify(Tone::Warning, reason.clone());
        } else if self.transcription.is_some() {
            self.notify(Tone::Info, "Transcription already in progress");
        } else if !path.is_file() {
            self.notify(Tone::Warning, "The recording’s WAV file is missing");
        } else {
            self.transcription = Some((id, transcription::file(path)?));
            self.transcription_status = "Starting transcription…".into();
        }
        Ok(())
    }

    fn capture_event(&mut self, event: Event) {
        match event {
            Event::Started { path, source, .. } => {
                if let Some(capture) = &mut self.capture {
                    if capture.phase == Phase::Starting {
                        capture.phase = Phase::Recording;
                    }
                    capture.source = source;
                    capture.path = Some(path);
                }
            }
            Event::Progress(elapsed) => {
                if let Some(capture) = &mut self.capture {
                    if capture.phase == Phase::Starting {
                        capture.phase = Phase::Recording;
                    }
                    capture.elapsed = elapsed;
                }
            }
            Event::IdleTimeoutReached(timeout) => {
                if let Some(capture) = &mut self.capture {
                    capture.phase = Phase::Stopping;
                }
                self.append(
                    Tone::Info,
                    &format!(
                        "Auto-stopped after {} without detected speech",
                        short_clock(timeout.as_secs_f64())
                    ),
                );
            }
            Event::Saved {
                path,
                elapsed,
                partial,
            } => {
                let place = display_path(&path);
                let length = clock(elapsed.as_secs_f64());
                if partial {
                    self.notify(
                        Tone::Warning,
                        format!("Partial recording saved to {place} ({length})"),
                    );
                } else {
                    self.notify(Tone::Success, format!("Saved {place} ({length})"));
                }
                self.saved_path = Some(path);
            }
            Event::Warning(warning) => {
                self.exit_after_save = false;
                self.append(Tone::Warning, &warning);
            }
            Event::Input(name) => self.notify(Tone::Info, format!("Microphone: {name}")),
            Event::TranscriptPreview(text) => self.live_preview = Some(text),
            Event::TranscriptSaved => self.append(Tone::Success, "Transcript saved"),
            Event::TranscriptWarning(text) => {
                self.live_preview = None;
                self.append(Tone::Warning, &text);
            }
        }
    }

    fn finish(&mut self, result: Result<(), String>) -> Result<()> {
        self.session.take();
        let capture = self.capture.take();
        self.live_preview = None;
        if matches!(self.modal, Some(Modal::Quit)) {
            self.modal = None;
        }
        if let Err(message) = result {
            self.failure = Some(Failure {
                source: capture.map_or(Source::Both, |capture| capture.source),
                message,
            });
            // Keep failures visible rather than closing the workspace.
            self.exit_after_save = false;
        }
        self.refresh(false)?;
        if self.exit_after_save {
            self.exit = true;
        }
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(session) = &self.session {
            session.stop();
            if let Some(capture) = &mut self.capture {
                capture.phase = Phase::Stopping;
            }
        }
    }
    fn start(&mut self, source: Source, name: String, live_transcription: bool) {
        if self.session.is_some() {
            return;
        }
        self.notice = None;
        self.failure = None;
        self.saved_path = None;
        self.live_preview = live_transcription.then(|| "Starting transcription…".into());
        self.capture = Some(Capture {
            phase: Phase::Starting,
            source,
            path: None,
            elapsed: Duration::ZERO,
        });
        self.session = Some((self.start_session)(RecordArgs {
            source,
            output: None,
            input_device: None,
            duration: None,
            idle_timeout: None,
            overwrite: false,
            name: Some(name),
            live_transcription,
        }));
    }

    fn move_selection(&mut self, delta: isize) -> Result<()> {
        if !self.recordings.is_empty() {
            let current = self.selected.selected().unwrap_or(0);
            self.selected.select(Some(
                current
                    .saturating_add_signed(delta)
                    .min(self.recordings.len() - 1),
            ));
            self.load_metadata()?;
        }
        Ok(())
    }

    fn new_metadata(&mut self) {
        if let Some(recording) = self.current() {
            self.modal = Some(Modal::Edit {
                id: recording.id,
                key: TextField::default(),
                value: TextField::default(),
                value_focus: false,
            });
        }
    }

    fn is_recording(&self, path: &Path) -> bool {
        self.capture
            .as_ref()
            .and_then(|capture| capture.path.as_ref())
            .is_some_and(|active| {
                active == path || std::fs::canonicalize(active).is_ok_and(|active| active == path)
            })
    }

    fn delete_recording(&mut self, id: i64, path: &Path) -> Result<()> {
        anyhow::ensure!(
            !self.is_recording(path),
            "Stop recording before deleting this file"
        );
        match std::fs::symlink_metadata(path) {
            Ok(_) => (self.trash)(path)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.catalog.remove(id)?;
        self.refresh(false)?;
        self.notify(
            Tone::Success,
            "Recording removed; available audio moved to Trash",
        );
        Ok(())
    }

    fn modal_key(&mut self, modal: Modal, key: KeyEvent) -> Result<()> {
        if key.code == KeyCode::Esc {
            return Ok(());
        }
        match modal {
            Modal::Help => {}
            Modal::Transcript {
                id,
                segments,
                mut scroll,
            } => {
                scroll = match key.code {
                    KeyCode::Down | KeyCode::Char('j') => scroll.saturating_add(1),
                    KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
                    KeyCode::PageDown => scroll.saturating_add(8),
                    KeyCode::PageUp => scroll.saturating_sub(8),
                    KeyCode::Home => 0,
                    KeyCode::End => u16::MAX,
                    KeyCode::Char('c' | 'p') if key.modifiers.is_empty() => {
                        let text = if key.code == KeyCode::Char('p') {
                            self.catalog.transcript_note(id).and_then(|body| {
                                body.context("The transcript note is no longer available")
                            })
                        } else {
                            Ok(transcript_text(&segments))
                        };
                        match text.and_then(|text| self.copy_transcript(text)) {
                            Ok(()) => self.notify(Tone::Success, "Transcript copied to clipboard"),
                            Err(error) => {
                                self.notify(Tone::Error, format!("Cannot copy transcript: {error}"))
                            }
                        }
                        scroll
                    }
                    _ => scroll,
                };
                self.modal = Some(Modal::Transcript {
                    id,
                    segments,
                    scroll,
                });
            }
            Modal::Rename { id, mut value } => {
                if key.code == KeyCode::Enter {
                    match self.catalog.set_name(id, &value) {
                        Ok(()) => {
                            self.refresh(false)?;
                            self.notify(Tone::Success, "Recording name saved");
                            return Ok(());
                        }
                        Err(error) => {
                            self.notify(Tone::Error, format!("Name not saved: {error:#}"))
                        }
                    }
                } else {
                    value.key(key);
                }
                self.modal = Some(Modal::Rename { id, value });
            }
            Modal::Delete { id, path, name } => match key.code {
                KeyCode::Char('y') => {
                    if let Err(error) = self.delete_recording(id, &path) {
                        self.notify(Tone::Error, format!("Recording not removed: {error:#}"));
                        self.modal = Some(Modal::Delete { id, path, name });
                    }
                }
                KeyCode::Char('n') => {}
                _ => self.modal = Some(Modal::Delete { id, path, name }),
            },
            Modal::Quit => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.shutdown();
                }
                KeyCode::Char('n') => {}
                _ => self.modal = Some(Modal::Quit),
            },
            Modal::Source {
                mut index,
                mic,
                mut name,
                mut name_focus,
                mut live_transcription,
            } => {
                if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                    name_focus = !name_focus;
                    self.modal = Some(Modal::Source {
                        index,
                        mic,
                        name,
                        name_focus,
                        live_transcription,
                    });
                    return Ok(());
                }
                if name_focus && key.code != KeyCode::Enter {
                    name.key(key);
                    self.modal = Some(Modal::Source {
                        index,
                        mic,
                        name,
                        name_focus,
                        live_transcription,
                    });
                    return Ok(());
                }
                let choice = match key.code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        index = (index + 1) % SOURCES.len();
                        None
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        index = (index + SOURCES.len() - 1) % SOURCES.len();
                        None
                    }
                    KeyCode::Enter => Some(index),
                    KeyCode::Char(digit @ '1'..='3') => Some(usize::from(digit as u8 - b'1')),
                    KeyCode::Char('t') => {
                        if let Some(reason) = &self.speech_unavailable {
                            self.notify(Tone::Warning, reason.clone());
                        } else {
                            live_transcription = !live_transcription;
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(choice) = choice {
                    let source = SOURCES[choice].0;
                    if source.mic() && mic == Mic::Missing {
                        index = choice;
                        self.notify(
                            Tone::Warning,
                            "No microphone detected. Connect one or set a default input in System Settings > Sound, or choose System audio",
                        );
                    } else {
                        self.start(source, name.to_string(), live_transcription);
                        return Ok(());
                    }
                }
                self.modal = Some(Modal::Source {
                    index,
                    mic,
                    name,
                    name_focus,
                    live_transcription,
                });
            }
            Modal::Import(mut value) => {
                if key.code == KeyCode::Enter {
                    let path = expand_home(&value);
                    match self.catalog.import(&path) {
                        Ok(_) => {
                            self.saved_path = Some(path);
                            self.refresh(false)?;
                            self.notify(
                                Tone::Success,
                                "Recording imported (the file was not moved)",
                            );
                        }
                        Err(error) => {
                            self.notify(Tone::Error, format!("Import failed: {error:#}"));
                            self.modal = Some(Modal::Import(value));
                        }
                    }
                } else {
                    value.key(key);
                    self.modal = Some(Modal::Import(value));
                }
            }
            Modal::Edit {
                id,
                key: mut name,
                mut value,
                mut value_focus,
            } => {
                let save = (key.code == KeyCode::Enter && value_focus)
                    || (key.code == KeyCode::Char('s')
                        && key.modifiers.contains(KeyModifiers::CONTROL));
                if save {
                    match self.catalog.set_metadata(id, &name, &value) {
                        Ok(()) => {
                            self.load_metadata()?;
                            self.notify(Tone::Success, "Metadata saved");
                            return Ok(());
                        }
                        Err(error) => {
                            self.notify(Tone::Error, format!("Metadata not saved: {error:#}"))
                        }
                    }
                } else if matches!(key.code, KeyCode::Tab | KeyCode::BackTab | KeyCode::Enter) {
                    value_focus = !value_focus;
                } else if value_focus {
                    value.key(key);
                } else {
                    name.key(key);
                }
                self.modal = Some(Modal::Edit {
                    id,
                    key: name,
                    value,
                    value_focus,
                });
            }
        }
        Ok(())
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect, gutter: u16) {
        let theme = theme();
        let area = Rect {
            width: area.width.saturating_sub(gutter),
            ..area
        };
        let [head, _, list] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .areas(area);
        frame.render_widget(Paragraph::new(heading("Recordings", None)), head);
        if let Some(index) = self.selected.selected() {
            frame.render_widget(
                Paragraph::new(format!("{} of {}", index + 1, self.recordings.len()))
                    .style(theme.muted())
                    .alignment(Alignment::Right),
                head,
            );
        }
        let columns = usize::from(list.width);
        let selected = self.selected.selected();
        let items: Vec<ListItem> = self
            .recordings
            .iter()
            .enumerate()
            .map(|(index, recording)| list_item(recording, Some(index) == selected, columns))
            .collect();
        self.list_hit.render(
            frame,
            list,
            &mut self.selected,
            List::default().highlight_spacing(HighlightSpacing::Never),
            items,
        );
    }

    fn draw_details(&mut self, frame: &mut Frame, area: Rect, beside: bool) {
        let theme = theme();
        let inner = widgets::detail_pane(frame, area, beside);
        let Some(recording) = self.current() else {
            frame.render_widget(
                Paragraph::new("Select a recording to see its details.").style(theme.muted()),
                inner,
            );
            return;
        };
        let mut lines = detail_lines(recording, &self.metadata, usize::from(inner.width));
        let transcription = if self.has_transcript {
            "Transcript available · t to view"
        } else if let Some(reason) = &self.speech_unavailable {
            reason
        } else if self
            .transcription
            .as_ref()
            .is_some_and(|(id, _)| *id == recording.id)
        {
            &self.transcription_status
        } else if !recording.path.is_file() {
            "Transcript unavailable · WAV missing"
        } else {
            "t to transcribe"
        };
        lines.insert(0, Line::styled(transcription.to_owned(), theme.muted()));
        widgets::scroll_lines(frame, area, inner, lines, &mut self.scroll);
    }

    fn draw_modal(
        frame: &mut Frame,
        area: Rect,
        modal: &mut Modal,
        speech_unavailable: Option<&str>,
        list_hit: &mut super::mouse::ListHit,
    ) {
        let theme = theme();
        match modal {
            Modal::Source {
                index,
                mic,
                name,
                name_focus,
                live_transcription,
            } => {
                let inner = widgets::dialog(frame, area, "New recording", (68, 22), None);
                let compact = inner.height < 17;
                let [sources, live, name_area, destination] = Layout::vertical([
                    Constraint::Length(if compact { 3 } else { 9 }),
                    Constraint::Length(if compact { 1 } else { 2 }),
                    Constraint::Length(4),
                    Constraint::Min(0),
                ])
                .areas(inner);
                let mut lines = vec![];
                let mut y = sources.y;
                for (position, (source, label, description)) in SOURCES.iter().enumerate() {
                    let active = position == *index && !*name_focus;
                    let unavailable = source.mic() && *mic == Mic::Missing;
                    let description = match mic {
                        _ if unavailable => {
                            Span::styled("    ✗ No microphone detected", theme.warning())
                        }
                        Mic::Available(name) if *source == Source::Mic => {
                            Span::styled(format!("    Uses {name}"), theme.muted())
                        }
                        _ => Span::styled(format!("    {description}"), theme.muted()),
                    };
                    let mut option = vec![Line::from(vec![
                        Span::styled(
                            if active { "● " } else { "○ " },
                            if active {
                                theme.accent()
                            } else {
                                theme.muted()
                            },
                        ),
                        Span::styled(format!("{} ", position + 1), theme.muted()),
                        Span::styled(
                            label.to_string(),
                            match (active, unavailable) {
                                (true, _) => theme.selected(),
                                (false, true) => theme.muted(),
                                (false, false) => Style::new(),
                            },
                        ),
                    ])];
                    if !compact {
                        option.push(Line::from(description));
                    }
                    let height = Paragraph::new(option.clone())
                        .wrap(Wrap { trim: false })
                        .line_count(sources.width) as u16;
                    list_hit.push(
                        Rect::new(sources.x, y, sources.width, height).intersection(sources),
                        position,
                    );
                    y = y.saturating_add(height);
                    lines.extend(option);
                    if !compact {
                        lines.push(Line::default());
                        y = y.saturating_add(1);
                    }
                }
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), sources);
                let live_status = match speech_unavailable {
                    Some(reason) => format!("Live transcription disabled · {reason}"),
                    None if *live_transcription => "Live transcription: On · t to toggle".into(),
                    None => "Live transcription: Off · t to toggle".into(),
                };
                frame.render_widget(
                    Paragraph::new(live_status)
                        .style(theme.muted())
                        .wrap(Wrap { trim: true }),
                    live,
                );
                widgets::input(
                    frame,
                    name_area,
                    "Name · optional",
                    name,
                    "Uses the file name when blank",
                    *name_focus,
                );
                frame.render_widget(
                    Paragraph::new(
                        "Saves to your recordings folder\n48 kHz stereo WAV · up to 6 hours",
                    )
                    .style(theme.muted()),
                    destination,
                );
            }
            Modal::Rename { value, .. } => {
                let inner = widgets::dialog(frame, area, "Rename recording", (64, 10), None);
                let [intro, input] =
                    Layout::vertical([Constraint::Length(2), Constraint::Length(4)]).areas(inner);
                frame.render_widget(Paragraph::new("Display name only; the file stays unchanged.\nLeave blank to use the file name.").style(theme.muted()), intro);
                widgets::input(frame, input, "Name", value, "File name", true);
            }
            Modal::Delete { name, path, .. } => {
                let inner = widgets::dialog(
                    frame,
                    area,
                    "Move recording to Trash?",
                    (68, 11),
                    Some(Tone::Warning),
                );
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::styled(truncate(name, usize::from(inner.width)), theme.title()),
                        Line::styled(
                            truncate_start(&display_path(path), usize::from(inner.width)),
                            theme.muted(),
                        ),
                        Line::default(),
                        Line::raw(
                            "Audio goes to Trash. Its catalog entry and metadata are removed.",
                        ),
                        Line::raw("If the file is missing, only the catalog entry is removed."),
                        Line::default(),
                        Line::raw("y  Move to Trash       n / Esc  Cancel"),
                    ])
                    .wrap(Wrap { trim: false }),
                    inner,
                );
            }
            Modal::Import(value) => {
                let inner = widgets::dialog(frame, area, "Import a WAV", (68, 11), None);
                let [intro, _, field] = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Length(1),
                    Constraint::Length(4),
                ])
                .areas(inner);
                frame.render_widget(
                    Paragraph::new(
                        "Sensei catalogs the file where it is. Audio is never copied or moved.",
                    )
                    .style(theme.muted())
                    .wrap(Wrap { trim: false }),
                    intro,
                );
                widgets::input(frame, field, "Path", value, "~/Music/interview.wav", true);
            }
            Modal::Edit {
                key,
                value,
                value_focus,
                ..
            } => {
                let inner = widgets::dialog(frame, area, "Add or update metadata", (64, 13), None);
                let [key_area, _, value_area] = Layout::vertical([
                    Constraint::Length(4),
                    Constraint::Length(1),
                    Constraint::Length(4),
                ])
                .areas(inner);
                widgets::input(
                    frame,
                    key_area,
                    "Key",
                    key,
                    "speaker, project, notes…",
                    !*value_focus,
                );
                widgets::input(frame, value_area, "Value", value, "", *value_focus);
            }
            Modal::Quit => {
                let inner = widgets::dialog(
                    frame,
                    area,
                    "Recording in progress",
                    (60, 9),
                    Some(Tone::Warning),
                );
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::raw("Quitting stops the capture and finalizes the WAV first."),
                        Line::default(),
                        Line::from(vec![
                            Span::styled(" y ", theme.key()),
                            Span::raw("Stop, save & quit"),
                            Span::raw("      "),
                            Span::styled(" n ", theme.key()),
                            Span::raw("Keep recording"),
                        ]),
                    ])
                    .wrap(Wrap { trim: false }),
                    inner,
                );
            }
            Modal::Help => {
                let inner = widgets::dialog(frame, area, "Keyboard shortcuts", (68, 28), None);
                frame.render_widget(Paragraph::new(help_lines()), inner);
            }
            Modal::Transcript {
                segments, scroll, ..
            } => {
                let inner = widgets::dialog(frame, area, "Transcript", (96, area.height), None);
                let lines = segments
                    .iter()
                    .flat_map(|segment| {
                        let timestamp = segment_timestamp(segment);
                        segment.text.lines().enumerate().map(move |(index, line)| {
                            let stamp = if index == 0 { timestamp.as_str() } else { "" };
                            Line::from(vec![
                                Span::styled(stamp.to_owned(), theme.muted()),
                                Span::raw(line),
                            ])
                        })
                    })
                    .collect::<Vec<_>>();
                let paragraph = Paragraph::new(lines).wrap(Wrap { trim: true });
                let overflow = paragraph
                    .line_count(inner.width)
                    .saturating_sub(inner.height.into());
                *scroll = (*scroll).min(u16::try_from(overflow).unwrap_or(u16::MAX));
                frame.render_widget(paragraph.scroll((*scroll, 0)), inner);
            }
        }
    }

    fn copy_transcript(&mut self, text: String) -> Result<()> {
        // On Linux the clipboard handle must stay alive to serve paste requests.
        let clipboard = match &mut self.clipboard {
            Some(clipboard) => clipboard,
            None => self.clipboard.insert(arboard::Clipboard::new()?),
        };
        clipboard.set_text(text)?;
        Ok(())
    }

    fn request_quit(&mut self) {
        if self.session.is_some() {
            self.modal = Some(Modal::Quit);
        } else {
            self.exit = true;
        }
    }
}

impl Feature for RecordingTab {
    fn title(&self) -> &'static str {
        "Recording"
    }

    fn tick(&mut self) -> Result<()> {
        self.tick_transcription();
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.expired(Instant::now()))
        {
            self.notice = None;
        }
        let mut messages = vec![];
        if let Some(session) = &self.session {
            loop {
                match session.receiver.try_recv() {
                    Ok(message) => {
                        let done = matches!(message, Message::Finished(_));
                        messages.push(message);
                        if done {
                            break;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        messages.push(Message::Finished(Err(
                            "Recording worker disconnected".into()
                        )));
                        break;
                    }
                }
            }
        }
        for message in messages {
            match message {
                Message::Event(event) => self.capture_event(event),
                Message::Finished(result) => self.finish(result)?,
            }
        }
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> Result<()> {
        if let Some(modal) = self.modal.take() {
            self.modal_key(modal, key)?;
            return Ok(());
        }
        // Notices describe the last action; the next one replaces or clears them.
        self.notice = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('x') if self.failure.is_some() => self.failure = None,
            KeyCode::Char('q') | KeyCode::Esc => self.request_quit(),
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('n') if self.session.is_none() => self.open_source_picker(),
            KeyCode::Char('s') => self.stop(),
            KeyCode::Char('t') => {
                if let Err(error) = self.open_or_transcribe() {
                    self.notify(
                        Tone::Error,
                        format!("Cannot open or start transcription: {error:#}"),
                    );
                }
            }
            KeyCode::Char('r') => {
                if self.speech_unavailable.is_some() && self.speech_check.is_none() {
                    self.speech_check = Some(transcription::check());
                }
                match self.refresh(true) {
                    Ok(()) if self.notice.is_none() => {
                        let count = self.recordings.len();
                        self.notify(
                            Tone::Info,
                            format!("Library refreshed · {count} {}", plural(count)),
                        );
                    }
                    Ok(()) => {}
                    Err(error) => self.notify(Tone::Error, format!("{error:#}")),
                }
            }
            KeyCode::Char('i') => self.modal = Some(Modal::Import(TextField::default())),
            KeyCode::Char('a') if self.current().is_some() => self.new_metadata(),
            KeyCode::Char('e') => {
                if let Some(recording) = self.current() {
                    self.modal = Some(Modal::Rename {
                        id: recording.id,
                        value: recording.name.clone().unwrap_or_default().into(),
                    });
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(recording) = self.current() {
                    if self.is_recording(&recording.path) {
                        self.notify(Tone::Warning, "Stop recording before deleting this file");
                    } else {
                        self.modal = Some(Modal::Delete {
                            id: recording.id,
                            path: recording.path.clone(),
                            name: display_name(recording),
                        });
                    }
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1)?,
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1)?,
            KeyCode::Home | KeyCode::Char('g') => {
                self.selected.select(if self.recordings.is_empty() {
                    None
                } else {
                    Some(0)
                });
                self.load_metadata()?;
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.selected.select(self.recordings.len().checked_sub(1));
                self.load_metadata()?;
            }
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(5),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(5),
            _ => {}
        }
        Ok(())
    }

    fn click(&mut self, position: Position) -> Result<()> {
        if let Some(index) = self.list_hit.item_at(position) {
            match &mut self.modal {
                Some(Modal::Source {
                    index: source,
                    name_focus,
                    ..
                }) => {
                    *source = index;
                    *name_focus = false;
                }
                None if self.selected.selected() != Some(index) => {
                    self.selected.select(Some(index));
                    self.load_metadata()?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn paste(&mut self, text: &str) {
        let field = match &mut self.modal {
            Some(Modal::Source {
                name,
                name_focus: true,
                ..
            }) => name,
            Some(Modal::Rename { value, .. } | Modal::Import(value)) => value,
            Some(Modal::Edit {
                key,
                value,
                value_focus,
                ..
            }) => {
                if *value_focus {
                    value
                } else {
                    key
                }
            }
            _ => return,
        };
        field.paste_line(text);
    }

    fn has_modal(&self) -> bool {
        self.modal.is_some()
    }

    fn status(&self) -> Line<'static> {
        let theme = theme();
        match &self.capture {
            Some(Capture {
                phase: Phase::Recording,
                elapsed,
                ..
            }) => Line::from(vec![
                Span::styled("● REC ", theme.recording()),
                Span::styled(clock(elapsed.as_secs_f64()), theme.title()),
            ]),
            Some(Capture {
                phase: Phase::Starting,
                ..
            }) => Line::styled("◌ starting…", theme.warning()),
            Some(Capture {
                phase: Phase::Stopping,
                ..
            }) => Line::styled("■ saving…", theme.warning()),
            None if self.failure.is_some() => {
                Line::styled("✗ recording failed", theme.error().bold())
            }
            None if self.transcription.is_some() => {
                Line::styled(self.transcription_status.clone(), theme.warning())
            }
            None => {
                let count = self.recordings.len();
                Line::styled(format!("{count} {}", plural(count)), theme.muted())
            }
        }
    }

    fn activity(&self) -> Option<Line<'static>> {
        let theme = theme();
        if self.capture.is_some() || self.failure.is_some() {
            Some(self.status())
        } else if self
            .notice
            .as_ref()
            .is_some_and(|notice| !notice.is_toast())
        {
            Some(Line::styled("! check Recording", theme.warning()))
        } else if self.transcription.is_some() {
            Some(Line::styled("◌ transcribing…", theme.warning()))
        } else {
            None
        }
    }

    fn footer_notice(&self) -> Option<&Notice> {
        self.notice.as_ref().filter(|notice| {
            !notice.is_toast() || matches!(self.modal, Some(Modal::Transcript { .. }))
        })
    }

    fn hints(&self) -> (Vec<Hint>, Vec<Hint>) {
        const CANCEL: Hint = ("esc", "cancel");
        match &self.modal {
            Some(Modal::Source { name_focus, .. }) => (
                if *name_focus {
                    vec![("⏎", "start"), ("tab", "sources"), ("^U", "clear")]
                } else {
                    let mut hints = vec![("↑↓", "choose"), ("⏎", "start"), ("tab", "name")];
                    if self.speech_unavailable.is_none() {
                        hints.push(("t", "toggle live"));
                    }
                    hints.push(("1-3", "quick start"));
                    hints
                },
                vec![CANCEL],
            ),
            Some(Modal::Rename { .. }) => (vec![("⏎", "save"), ("^U", "clear")], vec![CANCEL]),
            Some(Modal::Delete { .. }) => {
                (vec![("y", "move to Trash"), ("n", "cancel")], vec![CANCEL])
            }
            Some(Modal::Import(_)) => (vec![("⏎", "import"), ("^U", "clear")], vec![CANCEL]),
            Some(Modal::Edit { value_focus, .. }) => (
                vec![
                    ("⏎", if *value_focus { "save" } else { "next field" }),
                    ("tab", "switch field"),
                    ("^S", "save"),
                    ("^U", "clear"),
                ],
                vec![CANCEL],
            ),
            Some(Modal::Quit) => (vec![("y", "stop & quit"), ("n", "keep recording")], vec![]),
            Some(Modal::Help) => (vec![], vec![("esc", "close")]),
            Some(Modal::Transcript { .. }) => (
                vec![
                    ("c", "copy transcript"),
                    ("p", "copy plain text"),
                    ("↑↓", "scroll"),
                    ("PgUp/PgDn", "page"),
                ],
                vec![("esc", "close")],
            ),
            None => {
                let mut hints = if self.session.is_some() {
                    vec![("s", "stop recording")]
                } else if self.failure.is_some() {
                    vec![("n", "try again"), ("x", "dismiss error")]
                } else {
                    vec![("n", "new recording")]
                };
                if !self.recordings.is_empty() {
                    if self.has_transcript {
                        hints.push(("t", "view transcript"));
                    } else if self.speech_unavailable.is_none()
                        && self.transcription.is_none()
                        && self
                            .current()
                            .is_some_and(|recording| recording.path.is_file())
                    {
                        hints.push(("t", "transcribe"));
                    }
                    hints.extend([
                        ("↑↓", "browse"),
                        ("e", "rename"),
                        ("d", "delete"),
                        ("a", "annotate"),
                    ]);
                }
                hints.extend([("r", "refresh library"), ("i", "import")]);
                (hints, vec![("?", "help"), ("q", "quit")])
            }
        }
    }

    fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.list_hit.clear();
        if area.width < 20 || area.height < 6 {
            return;
        }
        let mut body = area;
        if let Some(capture) = &self.capture {
            let [banner, _, rest] = Layout::vertical([
                Constraint::Length(3),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .areas(area);
            draw_banner(frame, banner, capture);
            body = rest;
            if let Some(preview) = &self.live_preview {
                let [caption, remaining] =
                    Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(body);
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("Live transcript · ", theme().accent()),
                        Span::raw(preview.as_str()),
                    ]))
                    .wrap(Wrap { trim: true }),
                    caption,
                );
                body = remaining;
            }
        } else if let Some(failure) = &self.failure {
            let height = failure_height(failure, area.width).min(area.height / 2);
            let [banner, _, rest] = Layout::vertical([
                Constraint::Length(height),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .areas(area);
            draw_failure(frame, banner, failure);
            body = rest;
        }
        if self.recordings.is_empty() {
            draw_empty(frame, body);
        } else if body.width >= SPLIT_MIN_WIDTH {
            let list_width = (body.width * 2 / 5).clamp(34, 56);
            let [list, details] =
                Layout::horizontal([Constraint::Length(list_width), Constraint::Min(0)])
                    .areas(body);
            self.draw_list(frame, list, 2);
            self.draw_details(frame, details, true);
        } else {
            let [list, details] =
                Layout::vertical([Constraint::Percentage(45), Constraint::Min(0)]).areas(body);
            self.draw_list(frame, list, 0);
            self.draw_details(frame, details, false);
        }
        if let Some(notice) = self
            .notice
            .as_ref()
            .filter(|_| self.footer_notice().is_none())
        {
            widgets::toast(frame, area, notice);
        }
        if let Some(modal) = &mut self.modal {
            self.list_hit.clear();
            Self::draw_modal(
                frame,
                area,
                modal,
                self.speech_unavailable.as_deref(),
                &mut self.list_hit,
            );
        }
    }

    fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.exit)
    }

    fn quit_state(&self) -> QuitState {
        if self.session.is_none() {
            QuitState::Ready
        } else if self.exit_after_save {
            QuitState::Finishing
        } else {
            QuitState::Confirm
        }
    }

    fn confirm_quit(&mut self) {
        self.modal = Some(Modal::Quit);
    }

    fn shutdown(&mut self) {
        if self.session.is_some() {
            self.exit_after_save = true;
            self.stop();
        } else {
            self.exit = true;
        }
    }
}

fn segment_timestamp(segment: &Segment) -> String {
    format!("{}–{} ", duration(segment.start), duration(segment.end))
}

fn transcript_text(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|segment| format!("{}{}", segment_timestamp(segment), segment.text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn list_item(recording: &Recording, active: bool, columns: usize) -> ListItem<'static> {
    let theme = theme();
    let length = short_clock(recording.duration);
    let name_width = columns.saturating_sub(2 + width(&length) + 2);
    let name = truncate(&display_name(recording), name_width);
    let fill = columns.saturating_sub(2 + width(&name) + width(&length));
    let mut meta = vec![widgets::selection_bar(active)];
    if !recording.path.exists() {
        meta.push(Span::styled("✗ missing", theme.error()));
        meta.push(Span::styled(" · ", theme.muted()));
    } else if recording.status == "partial" {
        meta.push(Span::styled("! partial", theme.warning()));
        meta.push(Span::styled(" · ", theme.muted()));
    }
    meta.push(Span::styled(
        local(&recording.recorded_at)
            .map(|date| date.format("%b %-d, %Y · %H:%M").to_string())
            .unwrap_or_else(|| recording.recorded_at.clone()),
        theme.muted(),
    ));
    ListItem::new(vec![
        Line::from(vec![
            widgets::selection_bar(active),
            Span::styled(
                name,
                if active {
                    theme.selected()
                } else {
                    Style::new()
                },
            ),
            Span::raw(" ".repeat(fill)),
            Span::styled(length, if active { Style::new() } else { theme.muted() }),
        ]),
        Line::from(meta),
        Line::default(),
    ])
}

fn detail_lines(
    recording: &Recording,
    metadata: &[(String, String)],
    columns: usize,
) -> Vec<Line<'static>> {
    let theme = theme();
    let folder = recording
        .path
        .parent()
        .map(display_path)
        .unwrap_or_default();
    let recorded = local(&recording.recorded_at)
        .map(|date| date.format("%a %b %-d %Y, %H:%M:%S").to_string())
        .unwrap_or_else(|| recording.recorded_at.clone());
    let mut recorded = vec![Span::raw(recorded)];
    if recording.date_basis != "capture" {
        recorded.push(Span::styled(
            format!("  ({})", recording.date_basis),
            theme.muted(),
        ));
    }
    let source = match recording.source.as_deref() {
        Some(source) => Span::raw(capitalize(source)),
        None => Span::styled("Unknown (imported file)", theme.muted()),
    };
    let status = match recording.status.as_str() {
        "complete" => Span::styled("✓ Complete", theme.success()),
        "partial" => Span::styled("! Partial · capture ended early", theme.warning()),
        "imported" => Span::raw("↓ Imported"),
        other => Span::raw(capitalize(other)),
    };
    let file = if recording.path.exists() {
        vec![Span::styled("✓ Available", theme.success())]
    } else {
        vec![
            Span::styled("✗ Missing", theme.error()),
            Span::styled("  metadata is kept", theme.muted()),
        ]
    };
    let mut lines = vec![
        Line::styled(truncate(&display_name(recording), columns), theme.title()),
        Line::styled(truncate_start(&folder, columns), theme.muted()),
        Line::default(),
        field("Recorded", LABEL_WIDTH, recorded),
        field(
            "Length",
            LABEL_WIDTH,
            vec![Span::raw(duration(recording.duration))],
        ),
        field(
            "Size",
            LABEL_WIDTH,
            vec![
                Span::raw(size(recording.size)),
                Span::styled(
                    format!("  {} bytes", grouped(recording.size)),
                    theme.muted(),
                ),
            ],
        ),
        field("Source", LABEL_WIDTH, vec![source]),
        field("Status", LABEL_WIDTH, vec![status]),
        field("File", LABEL_WIDTH, file),
        Line::default(),
        heading("Metadata", Some(metadata.len())),
        Line::default(),
    ];
    if recording.name.is_some() {
        lines.insert(
            1,
            Line::styled(truncate(&file_name(recording), columns), theme.muted()),
        );
    }
    if metadata.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("No annotations yet. Press ", theme.muted()),
            Span::styled("a", theme.key()),
            Span::styled(" to add one.", theme.muted()),
        ]));
    } else {
        let key_width = key_column(metadata).max(LABEL_WIDTH);
        for (key, value) in metadata {
            lines.push(field(key, key_width, vec![Span::raw(value.clone())]));
        }
    }
    lines
}

fn key_column(metadata: &[(String, String)]) -> usize {
    metadata
        .iter()
        .map(|(key, _)| width(key))
        .max()
        .unwrap_or(0)
        .min(20)
        + 2
}

fn draw_banner(frame: &mut Frame, area: Rect, capture: &Capture) {
    let theme = theme();
    let border = if capture.phase == Phase::Recording {
        theme.recording()
    } else {
        theme.warning()
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border)
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let columns = usize::from(inner.width);
    let mut spans = match capture.phase {
        Phase::Recording => vec![
            Span::styled("● REC", theme.recording()),
            Span::raw("  "),
            Span::styled(clock(capture.elapsed.as_secs_f64()), theme.title()),
            Span::raw("   "),
            Span::raw(capitalize(&capture.source.to_string())),
        ],
        Phase::Starting => vec![
            Span::styled("◌ Starting", theme.warning().bold()),
            Span::raw("  "),
            Span::styled(
                "Waiting for capture. Respond to any macOS permission prompt.",
                theme.muted(),
            ),
        ],
        Phase::Stopping => vec![
            Span::styled("■ Saving", theme.warning().bold()),
            Span::raw("  "),
            Span::styled("Stopping capture and finalizing the WAV…", theme.muted()),
        ],
    };
    let right = if capture.phase == Phase::Recording {
        Line::from(vec![
            Span::styled("s", theme.key()),
            Span::styled(" stop", theme.muted()),
        ])
    } else {
        Line::default()
    };
    if let (Phase::Recording, Some(path)) = (capture.phase, &capture.path) {
        let used: usize = spans.iter().map(|span| span.width()).sum::<usize>() + 5;
        let room = columns.saturating_sub(used + right.width() + 2);
        if room > 8 {
            spans.push(Span::styled("  →  ", theme.muted()));
            spans.push(Span::styled(
                truncate_start(&display_path(path), room),
                theme.muted(),
            ));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
    frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), inner);
}

/// Inner text width of a banner drawn across `width` columns.
fn banner_columns(width: u16) -> usize {
    usize::from(width.saturating_sub(4).max(1))
}

fn failure_height(failure: &Failure, width: u16) -> u16 {
    let rows = widgets::width(&failure.message)
        .div_ceil(banner_columns(width))
        .clamp(1, 4);
    rows as u16 + 3
}

fn draw_failure(frame: &mut Frame, area: Rect, failure: &Failure) {
    let theme = theme();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.error().bold())
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [title, message] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(inner);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ✗ RECORDING FAILED ", theme.badge(Tone::Error)),
            Span::raw("   "),
            Span::styled(capitalize(&failure.source.to_string()), theme.muted()),
        ])),
        title,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("n", theme.key()),
            Span::styled(" try again   ", theme.muted()),
            Span::styled("x", theme.key()),
            Span::styled(" dismiss", theme.muted()),
        ]))
        .alignment(Alignment::Right),
        title,
    );
    frame.render_widget(
        Paragraph::new(failure.message.clone())
            .style(theme.error())
            .wrap(Wrap { trim: false }),
        message,
    );
}

fn draw_empty(frame: &mut Frame, area: Rect) {
    let theme = theme();
    let action = |key: &'static str, label: &'static str| {
        Line::from(vec![
            Span::styled(format!("{key:<4}"), theme.key()),
            Span::raw(label),
        ])
    };
    let lines = vec![
        Line::styled("No recordings yet", theme.title()),
        Line::default(),
        Line::styled(
            "Recordings you capture or import will appear here.",
            theme.muted(),
        ),
        Line::default(),
        action("n", "Start a recording"),
        action("i", "Import a WAV file"),
        action("r", "Refresh library"),
    ];
    let height = lines.len() as u16;
    let rect = widgets::centered(area, 52, height);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), rect);
}

fn help_lines() -> Vec<Line<'static>> {
    let theme = theme();
    let row = |key: &'static str, label: &'static str| {
        Line::from(vec![
            Span::styled(format!("{key:<16}"), theme.key()),
            Span::raw(label),
        ])
    };
    vec![
        heading("Library", None),
        row("↑↓  j k", "Select a recording"),
        row("Home End  g G", "First / last recording"),
        row("PgUp PgDn", "Scroll details"),
        row("i", "Import a WAV by path"),
        row("r", "Refresh library"),
        row("t", "Transcribe or view selected recording"),
        row("c", "Copy the full transcript while viewing it"),
        row("p", "Copy the transcript note without timestamps"),
        row("e", "Rename selected recording"),
        row("d  Delete", "Move selected recording to Trash"),
        Line::default(),
        heading("Recording", None),
        row("n", "New recording (choose sources)"),
        row("t", "Toggle live transcription in source picker"),
        row("s", "Stop and finalize the WAV"),
        Line::default(),
        heading("Metadata", None),
        row("a", "Add or update a key/value pair"),
        Line::default(),
        heading("General", None),
        row("Tab", "Next feature"),
        row("?", "This help"),
        row("Esc", "Close a dialog"),
        row("q  ^C", "Quit (asks first while recording)"),
    ]
}

fn expand_home(value: &str) -> PathBuf {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(value)
}

fn file_name(recording: &Recording) -> String {
    recording
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn display_name(recording: &Recording) -> String {
    recording
        .name
        .clone()
        .unwrap_or_else(|| file_name(recording))
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        "recording"
    } else {
        "recordings"
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn local(date: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(date)
        .ok()
        .map(|date| date.with_timezone(&Local))
}

fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GiB", bytes / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024.0 * 1024.0 {
        format!("{:.2} MiB", bytes / (1024.0 * 1024.0))
    } else if bytes >= 1024.0 {
        format!("{:.1} KiB", bytes / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Full precision length: `HH:MM:SS.mmm`.
fn duration(seconds: f64) -> String {
    let milliseconds = (seconds.max(0.0) * 1000.0).round() as u64;
    let total = milliseconds / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        total / 3600,
        total / 60 % 60,
        total % 60,
        milliseconds % 1000
    )
}

/// Running clock: `HH:MM:SS`.
fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        total / 60 % 60,
        total % 60
    )
}

/// Compact list length: `0:07`, `25:20`, `1:02:03`.
fn short_clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    if total >= 3600 {
        format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60)
    } else {
        format!("{}:{:02}", total / 60, total % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use std::{
        sync::atomic::Ordering,
        thread,
        time::{Duration, Instant},
    };

    fn tab() -> (tempfile::TempDir, RecordingTab) {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::open_for_tests(&dir.path().join("sensei.db")).unwrap();
        let mut tab = RecordingTab::with_catalog(catalog);
        tab.detect_mic = || Mic::Available("Test Mic".into());
        tab.start_session = |_| Session::spawn(|_, _| Ok(()));
        (dir, tab)
    }
    fn press(tab: &mut RecordingTab, code: KeyCode) {
        tab.key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
    }
    fn type_text(tab: &mut RecordingTab, text: &str) {
        for ch in text.chars() {
            press(tab, KeyCode::Char(ch));
        }
    }
    fn finish(tab: &mut RecordingTab) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while tab.session.is_some() {
            assert!(Instant::now() < deadline, "capture worker did not finish");
            tab.tick().unwrap();
            thread::yield_now();
        }
    }
    fn import(tab: &mut RecordingTab, path: &std::path::Path) {
        let mut writer = hound::WavWriter::create(
            path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(0_i16).unwrap();
        writer.finalize().unwrap();
        press(tab, KeyCode::Char('i'));
        type_text(tab, path.to_str().unwrap());
        press(tab, KeyCode::Enter);
    }
    fn snapshot(tab: &mut RecordingTab, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| tab.draw(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let mut line = String::new();
                let mut x = 0;
                while x < width {
                    let symbol = buffer[(x, y)].symbol();
                    line.push_str(symbol);
                    // Wide glyphs occupy continuation cells that are not printed.
                    x += widgets::width(symbol).max(1) as u16;
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn import_annotation_update_and_selection() {
        let (dir, mut tab) = tab();
        import(&mut tab, &dir.path().join("first.wav"));
        assert_eq!(tab.notice.as_ref().unwrap().tone, Tone::Success);
        let first_id = tab.current().unwrap().id;
        press(&mut tab, KeyCode::Char('a'));
        type_text(&mut tab, "project");
        press(&mut tab, KeyCode::Tab);
        type_text(&mut tab, "one");
        press(&mut tab, KeyCode::Enter);
        assert_eq!(tab.metadata, vec![("project".into(), "one".into())]);
        press(&mut tab, KeyCode::Char('m'));
        assert!(!tab.has_modal());
        assert!(!tab.hints().0.iter().any(|(key, _)| *key == "m"));
        assert!(tab.hints().0.contains(&("r", "refresh library")));
        press(&mut tab, KeyCode::Char('a'));
        type_text(&mut tab, "project");
        press(&mut tab, KeyCode::Enter);
        type_text(&mut tab, "oné");
        press(&mut tab, KeyCode::Enter);
        assert_eq!(tab.metadata[0].1, "oné");
        import(&mut tab, &dir.path().join("second.wav"));
        assert!(tab.metadata.is_empty());
        press(&mut tab, KeyCode::Down);
        assert_eq!(tab.current().unwrap().id, first_id);
        assert_eq!(tab.metadata[0].1, "oné");
        tab.refresh(false).unwrap();
        assert_eq!(tab.current().unwrap().id, first_id);
        std::fs::remove_file(dir.path().join("first.wav")).unwrap();
        let screen = snapshot(&mut tab, 120, 30);
        assert!(screen.contains("✗ missing"), "{screen}");
        assert!(screen.contains("METADATA  1"), "{screen}");
        assert!(screen.contains("project"), "{screen}");
    }

    #[test]
    fn clicking_a_recording_updates_details_and_does_not_click_through_dialogs() {
        let (dir, mut tab) = tab();
        import(&mut tab, &dir.path().join("first.wav"));
        let first = tab.current().unwrap().id;
        tab.catalog.set_metadata(first, "project", "one").unwrap();
        import(&mut tab, &dir.path().join("second.wav"));
        let second = tab.current().unwrap().id;

        // The second line of the second visible row belongs to the first WAV.
        let position = Position::new(3, 6);
        press(&mut tab, KeyCode::Char('i'));
        snapshot(&mut tab, 120, 30);
        tab.click(position).unwrap();
        assert_eq!(tab.current().unwrap().id, second);
        assert!(tab.has_modal());

        press(&mut tab, KeyCode::Esc);
        snapshot(&mut tab, 120, 30);
        tab.click(position).unwrap();
        assert_eq!(tab.current().unwrap().id, first);
        assert_eq!(tab.metadata, vec![("project".into(), "one".into())]);
    }

    #[test]
    fn names_are_display_only_and_can_be_cleared() {
        let (dir, mut tab) = tab();
        let path = dir.path().join("original.wav");
        import(&mut tab, &path);
        let id = tab.current().unwrap().id;
        press(&mut tab, KeyCode::Char('e'));
        type_text(&mut tab, "  Weekly 项目  ");
        press(&mut tab, KeyCode::Enter);
        assert_eq!(tab.current().unwrap().name.as_deref(), Some("Weekly 项目"));
        let screen = snapshot(&mut tab, 120, 30);
        assert!(screen.matches("Weekly 项目").count() >= 2, "{screen}");
        assert!(screen.contains("original.wav"), "{screen}");
        assert!(path.exists());
        tab.refresh(false).unwrap();
        assert_eq!(tab.current().unwrap().id, id);
        press(&mut tab, KeyCode::Char('e'));
        type_text(&mut tab, "cancelled");
        press(&mut tab, KeyCode::Esc);
        assert_eq!(tab.current().unwrap().name.as_deref(), Some("Weekly 项目"));
        press(&mut tab, KeyCode::Char('e'));
        tab.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL))
            .unwrap();
        press(&mut tab, KeyCode::Enter);
        assert_eq!(tab.current().unwrap().name, None);
    }

    #[test]
    fn new_recording_passes_optional_name_to_capture() {
        let (_dir, mut tab) = tab();
        tab.start_session = |args| {
            assert_eq!(args.name.as_deref(), Some("Session 123 项目"));
            assert_eq!(args.source, Source::System);
            assert!(args.output.is_none());
            assert!(!args.live_transcription);
            Session::spawn(|_, _| Ok(()))
        };
        press(&mut tab, KeyCode::Char('n'));
        press(&mut tab, KeyCode::Down);
        press(&mut tab, KeyCode::Tab);
        type_text(&mut tab, "Session 123 项目");
        assert!(snapshot(&mut tab, 100, 30).contains("Session 123 项目"));
        press(&mut tab, KeyCode::Enter);
        finish(&mut tab);
    }

    #[test]
    fn live_toggle_requires_apple_speech_and_resets_for_each_recording() {
        let (_dir, mut tab) = tab();
        tab.speech_unavailable = Some("Unsupported test device".into());
        press(&mut tab, KeyCode::Char('n'));
        press(&mut tab, KeyCode::Char('t'));
        assert!(snapshot(&mut tab, 100, 30).contains("Live transcription disabled"));
        assert!(matches!(
            tab.modal,
            Some(Modal::Source {
                live_transcription: false,
                ..
            })
        ));
        tab.speech_unavailable = None;
        press(&mut tab, KeyCode::Char('t'));
        assert!(snapshot(&mut tab, 100, 30).contains("Live transcription: On"));
        tab.start_session = |args| {
            assert!(args.live_transcription);
            Session::spawn(|_, _| Ok(()))
        };
        press(&mut tab, KeyCode::Enter);
        finish(&mut tab);
        press(&mut tab, KeyCode::Char('n'));
        assert!(snapshot(&mut tab, 100, 30).contains("Live transcription: Off"));
    }

    #[test]
    fn saved_transcript_can_be_read_without_apple_speech_or_the_wav() {
        let (dir, mut tab) = tab();
        let path = dir.path().join("saved.wav");
        import(&mut tab, &path);
        let id = tab.current().unwrap().id;
        tab.catalog
            .save_transcript(
                id,
                &[Segment {
                    start: 1.0,
                    end: 3.0,
                    text: "Saved in the catalog.".into(),
                }],
            )
            .unwrap();
        std::fs::remove_file(path).unwrap();
        tab.refresh(false).unwrap();
        press(&mut tab, KeyCode::Char('t'));
        assert!(matches!(tab.modal, Some(Modal::Transcript { .. })));
        assert!(
            snapshot(&mut tab, 100, 30).contains("00:00:01.000–00:00:03.000 Saved in the catalog.")
        );
        assert!(tab.hints().0.contains(&("p", "copy plain text")));
        assert!(tab.transcription.is_none());
    }

    #[test]
    fn transcript_copy_text_preserves_timestamps_and_multiline_unicode() {
        let segments = [
            Segment {
                start: 1.0,
                end: 3.0,
                text: "First line\nالعربية 🎙️".into(),
            },
            Segment {
                start: 4.0,
                end: 5.0,
                text: "Last line".into(),
            },
        ];
        assert_eq!(
            transcript_text(&segments),
            "00:00:01.000–00:00:03.000 First line\nالعربية 🎙️\n00:00:04.000–00:00:05.000 Last line"
        );
    }

    #[test]
    fn deletion_confirms_preserves_failures_and_removes_metadata() {
        let (dir, mut tab) = tab();
        let path = dir.path().join("delete.wav");
        import(&mut tab, &path);
        let id = tab.current().unwrap().id;
        tab.catalog.set_metadata(id, "notes", "test").unwrap();
        tab.load_metadata().unwrap();
        tab.trash = |_| anyhow::bail!("Trash unavailable");
        for cancel in [KeyCode::Esc, KeyCode::Char('n')] {
            press(&mut tab, KeyCode::Char('d'));
            press(&mut tab, cancel);
            assert!(path.exists());
            assert_eq!(tab.recordings.len(), 1);
        }
        press(&mut tab, KeyCode::Delete);
        press(&mut tab, KeyCode::Enter);
        assert!(tab.has_modal());
        press(&mut tab, KeyCode::Char('y'));
        assert!(tab.has_modal());
        assert_eq!(tab.notice.as_ref().unwrap().tone, Tone::Error);
        assert!(path.exists());
        assert_eq!(tab.metadata.len(), 1);
        tab.trash = |path| {
            std::fs::rename(path, path.with_extension("trashed"))?;
            Ok(())
        };
        press(&mut tab, KeyCode::Char('y'));
        assert!(!tab.has_modal());
        assert!(!path.exists());
        assert!(path.with_extension("trashed").exists());
        assert!(tab.recordings.is_empty());
        assert!(tab.catalog.metadata(id).unwrap().is_empty());
        import(&mut tab, &path);
        std::fs::remove_file(&path).unwrap();
        tab.trash = |_| panic!("missing files must not be trashed");
        press(&mut tab, KeyCode::Char('d'));
        press(&mut tab, KeyCode::Char('y'));
        assert!(tab.recordings.is_empty());
    }

    #[test]
    fn active_recording_cannot_be_deleted_even_after_confirmation() {
        let (dir, mut tab) = tab();
        let path = dir.path().join("active.wav");
        import(&mut tab, &path);
        press(&mut tab, KeyCode::Char('d'));
        tab.capture = Some(Capture {
            phase: Phase::Recording,
            source: Source::System,
            path: Some(path.clone()),
            elapsed: Duration::ZERO,
        });
        tab.trash = |_| panic!("active files must not be trashed");
        press(&mut tab, KeyCode::Char('y'));
        assert!(path.exists());
        assert_eq!(tab.recordings.len(), 1);
        press(&mut tab, KeyCode::Esc);
        press(&mut tab, KeyCode::Char('d'));
        assert!(!tab.has_modal());
        assert_eq!(tab.notice.as_ref().unwrap().tone, Tone::Warning);
    }

    #[test]
    fn import_failure_keeps_dialog_open_with_error() {
        let (dir, mut tab) = tab();
        press(&mut tab, KeyCode::Char('i'));
        type_text(&mut tab, dir.path().join("nope.wav").to_str().unwrap());
        press(&mut tab, KeyCode::Enter);
        assert!(matches!(tab.modal, Some(Modal::Import(_))));
        assert_eq!(tab.notice.as_ref().unwrap().tone, Tone::Error);
    }

    #[test]
    fn quit_cancels_or_waits_for_capture_and_handles_completion_race() {
        let (_dir, mut tab) = tab();
        tab.session = Some(Session::spawn(|stop, _| {
            while !stop.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            Ok(())
        }));
        tab.request_quit();
        assert!(matches!(tab.modal, Some(Modal::Quit)));
        press(&mut tab, KeyCode::Esc);
        assert!(tab.session.is_some());
        assert!(!tab.exit_after_save);
        tab.request_quit();
        press(&mut tab, KeyCode::Char('y'));
        finish(&mut tab);
        assert!(tab.take_quit_request());

        let (_dir, mut tab) = self::tab();
        tab.session = Some(Session::spawn(|_, _| Ok(())));
        tab.request_quit();
        finish(&mut tab);
        assert!(!tab.has_modal());
        assert!(!tab.take_quit_request());
        tab.request_quit();
        assert!(tab.take_quit_request());
    }

    #[test]
    fn capture_failures_and_warnings_stay_visible() {
        for warning in [false, true] {
            let (_dir, mut tab) = tab();
            tab.session = Some(Session::spawn(move |_, mut emit| {
                emit(Event::Saved {
                    path: "fixture.wav".into(),
                    elapsed: Duration::from_secs(3),
                    partial: false,
                });
                if warning {
                    emit(Event::Warning("catalog failure".into()));
                    Ok(())
                } else {
                    anyhow::bail!("permission denied")
                }
            }));
            tab.exit_after_save = true;
            finish(&mut tab);
            assert!(!tab.take_quit_request());
            let notice = tab.notice.as_ref().unwrap();
            assert!(notice.text.contains("fixture.wav"), "{}", notice.text);
            if warning {
                assert_eq!(notice.tone, Tone::Warning);
                assert!(tab.failure.is_none());
            } else {
                assert_eq!(tab.failure.as_ref().unwrap().message, "permission denied");
            }
        }
    }

    #[test]
    fn immediate_capture_failure_shows_a_persistent_banner() {
        let (_dir, mut tab) = tab();
        tab.capture = Some(Capture {
            phase: Phase::Starting,
            source: Source::Both,
            path: None,
            elapsed: Duration::ZERO,
        });
        tab.session = Some(Session::spawn(|_, _| {
            anyhow::bail!("No default microphone is available")
        }));
        finish(&mut tab);
        let screen = snapshot(&mut tab, 100, 24);
        assert!(screen.contains("✗ RECORDING FAILED"), "{screen}");
        assert!(screen.contains("System + microphone"), "{screen}");
        assert!(
            screen.contains("No default microphone is available"),
            "{screen}"
        );
        assert_eq!(tab.status().spans[0].content, "✗ recording failed");
        assert_eq!(tab.hints().0[0], ("n", "try again"));
        // Browsing keeps the failure visible.
        press(&mut tab, KeyCode::Down);
        tab.tick().unwrap();
        assert!(tab.failure.is_some());
        // Esc dismisses the failure first instead of quitting.
        press(&mut tab, KeyCode::Esc);
        assert!(tab.failure.is_none());
        assert!(!tab.take_quit_request());
        assert!(!snapshot(&mut tab, 100, 24).contains("RECORDING FAILED"));
        // Starting a new recording also replaces the failure.
        tab.failure = Some(Failure {
            source: Source::Mic,
            message: "x".repeat(400),
        });
        snapshot(&mut tab, 60, 16);
        tab.start(Source::System, String::new(), false);
        assert!(tab.failure.is_none());
    }

    #[test]
    fn success_toasts_expire_but_errors_stay() {
        let (_dir, mut tab) = tab();
        tab.notify(Tone::Success, "Metadata saved");
        assert!(snapshot(&mut tab, 100, 24).contains("✓ Metadata saved"));
        tab.notice.as_mut().unwrap().shown -= widgets::TOAST_TTL;
        tab.tick().unwrap();
        assert!(tab.notice.is_none());
        tab.notify(Tone::Error, "Import failed");
        tab.notice.as_mut().unwrap().shown -= widgets::TOAST_TTL * 10;
        tab.tick().unwrap();
        assert!(tab.notice.is_some());
        // Errors render in the footer, not as a toast in the body.
        assert!(!snapshot(&mut tab, 100, 24).contains("Import failed"));
    }

    #[test]
    fn capture_banner_tracks_phases() {
        let (_dir, mut tab) = tab();
        tab.session = Some(Session::spawn(|stop, mut emit| {
            emit(Event::Started {
                path: "/tmp/sensei-fixture.wav".into(),
                source: Source::System,
                limit: Duration::from_secs(60),
            });
            emit(Event::Progress(Duration::from_secs(83)));
            while !stop.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_millis(1));
            }
            Ok(())
        }));
        tab.capture = Some(Capture {
            phase: Phase::Starting,
            source: Source::Both,
            path: None,
            elapsed: Duration::ZERO,
        });
        assert!(snapshot(&mut tab, 100, 24).contains("◌ Starting"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while tab.capture.as_ref().unwrap().elapsed.is_zero() {
            assert!(Instant::now() < deadline);
            tab.tick().unwrap();
            thread::yield_now();
        }
        let screen = snapshot(&mut tab, 100, 24);
        assert!(screen.contains("● REC  00:01:23   System"), "{screen}");
        assert!(screen.contains("sensei-fixture.wav"), "{screen}");
        assert_eq!(tab.hints().0[0], ("s", "stop recording"));
        press(&mut tab, KeyCode::Char('s'));
        assert!(snapshot(&mut tab, 100, 24).contains("■ Saving"));
        finish(&mut tab);
        assert!(tab.capture.is_none());
        assert_eq!(tab.hints().0[0], ("n", "new recording"));
    }

    #[test]
    fn source_dialog_quick_start_and_help() {
        let (_dir, mut tab) = tab();
        press(&mut tab, KeyCode::Char('?'));
        let help = snapshot(&mut tab, 100, 30);
        assert!(help.contains("Keyboard shortcuts"), "{help}");
        assert!(help.contains("Refresh library"), "{help}");
        assert!(help.contains("Add or update a key/value pair"), "{help}");
        assert!(!help.contains("Manage:"), "{help}");
        press(&mut tab, KeyCode::Char('x'));
        assert!(!tab.has_modal());
        press(&mut tab, KeyCode::Char('n'));
        press(&mut tab, KeyCode::Up);
        assert!(matches!(tab.modal, Some(Modal::Source { index: 2, .. })));
        let screen = snapshot(&mut tab, 100, 30);
        assert!(screen.contains("● 3 Microphone"), "{screen}");
        assert!(screen.contains("Uses Test Mic"), "{screen}");
    }

    #[test]
    fn missing_microphone_defaults_to_system_and_blocks_mic_sources() {
        let (_dir, mut tab) = tab();
        tab.detect_mic = || Mic::Missing;
        press(&mut tab, KeyCode::Char('n'));
        assert!(matches!(tab.modal, Some(Modal::Source { index: 1, .. })));
        let screen = snapshot(&mut tab, 100, 30);
        assert!(screen.contains("● 2 System audio"), "{screen}");
        assert_eq!(screen.matches("✗ No microphone detected").count(), 2);
        for key in [KeyCode::Char('1'), KeyCode::Char('3')] {
            press(&mut tab, key);
            assert!(tab.session.is_none());
            assert!(tab.has_modal());
            assert_eq!(tab.notice.as_ref().unwrap().tone, Tone::Warning);
        }
        assert!(matches!(tab.modal, Some(Modal::Source { index: 2, .. })));
        press(&mut tab, KeyCode::Up);
        press(&mut tab, KeyCode::Enter);
        assert!(!tab.has_modal());
        assert_eq!(tab.capture.as_ref().unwrap().source, Source::System);
    }

    #[test]
    fn empty_small_and_modal_layouts_render_safely() {
        let (dir, mut tab) = tab();
        assert!(snapshot(&mut tab, 120, 30).contains("No recordings yet"));
        for (width, height) in [(1, 1), (40, 8), (48, 14), (60, 16), (80, 24), (120, 40)] {
            snapshot(&mut tab, width, height);
            for modal in [
                Modal::Source {
                    index: 1,
                    mic: Mic::Missing,
                    name: "项目".repeat(80).into(),
                    name_focus: true,
                    live_transcription: false,
                },
                Modal::Rename {
                    id: 0,
                    value: "é".repeat(100).into(),
                },
                Modal::Delete {
                    id: 0,
                    path: "/tmp/test.wav".into(),
                    name: "Name".repeat(80),
                },
                Modal::Help,
                Modal::Quit,
                Modal::Import("~/".repeat(60).into()),
                Modal::Edit {
                    id: 0,
                    key: "项目".repeat(80).into(),
                    value: "é".repeat(100).into(),
                    value_focus: true,
                },
            ] {
                tab.modal = Some(modal);
                snapshot(&mut tab, width, height);
            }
            tab.modal = None;
        }
        import(
            &mut tab,
            &dir.path()
                .join("项目-👩‍💻-très-long-recording-name-for-layout.wav"),
        );
        tab.catalog
            .set_metadata(tab.current().unwrap().id, "notes", &"long ".repeat(200))
            .unwrap();
        tab.load_metadata().unwrap();
        for (width, height) in [(20, 6), (60, 16), (83, 24), (84, 24), (200, 60)] {
            let screen = snapshot(&mut tab, width, height);
            if width >= 60 {
                assert!(screen.contains("RECORDINGS"), "{screen}");
            }
        }
        tab.scroll = u16::MAX;
        snapshot(&mut tab, 80, 24);
        assert!(tab.scroll < u16::MAX);
        assert_eq!(duration(59.9999), "00:01:00.000");
        assert_eq!(short_clock(7.0), "0:07");
        assert_eq!(short_clock(3723.0), "1:02:03");
        assert_eq!(grouped(2656044), "2,656,044");
        assert_eq!(size(2656044), "2.53 MiB");
    }
}
