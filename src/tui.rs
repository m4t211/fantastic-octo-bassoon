//! Interfaz de terminal a pantalla completa (estilo lazygit/OpenCode).
//!
//! Se abre ejecutando `sello` sin argumentos dentro de un repositorio.
//! Muestra el historial a la izquierda, los archivos del commit
//! seleccionado arriba a la derecha y una vista previa debajo.

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Cell, Clear, HighlightSpacing, Padding, Paragraph, Row, Table, TableState,
    Wrap,
};
use ratatui::{DefaultTerminal, Frame};

use crate::repo::{self, Entry, Repo, Status};

// ---------------------------------------------------------------------------
// Paleta (fondo oscuro, acentos teal/ámbar)
// ---------------------------------------------------------------------------

const BG: Color = Color::Rgb(10, 12, 17);
const PANEL: Color = Color::Rgb(16, 20, 27);
const BORDER: Color = Color::Rgb(46, 54, 68);
const ACCENT: Color = Color::Rgb(94, 210, 200);
const TEXT: Color = Color::Rgb(205, 214, 224);
const MUTED: Color = Color::Rgb(112, 122, 138);
const GREEN: Color = Color::Rgb(126, 231, 135);
const YELLOW: Color = Color::Rgb(240, 200, 120);
const RED: Color = Color::Rgb(255, 120, 130);
const PURPLE: Color = Color::Rgb(190, 160, 255);
const SELECT_BG: Color = Color::Rgb(30, 60, 66);

const PREVIEW_LIMIT: usize = 256 * 1024;
const PREVIEW_MAX_LINES: usize = 4000;

fn select_style() -> Style {
    Style::new()
        .bg(SELECT_BG)
        .fg(Color::White)
        .add_modifier(Modifier::BOLD)
}

fn panel_block(focused: bool, title: Line<'static>) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { ACCENT } else { BORDER }))
        .style(Style::new().bg(PANEL))
        .title(title)
        .padding(Padding::horizontal(1))
}

// ---------------------------------------------------------------------------
// Entrada pública
// ---------------------------------------------------------------------------

/// Abre la interfaz sobre el repositorio que contiene el directorio actual.
pub fn run() -> Result<(), String> {
    let cwd = std::env::current_dir()
        .map_err(|err| format!("no se pudo obtener el directorio actual: {}", err))?;
    let repo = Repo::open(&cwd)?;
    let mut app = App::new(repo)?;

    let mut terminal = ratatui::init();
    let result = app.event_loop(&mut terminal);
    ratatui::restore();
    result
}

// ---------------------------------------------------------------------------
// Estado
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    History,
    Files,
    Preview,
}

impl Focus {
    fn next(self) -> Self {
        match self {
            Focus::History => Focus::Files,
            Focus::Files => Focus::Preview,
            Focus::Preview => Focus::History,
        }
    }

    fn previous(self) -> Self {
        match self {
            Focus::History => Focus::Preview,
            Focus::Files => Focus::History,
            Focus::Preview => Focus::Files,
        }
    }
}

#[derive(Clone)]
enum Mode {
    Normal,
    Help,
    Commit {
        input: String,
        error: Option<String>,
    },
    Confirm {
        prompt: String,
        action: ConfirmAction,
    },
}

#[derive(Clone)]
enum ConfirmAction {
    RestoreCommit { id: String },
    RestoreFile { id: String, path: String },
    DiscardFile { head: String, path: String },
    RemoveFile { path: String },
}

#[derive(Clone)]
enum Source {
    Working,
    Blob { blob: String },
    Missing,
}

#[derive(Clone)]
struct FileRow {
    path: String,
    marker: char,
    size: u64,
    source: Source,
}

struct Preview {
    path: String,
    marker: char,
    note: String,
    text: Text<'static>,
    line_count: usize,
    is_message: bool,
}

impl Preview {
    fn message(text: impl Into<String>) -> Self {
        Self {
            path: String::new(),
            marker: ' ',
            note: String::new(),
            text: Text::from(text.into()),
            line_count: 1,
            is_message: true,
        }
    }
}

#[derive(Clone, Copy)]
enum ToastKind {
    Info,
    Error,
}

struct Toast {
    text: String,
    kind: ToastKind,
    at: Instant,
}

struct App {
    repo: Repo,
    commits: Vec<repo::Commit>,
    working: Vec<Entry>,
    status: Status,
    history_state: TableState,
    files_state: TableState,
    focus: Focus,
    mode: Mode,
    toast: Option<Toast>,
    preview: Preview,
    preview_scroll: u16,
}

impl App {
    fn new(repo: Repo) -> Result<Self, String> {
        let mut app = App {
            repo,
            commits: Vec::new(),
            working: Vec::new(),
            status: Status::default(),
            history_state: TableState::default().with_selected(Some(0)),
            files_state: TableState::default().with_selected(Some(0)),
            focus: Focus::History,
            mode: Mode::Normal,
            toast: None,
            preview: Preview::message("Cargando…"),
            preview_scroll: 0,
        };
        app.reload()?;
        if app.dirty_count() == 0 && !app.commits.is_empty() {
            app.history_state.select(Some(1));
            app.files_state.select(Some(0));
            app.sync_preview();
        }
        Ok(app)
    }

    fn dirty_count(&self) -> usize {
        self.status.added.len() + self.status.modified.len() + self.status.deleted.len()
    }

    fn reload(&mut self) -> Result<(), String> {
        self.commits = self.repo.history(usize::MAX)?;
        self.working = self.repo.scan()?;
        self.status = self.repo.status_from_entries(&self.working)?;
        self.clamp_history();
        self.clamp_files();
        self.sync_preview();
        Ok(())
    }

    // -- selección ---------------------------------------------------------

    fn history_len(&self) -> usize {
        1 + self.commits.len()
    }

    fn selected_history_row(&self) -> usize {
        self.history_state
            .selected()
            .unwrap_or(0)
            .min(self.history_len().saturating_sub(1))
    }

    fn selected_commit(&self) -> Option<&repo::Commit> {
        let row = self.selected_history_row();
        if row == 0 {
            None
        } else {
            self.commits.get(row - 1)
        }
    }

    fn clamp_history(&mut self) {
        let last = self.history_len().saturating_sub(1);
        let selected = self.history_state.selected().unwrap_or(0).min(last);
        self.history_state.select(Some(selected));
    }

    fn clamp_files(&mut self) {
        let len = self.file_rows().len();
        if len == 0 {
            self.files_state.select(None);
        } else {
            let selected = self.files_state.selected().unwrap_or(0).min(len - 1);
            self.files_state.select(Some(selected));
        }
    }

    fn select_file_path(&mut self, path: &str) {
        let rows = self.file_rows();
        if let Some(index) = rows.iter().position(|row| row.path == path) {
            self.files_state.select(Some(index));
        }
    }

    /// Filas del panel de archivos: cambios pendientes o contenido del commit.
    fn file_rows(&self) -> Vec<FileRow> {
        let row = self.selected_history_row();
        if row == 0 {
            let working: HashMap<&str, &Entry> = self
                .working
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect();
            let head_entries: HashMap<&str, &Entry> = self
                .commits
                .first()
                .map(|commit| {
                    commit
                        .entries
                        .iter()
                        .map(|entry| (entry.path.as_str(), entry))
                        .collect()
                })
                .unwrap_or_default();

            let mut rows = Vec::new();
            for path in &self.status.added {
                let size = working
                    .get(path.as_str())
                    .map(|entry| entry.size)
                    .unwrap_or(0);
                rows.push(FileRow {
                    path: path.clone(),
                    marker: 'A',
                    size,
                    source: Source::Working,
                });
            }
            for path in &self.status.modified {
                let size = working
                    .get(path.as_str())
                    .map(|entry| entry.size)
                    .unwrap_or(0);
                rows.push(FileRow {
                    path: path.clone(),
                    marker: 'M',
                    size,
                    source: Source::Working,
                });
            }
            for path in &self.status.deleted {
                let entry = head_entries.get(path.as_str());
                let size = entry.map(|entry| entry.size).unwrap_or(0);
                let source = entry
                    .map(|entry| Source::Blob {
                        blob: entry.blob.clone(),
                    })
                    .unwrap_or(Source::Missing);
                rows.push(FileRow {
                    path: path.clone(),
                    marker: 'D',
                    size,
                    source,
                });
            }
            rows
        } else {
            let commit = match self.commits.get(row - 1) {
                Some(commit) => commit,
                None => return Vec::new(),
            };
            let parent_entries: HashMap<&str, &Entry> = commit
                .parent
                .as_ref()
                .and_then(|parent| {
                    self.commits
                        .iter()
                        .find(|candidate| &candidate.id == parent)
                })
                .map(|parent| {
                    parent
                        .entries
                        .iter()
                        .map(|entry| (entry.path.as_str(), entry))
                        .collect()
                })
                .unwrap_or_default();

            commit
                .entries
                .iter()
                .map(|entry| {
                    let marker = match parent_entries.get(entry.path.as_str()) {
                        None => 'A',
                        Some(old) if old.blob != entry.blob || old.mode != entry.mode => 'M',
                        Some(_) => ' ',
                    };
                    FileRow {
                        path: entry.path.clone(),
                        marker,
                        size: entry.size,
                        source: Source::Blob {
                            blob: entry.blob.clone(),
                        },
                    }
                })
                .collect()
        }
    }

    fn selected_file(&self) -> Option<FileRow> {
        let rows = self.file_rows();
        let index = self.files_state.selected()?;
        rows.get(index).cloned()
    }

    // -- vista previa ------------------------------------------------------

    fn sync_preview(&mut self) {
        self.preview_scroll = 0;
        let Some(row) = self.selected_file() else {
            self.preview = if self.commits.is_empty() {
                Preview::message("Todavía no hay commits. Pulsa c para crear el primero.")
            } else {
                Preview::message("Selecciona un archivo para verlo.")
            };
            return;
        };
        self.preview = self.build_preview(&row);
    }

    fn build_preview(&self, row: &FileRow) -> Preview {
        let data = match &row.source {
            Source::Working => {
                fs::read(self.repo.root.join(&row.path)).map_err(|err| err.to_string())
            }
            Source::Blob { blob } => self.repo.read_object(blob),
            Source::Missing => {
                return Preview::message(format!("{} no está en este commit.", row.path))
            }
        };

        let mut data = match data {
            Ok(data) => data,
            Err(err) => return Preview::message(format!("No se pudo leer {}: {}", row.path, err)),
        };

        let truncated = data.len() > PREVIEW_LIMIT;
        if truncated {
            data.truncate(PREVIEW_LIMIT);
        }

        match String::from_utf8(data) {
            Ok(text) => {
                let total_lines = text.lines().count();
                let mut lines: Vec<Line<'static>> = text
                    .lines()
                    .take(PREVIEW_MAX_LINES)
                    .map(|line| Line::from(line.replace('\t', "    ")))
                    .collect();
                if lines.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "(archivo vacío)",
                        Style::new().fg(MUTED).add_modifier(Modifier::ITALIC),
                    )));
                }
                let mut note = human_size(row.size);
                if truncated {
                    note.push_str(" · vista truncada");
                }
                if total_lines > PREVIEW_MAX_LINES {
                    note.push_str(&format!(" · {} líneas", total_lines));
                }
                let line_count = lines.len();
                Preview {
                    path: row.path.clone(),
                    marker: row.marker,
                    note,
                    text: Text::from(lines),
                    line_count,
                    is_message: false,
                }
            }
            Err(_) => Preview {
                path: row.path.clone(),
                marker: row.marker,
                note: human_size(row.size),
                text: Text::from(vec![
                    Line::from(""),
                    Line::from(Span::styled(
                        "  Archivo binario",
                        Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
                    )),
                    Line::from(Span::styled(
                        format!("  {} · no se muestra el contenido", human_size(row.size)),
                        Style::new().fg(MUTED),
                    )),
                ]),
                line_count: 3,
                is_message: true,
            },
        }
    }

    // -- navegación --------------------------------------------------------

    fn move_selection(&mut self, delta: isize) {
        match self.focus {
            Focus::History => {
                let last = self.history_len().saturating_sub(1) as isize;
                let current = self.selected_history_row() as isize;
                let next = (current + delta).clamp(0, last);
                if next != current {
                    self.history_state.select(Some(next as usize));
                    self.files_state.select(Some(0));
                    self.sync_preview();
                }
            }
            Focus::Files => {
                let len = self.file_rows().len();
                if len == 0 {
                    return;
                }
                let last = (len - 1) as isize;
                let current = self.files_state.selected().unwrap_or(0) as isize;
                let next = (current + delta).clamp(0, last);
                if next != current {
                    self.files_state.select(Some(next as usize));
                    self.sync_preview();
                }
            }
            Focus::Preview => self.scroll_preview(delta),
        }
    }

    fn scroll_preview(&mut self, delta: isize) {
        let max = self.preview.line_count.saturating_sub(1) as isize;
        self.preview_scroll = (self.preview_scroll as isize + delta).clamp(0, max).max(0) as u16;
    }

    fn jump_start(&mut self) {
        match self.focus {
            Focus::History => {
                self.history_state.select(Some(0));
                self.files_state.select(Some(0));
                self.sync_preview();
            }
            Focus::Files => {
                if self.files_state.selected().is_some() {
                    self.files_state.select(Some(0));
                    self.sync_preview();
                }
            }
            Focus::Preview => self.preview_scroll = 0,
        }
    }

    fn jump_end(&mut self) {
        match self.focus {
            Focus::History => {
                self.history_state
                    .select(Some(self.history_len().saturating_sub(1)));
                self.files_state.select(Some(0));
                self.sync_preview();
            }
            Focus::Files => {
                let len = self.file_rows().len();
                if len > 0 {
                    self.files_state.select(Some(len - 1));
                    self.sync_preview();
                }
            }
            Focus::Preview => {
                self.preview_scroll = self.preview.line_count.saturating_sub(1) as u16;
            }
        }
    }

    fn set_toast(&mut self, text: String, kind: ToastKind) {
        self.toast = Some(Toast {
            text,
            kind,
            at: Instant::now(),
        });
    }

    fn toast_expired(&mut self) -> bool {
        if let Some(toast) = &self.toast {
            if toast.at.elapsed() > Duration::from_secs(4) {
                self.toast = None;
                return true;
            }
        }
        false
    }

    // -- acciones ----------------------------------------------------------

    fn request_restore(&mut self) {
        let row = self.selected_history_row();

        if row == 0 {
            if self.focus == Focus::History {
                self.set_toast(
                    "Selecciona un commit del historial para restaurar".to_string(),
                    ToastKind::Info,
                );
                return;
            }
            let Some(file) = self.selected_file() else {
                return;
            };
            match file.marker {
                'A' => {
                    self.mode = Mode::Confirm {
                        prompt: format!(
                            "¿Descartar el archivo nuevo \"{}\"?\nSe eliminará del disco.",
                            file.path
                        ),
                        action: ConfirmAction::RemoveFile { path: file.path },
                    };
                }
                'M' | 'D' => {
                    let Some(head) = self.commits.first() else {
                        return;
                    };
                    self.mode = Mode::Confirm {
                        prompt: format!(
                            "¿Descartar los cambios de \"{}\"?\nSe restaurará desde el commit {}.",
                            file.path,
                            repo::short(&head.id)
                        ),
                        action: ConfirmAction::DiscardFile {
                            head: head.id.clone(),
                            path: file.path,
                        },
                    };
                }
                _ => self.set_toast("Ese archivo no tiene cambios".to_string(), ToastKind::Info),
            }
            return;
        }

        let Some(commit) = self.selected_commit() else {
            return;
        };
        let id = commit.id.clone();

        if self.focus == Focus::History {
            self.mode = Mode::Confirm {
                prompt: format!(
                    "¿Restaurar TODO el proyecto al commit {}?\nSe sobrescriben los archivos actuales.",
                    repo::short(&id)
                ),
                action: ConfirmAction::RestoreCommit { id },
            };
            return;
        }

        let Some(file) = self.selected_file() else {
            return;
        };
        self.mode = Mode::Confirm {
            prompt: format!(
                "¿Restaurar \"{}\" desde el commit {}?",
                file.path,
                repo::short(&id)
            ),
            action: ConfirmAction::RestoreFile {
                id,
                path: file.path,
            },
        };
    }

    fn apply_confirm(&mut self, action: ConfirmAction) -> Result<(), String> {
        match action {
            ConfirmAction::RestoreCommit { id } => match self.repo.restore(&id, &[]) {
                Ok(restored) => {
                    self.reload()?;
                    self.history_state
                        .select(Some(if self.commits.is_empty() { 0 } else { 1 }));
                    self.files_state.select(Some(0));
                    self.sync_preview();
                    self.set_toast(
                        format!(
                            "Restaurados {} archivos · commit {}",
                            restored.written.len(),
                            repo::short(&id)
                        ),
                        ToastKind::Info,
                    );
                }
                Err(err) => self.set_toast(err, ToastKind::Error),
            },
            ConfirmAction::RestoreFile { id, path } => {
                match self.repo.restore(&id, std::slice::from_ref(&path)) {
                    Ok(_) => {
                        self.reload()?;
                        self.select_file_path(&path);
                        self.sync_preview();
                        self.set_toast(format!("Restaurado {}", path), ToastKind::Info);
                    }
                    Err(err) => self.set_toast(err, ToastKind::Error),
                }
            }
            ConfirmAction::DiscardFile { head, path } => {
                match self.repo.restore(&head, std::slice::from_ref(&path)) {
                    Ok(_) => {
                        self.reload()?;
                        self.select_file_path(&path);
                        self.sync_preview();
                        self.set_toast(format!("Cambios descartados en {}", path), ToastKind::Info);
                    }
                    Err(err) => self.set_toast(err, ToastKind::Error),
                }
            }
            ConfirmAction::RemoveFile { path } => {
                match fs::remove_file(self.repo.root.join(&path)) {
                    Ok(_) => {
                        self.reload()?;
                        self.sync_preview();
                        self.set_toast(format!("Archivo eliminado: {}", path), ToastKind::Info);
                    }
                    Err(err) => self.set_toast(
                        format!("No se pudo borrar {}: {}", path, err),
                        ToastKind::Error,
                    ),
                }
            }
        }
        Ok(())
    }

    // -- eventos -----------------------------------------------------------

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> Result<(), String> {
        loop {
            terminal
                .draw(|frame| self.render(frame))
                .map_err(|err| format!("no se pudo dibujar la interfaz: {}", err))?;

            let has_event = event::poll(Duration::from_millis(250))
                .map_err(|err| format!("no se pudo leer el terminal: {}", err))?;
            if !has_event {
                self.toast_expired();
                continue;
            }

            let event =
                event::read().map_err(|err| format!("no se pudo leer el terminal: {}", err))?;
            if let Event::Key(key) = event {
                if key.kind == KeyEventKind::Press && self.on_key(key)? {
                    break;
                }
            }
        }
        Ok(())
    }

    fn on_key(&mut self, key: KeyEvent) -> Result<bool, String> {
        let mode = self.mode.clone();
        match mode {
            Mode::Normal => self.normal_key(key),
            Mode::Help => {
                self.mode = Mode::Normal;
                Ok(false)
            }
            Mode::Commit { input, error } => self.commit_key(key, input, error),
            Mode::Confirm { prompt, action } => {
                match key.code {
                    KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                        self.mode = Mode::Normal;
                        self.apply_confirm(action)?;
                    }
                    KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                        self.mode = Mode::Normal;
                        self.set_toast("Cancelado".to_string(), ToastKind::Info);
                    }
                    _ => {
                        self.mode = Mode::Confirm { prompt, action };
                    }
                }
                Ok(false)
            }
        }
    }

    fn normal_key(&mut self, key: KeyEvent) -> Result<bool, String> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Char('c') && ctrl {
            return Ok(true);
        }

        match key.code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('c') => {
                self.mode = Mode::Commit {
                    input: String::new(),
                    error: None,
                }
            }
            KeyCode::Char('R') => match self.reload() {
                Ok(()) => self.set_toast("Repositorio recargado".to_string(), ToastKind::Info),
                Err(err) => self.set_toast(err, ToastKind::Error),
            },
            KeyCode::Char('r') => self.request_restore(),
            KeyCode::Tab => self.focus = self.focus.next(),
            KeyCode::BackTab => self.focus = self.focus.previous(),
            KeyCode::Enter => match self.focus {
                Focus::History => self.focus = Focus::Files,
                Focus::Files => {
                    if self.files_state.selected().is_some() {
                        self.focus = Focus::Preview;
                    }
                }
                Focus::Preview => self.focus = Focus::Files,
            },
            KeyCode::Esc => {
                if self.focus == Focus::Preview {
                    self.focus = Focus::Files;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.scroll_preview(-10),
            KeyCode::PageDown => self.scroll_preview(10),
            KeyCode::Home | KeyCode::Char('g') => self.jump_start(),
            KeyCode::End | KeyCode::Char('G') => self.jump_end(),
            _ => {}
        }
        Ok(false)
    }

    fn commit_key(
        &mut self,
        key: KeyEvent,
        mut input: String,
        error: Option<String>,
    ) -> Result<bool, String> {
        match key.code {
            KeyCode::Esc => self.mode = Mode::Normal,
            KeyCode::Enter => {
                let message = input.trim().to_string();
                if message.is_empty() {
                    self.mode = Mode::Commit {
                        input,
                        error: Some("El mensaje no puede estar vacío".to_string()),
                    };
                    return Ok(false);
                }
                match self.repo.commit(&message) {
                    Ok(summary) => {
                        self.mode = Mode::Normal;
                        self.reload()?;
                        self.history_state.select(Some(if self.commits.is_empty() {
                            0
                        } else {
                            1
                        }));
                        self.files_state.select(Some(0));
                        self.sync_preview();
                        self.toast = Some(Toast {
                            text: format!("Commit {} creado", repo::short(&summary.id)),
                            kind: ToastKind::Info,
                            at: Instant::now(),
                        });
                    }
                    Err(err) => {
                        self.mode = Mode::Commit {
                            input,
                            error: Some(err),
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                input.pop();
                self.mode = Mode::Commit { input, error };
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.clear();
                self.mode = Mode::Commit { input, error };
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                input.push(c);
                self.mode = Mode::Commit { input, error };
            }
            _ => self.mode = Mode::Commit { input, error },
        }
        Ok(false)
    }

    // -- dibujo ------------------------------------------------------------

    fn render(&mut self, frame: &mut Frame) {
        let area = frame.area();
        frame.render_widget(Block::new().style(Style::new().bg(BG)), area);

        let [top, body, bottom] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);

        self.render_top(frame, top);

        let [left, right] =
            Layout::horizontal([Constraint::Percentage(38), Constraint::Fill(1)]).areas(body);
        let [files, preview] =
            Layout::vertical([Constraint::Percentage(55), Constraint::Fill(1)]).areas(right);

        self.render_history(frame, left);
        self.render_files(frame, files);
        self.render_preview(frame, preview);
        self.render_bottom(frame, bottom);

        match self.mode.clone() {
            Mode::Help => self.render_help(frame, area),
            Mode::Commit { input, error } => {
                self.render_commit_dialog(frame, area, &input, error.as_deref())
            }
            Mode::Confirm { prompt, .. } => self.render_confirm(frame, area, &prompt),
            Mode::Normal => {}
        }
    }

    fn render_top(&self, frame: &mut Frame, area: Rect) {
        let dirty = self.dirty_count();
        let head = self
            .commits
            .first()
            .map(|commit| repo::short(&commit.id).to_string())
            .unwrap_or_else(|| "sin commits".to_string());
        let right_text = format!(
            "{}  ·  {}  ·  HEAD {} ",
            commits_label(self.commits.len()),
            cambios_label(dirty),
            head
        );
        let right_width = (right_text.chars().count() as u16).min(area.width);
        let [left, right] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(right_width)]).areas(area);

        let left_line = Line::from(vec![
            Span::styled(
                " sello ",
                Style::new().fg(BG).bg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(self.repo.root.display().to_string(), Style::new().fg(MUTED)),
        ]);
        frame.render_widget(
            Paragraph::new(left_line).style(Style::new().bg(PANEL)),
            left,
        );
        frame.render_widget(
            Paragraph::new(right_text)
                .alignment(Alignment::Right)
                .style(Style::new().fg(MUTED).bg(PANEL)),
            right,
        );
    }

    fn history_rows(&self) -> Vec<Row<'static>> {
        let dirty = self.dirty_count();
        let mut rows = Vec::new();

        let dot = if dirty > 0 { "●" } else { "○" };
        let dot_color = if dirty > 0 { YELLOW } else { GREEN };
        rows.push(Row::new(vec![Line::from(vec![
            Span::styled(format!("{} ", dot), Style::new().fg(dot_color)),
            Span::styled(
                "Cambios sin guardar",
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({})", dirty),
                Style::new().fg(if dirty > 0 { YELLOW } else { MUTED }),
            ),
        ])]));

        for commit in &self.commits {
            rows.push(Row::new(vec![Line::from(vec![
                Span::styled(
                    format!("{} ", repo::short(&commit.id)),
                    Style::new().fg(YELLOW),
                ),
                Span::styled(
                    first_line(&commit.message).to_string(),
                    Style::new().fg(TEXT),
                ),
                Span::styled(
                    format!("  · {}", relative_time(commit.date)),
                    Style::new().fg(MUTED),
                ),
            ])]));
        }
        rows
    }

    fn render_history(&mut self, frame: &mut Frame, area: Rect) {
        let title = Line::from(vec![
            Span::styled(
                "Historial ",
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("· {}", commits_label(self.commits.len())),
                Style::new().fg(MUTED),
            ),
        ]);
        let table = Table::new(self.history_rows(), [Constraint::Fill(1)])
            .block(panel_block(self.focus == Focus::History, title))
            .row_highlight_style(select_style())
            .highlight_symbol("▌ ")
            .highlight_spacing(HighlightSpacing::Always);
        frame.render_stateful_widget(table, area, &mut self.history_state);
    }

    fn render_files(&mut self, frame: &mut Frame, area: Rect) {
        let row = self.selected_history_row();
        let title = if row == 0 {
            let dirty = self.dirty_count();
            Line::from(vec![
                Span::styled(
                    "Cambios ",
                    Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("· {}", cambios_label(dirty)),
                    Style::new().fg(MUTED),
                ),
            ])
        } else if let Some(commit) = self.commits.get(row - 1) {
            Line::from(vec![
                Span::styled(
                    "Archivos ",
                    Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("· {} · ", repo::short(&commit.id)),
                    Style::new().fg(YELLOW),
                ),
                Span::styled(
                    truncate(first_line(&commit.message), 34),
                    Style::new().fg(MUTED),
                ),
            ])
        } else {
            Line::from(Span::styled(
                "Archivos ",
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
        };

        let rows: Vec<Row<'static>> = self
            .file_rows()
            .into_iter()
            .map(|row| {
                let (symbol, color) = marker_style(row.marker);
                Row::new(vec![
                    Cell::from(Line::from(Span::styled(
                        symbol,
                        Style::new().fg(color).add_modifier(Modifier::BOLD),
                    ))),
                    Cell::from(Line::from(Span::styled(
                        row.path.clone(),
                        Style::new().fg(TEXT),
                    ))),
                    Cell::from(
                        Line::from(Span::styled(human_size(row.size), Style::new().fg(MUTED)))
                            .alignment(Alignment::Right),
                    ),
                ])
            })
            .collect();

        let table = Table::new(
            rows,
            [
                Constraint::Length(2),
                Constraint::Fill(1),
                Constraint::Length(9),
            ],
        )
        .block(panel_block(self.focus == Focus::Files, title))
        .row_highlight_style(select_style())
        .highlight_symbol("▌ ")
        .highlight_spacing(HighlightSpacing::Always)
        .column_spacing(1);
        frame.render_stateful_widget(table, area, &mut self.files_state);
    }

    fn render_preview(&mut self, frame: &mut Frame, area: Rect) {
        let title = if self.preview.path.is_empty() {
            Line::from(Span::styled(
                "Vista previa ",
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            ))
        } else {
            let mut spans = vec![
                Span::styled(
                    "Vista previa ",
                    Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::styled("· ", Style::new().fg(MUTED)),
            ];
            if self.preview.marker != ' ' {
                let (symbol, color) = marker_style(self.preview.marker);
                spans.push(Span::styled(
                    format!("{} ", symbol),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(
                self.preview.path.clone(),
                Style::new().fg(TEXT),
            ));
            Line::from(spans)
        };

        let mut note = self.preview.note.clone();
        if self.preview_scroll > 0 {
            note.push_str(&format!(" · línea {}", self.preview_scroll as usize + 1));
        }

        let block = panel_block(self.focus == Focus::Preview, title).title_bottom(
            Line::from(Span::styled(format!(" {} ", note), Style::new().fg(MUTED)))
                .alignment(Alignment::Right),
        );

        let text_style = if self.preview.is_message {
            Style::new()
                .fg(MUTED)
                .bg(PANEL)
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::new().fg(TEXT).bg(PANEL)
        };
        let paragraph = Paragraph::new(self.preview.text.clone())
            .style(text_style)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((self.preview_scroll, 0));
        frame.render_widget(paragraph, area);
    }

    fn render_bottom(&self, frame: &mut Frame, area: Rect) {
        if let Some(toast) = &self.toast {
            let (glyph, color) = match toast.kind {
                ToastKind::Info => ("✓", GREEN),
                ToastKind::Error => ("✕", RED),
            };
            let line = Line::from(vec![
                Span::styled(
                    format!(" {} ", glyph),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{} ", toast.text),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
            ]);
            frame.render_widget(Paragraph::new(line).style(Style::new().bg(PANEL)), area);
            return;
        }

        frame.render_widget(
            Paragraph::new(hints_line()).style(Style::new().bg(PANEL)),
            area,
        );
    }

    fn render_help(&self, frame: &mut Frame, area: Rect) {
        let dialog = popup_area(area, 72, 21);
        frame.render_widget(Clear, dialog);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(ACCENT))
            .style(Style::new().bg(PANEL))
            .padding(Padding::new(2, 2, 1, 1))
            .title(Line::from(Span::styled(
                " Ayuda ",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            )));

        let lines = vec![
            Line::from(Span::styled(
                "Atajos de sello",
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            help_line("↑/↓ · j/k", "mover en el panel activo"),
            help_line("tab", "cambiar de panel"),
            help_line("enter", "abrir panel / ir a la vista previa"),
            help_line("r", "restaurar commit o archivo seleccionado"),
            help_line("c", "crear un commit con los cambios actuales"),
            help_line("R", "recargar el repositorio desde el disco"),
            help_line("?", "cerrar esta ayuda"),
            help_line("q", "salir"),
            Line::from(""),
            Line::from(Span::styled(
                "En la vista previa: ↑/↓ desplaza, PgUp/PgDn salta, Esc vuelve.",
                Style::new().fg(MUTED),
            )),
        ];
        frame.render_widget(Paragraph::new(lines).block(block), dialog);
    }

    fn render_commit_dialog(
        &self,
        frame: &mut Frame,
        area: Rect,
        input: &str,
        error: Option<&str>,
    ) {
        let height = if error.is_some() { 9 } else { 8 };
        let dialog = popup_area(area, 72, height);
        frame.render_widget(Clear, dialog);

        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(ACCENT))
            .style(Style::new().bg(PANEL))
            .padding(Padding::new(2, 2, 1, 0))
            .title(Line::from(Span::styled(
                " Nuevo commit ",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            )));
        let inner = block.inner(dialog);

        let mut lines = vec![
            Line::from(Span::styled("Mensaje", Style::new().fg(MUTED))),
            Line::from(Span::styled(
                if input.is_empty() {
                    "(escribe el mensaje)".to_string()
                } else {
                    input.to_string()
                },
                Style::new()
                    .fg(if input.is_empty() { MUTED } else { TEXT })
                    .add_modifier(Modifier::BOLD),
            )),
        ];
        if let Some(error) = error {
            lines.push(Line::from(Span::styled(
                error.to_string(),
                Style::new().fg(RED),
            )));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "enter guardar · esc cancelar",
            Style::new().fg(MUTED),
        )));

        frame.render_widget(Paragraph::new(lines).block(block), dialog);

        let x = inner.x + (input.chars().count() as u16).min(inner.width.saturating_sub(1));
        let y = inner.y + 1;
        frame.set_cursor_position((x, y));
    }

    fn render_confirm(&self, frame: &mut Frame, area: Rect, prompt: &str) {
        let prompt_lines = prompt.lines().count() as u16;
        let dialog = popup_area(area, 70, prompt_lines + 6);
        frame.render_widget(Clear, dialog);

        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(YELLOW))
            .style(Style::new().bg(PANEL))
            .padding(Padding::new(2, 2, 1, 0))
            .title(Line::from(Span::styled(
                " Confirmar ",
                Style::new().fg(YELLOW).add_modifier(Modifier::BOLD),
            )));

        let mut lines: Vec<Line<'static>> = prompt
            .lines()
            .map(|line| Line::from(Span::styled(line.to_string(), Style::new().fg(TEXT))))
            .collect();
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled(
                " enter/y ",
                Style::new().fg(BG).bg(GREEN).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" sí    ", Style::new().fg(MUTED)),
            Span::styled(
                " esc/n ",
                Style::new().fg(BG).bg(RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" no", Style::new().fg(MUTED)),
        ]));

        frame.render_widget(
            Paragraph::new(lines).block(block).wrap(Wrap { trim: true }),
            dialog,
        );
    }
}

// ---------------------------------------------------------------------------
// Ayudas de formato
// ---------------------------------------------------------------------------

fn marker_style(marker: char) -> (&'static str, Color) {
    match marker {
        'A' => ("A", GREEN),
        'M' => ("M", YELLOW),
        'D' => ("D", RED),
        _ => ("·", MUTED),
    }
}

fn hints_line() -> Line<'static> {
    let hints = [
        ("↑↓", "mover"),
        ("tab", "panel"),
        ("enter", "ver"),
        ("r", "restaurar"),
        ("c", "commit"),
        ("R", "recargar"),
        ("?", "ayuda"),
        ("q", "salir"),
    ];
    let mut spans = Vec::new();
    for (index, (key, label)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ", Style::new()));
        }
        spans.push(Span::styled(
            key.to_string(),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(format!(" {}", label), Style::new().fg(MUTED)));
    }
    Line::from(spans)
}

fn help_line(key: &str, label: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("  {:<12}", key),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(label.to_string(), Style::new().fg(TEXT)),
    ])
}

fn popup_area(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn commits_label(count: usize) -> String {
    if count == 1 {
        "1 commit".to_string()
    } else {
        format!("{} commits", count)
    }
}

fn cambios_label(count: usize) -> String {
    if count == 1 {
        "1 cambio".to_string()
    } else {
        format!("{} cambios", count)
    }
}

fn relative_time(seconds: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(seconds);
    match diff {
        0..=59 => "ahora".to_string(),
        60..=3599 => format!("{} min", diff / 60),
        3600..=86_399 => format!("{} h", diff / 3600),
        86_400..=604_799 => format!("{} d", diff / 86_400),
        604_800..=2_591_999 => format!("{} sem", diff / 604_800),
        2_592_000..=31_535_999 => format!("{} mes", diff / 2_592_000),
        _ => format!("{} a", diff / 31_536_000),
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", size, UNITS[unit])
    }
}

// ---------------------------------------------------------------------------
// Pruebas
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempRepo {
        dir: PathBuf,
        repo: Repo,
    }

    impl TempRepo {
        fn new(name: &str) -> Self {
            let unique = format!(
                "sello-tui-{}-{}-{}",
                name,
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let dir = std::env::temp_dir().join(unique);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("nota.txt"), "hola\n").unwrap();
            let repo = Repo::init(&dir).unwrap();
            repo.commit("primer commit").unwrap();
            TempRepo { dir, repo }
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn renderiza_paneles_principales() {
        let temp = TempRepo::new("render");
        let mut app = App::new(temp.repo.clone()).unwrap();
        let backend = ratatui::backend::TestBackend::new(110, 34);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();

        terminal.draw(|frame| app.render(frame)).unwrap();
        let content: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(content.contains("Historial"), "{}", content);
        assert!(content.contains("Cambios sin guardar"), "{}", content);
        assert!(content.contains("nota.txt"), "{}", content);
        assert!(content.contains("Vista previa"), "{}", content);
    }

    #[test]
    fn commit_desde_la_interfaz() {
        let temp = TempRepo::new("commit");
        fs::write(temp.dir.join("nuevo.txt"), "contenido\n").unwrap();
        let mut app = App::new(temp.repo.clone()).unwrap();
        app.reload().unwrap();
        assert_eq!(app.status.added, vec!["nuevo.txt".to_string()]);

        app.on_key(key(KeyCode::Char('c'))).unwrap();
        for c in "segundo commit".chars() {
            app.on_key(key(KeyCode::Char(c))).unwrap();
        }
        app.on_key(key(KeyCode::Enter)).unwrap();

        assert_eq!(app.commits.len(), 2);
        assert!(app.status.added.is_empty(), "quedaron cambios pendientes");
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn restaurar_archivo_pide_confirmacion() {
        let temp = TempRepo::new("restore");
        let first = temp.repo.head().unwrap().unwrap();
        fs::write(temp.dir.join("nota.txt"), "cambiada\n").unwrap();

        let mut app = App::new(temp.repo.clone()).unwrap();
        app.reload().unwrap();
        assert_eq!(app.status.modified, vec!["nota.txt".to_string()]);

        app.focus = Focus::Files;
        app.request_restore();
        // En la fila de cambios, "r" descarta los cambios del archivo.
        assert!(matches!(app.mode, Mode::Confirm { .. }));

        app.on_key(key(KeyCode::Char('y'))).unwrap();
        assert_eq!(
            fs::read_to_string(temp.dir.join("nota.txt")).unwrap(),
            "hola\n"
        );
        let _ = first;
    }
}
