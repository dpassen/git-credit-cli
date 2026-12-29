use std::{
    borrow::Cow,
    collections::BTreeSet,
    fmt::Write as _,
    io::{IsTerminal, stdin, stdout},
    ops::Range,
};

use anyhow::{Context, bail};
use crossterm::event::{self, KeyCode, KeyEvent, KeyModifiers};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{AtomKind, CaseMatching, Normalization, Pattern},
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Modifier, Style},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::model::{CommitInfo, Contributor};

pub fn run<'a>(
    command_name: &str,
    contributors: &'a [Contributor],
    target: &Target<'_>,
    commit: &CommitInfo,
) -> anyhow::Result<Option<Vec<&'a Contributor>>> {
    if !stdin().is_terminal() || !stdout().is_terminal() {
        bail!("{command_name} requires an interactive terminal");
    }

    let mut terminal = ratatui::try_init().context("failed to initialize terminal")?;
    let result = run_list(&mut terminal, contributors, target, commit);
    ratatui::try_restore().context("failed to restore terminal")?;
    result
}

fn run_list<'a>(
    terminal: &mut ratatui::DefaultTerminal,
    contributors: &'a [Contributor],
    target: &Target<'_>,
    commit: &CommitInfo,
) -> anyhow::Result<Option<Vec<&'a Contributor>>> {
    let mut picker = Picker::new(contributors);

    loop {
        terminal.draw(|frame| picker.render(frame, target, commit))?;

        let event = event::read().context("failed to read terminal input")?;
        let Some(key) = event.as_key_press_event() else {
            continue;
        };

        match picker.handle_key(key) {
            Action::Continue => {}
            Action::Confirm => return Ok(Some(picker.selected_contributors())),
            Action::Cancel => return Ok(None),
        }
    }
}

pub(crate) struct Target<'a> {
    name: &'a str,
    id: &'a str,
    rewrite_warning: &'a str,
}

impl<'a> Target<'a> {
    pub(crate) fn new(name: &'a str, id: &'a str, rewrite_warning: &'a str) -> Self {
        Self {
            name,
            id,
            rewrite_warning,
        }
    }
}

struct Picker<'a> {
    contributors: &'a [Contributor],
    view: View,
    query: String,
    matches: Vec<usize>,
    cursor: usize,
    scroll_offset: usize,
    selected: BTreeSet<usize>,
    matcher: Matcher,
    match_scores: Vec<(usize, u32)>,
    identity_buffer: String,
    utf32_buffer: Vec<char>,
}

impl<'a> Picker<'a> {
    fn new(contributors: &'a [Contributor]) -> Self {
        let mut picker = Self {
            contributors,
            view: View::Picker,
            query: String::new(),
            matches: Vec::new(),
            cursor: 0,
            scroll_offset: 0,
            selected: BTreeSet::new(),
            matcher: Matcher::new(Config::DEFAULT),
            match_scores: Vec::new(),
            identity_buffer: String::new(),
            utf32_buffer: Vec::new(),
        };
        picker.refilter();
        picker
    }

    fn handle_key(&mut self, key: KeyEvent) -> Action {
        match self.view {
            View::Picker => self.handle_picker_key(key),
            View::Confirmation => self.handle_confirmation_key(key),
        }
    }

    fn handle_picker_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Esc => return Action::Cancel,
            KeyCode::Enter if self.selected.is_empty() => return Action::Confirm,
            KeyCode::Enter => self.view = View::Confirmation,
            KeyCode::Up => self.move_up(),
            KeyCode::Down => self.move_down(),
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter();
            }
            KeyCode::Char(' ')
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                self.toggle_selected();
            }
            KeyCode::Char(character)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                self.query.push(character);
                self.refilter();
            }
            _ => {}
        }

        Action::Continue
    }

    fn handle_confirmation_key(&mut self, key: KeyEvent) -> Action {
        match key.code {
            KeyCode::Enter => Action::Confirm,
            KeyCode::Esc => {
                self.view = View::Picker;
                Action::Continue
            }
            _ => Action::Continue,
        }
    }

    fn move_up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    fn move_down(&mut self) {
        if self.cursor + 1 < self.matches.len() {
            self.cursor += 1;
        }
    }

    fn toggle_selected(&mut self) {
        let Some(index) = self.matches.get(self.cursor).copied() else {
            return;
        };

        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
    }

    fn selected_contributors(&self) -> Vec<&'a Contributor> {
        self.selected
            .iter()
            .map(|&index| &self.contributors[index])
            .collect()
    }

    fn refilter(&mut self) {
        self.cursor = 0;
        self.scroll_offset = 0;
        self.matches.clear();
        self.match_scores.clear();

        if self.query.is_empty() {
            self.matches.extend(0..self.contributors.len());
            return;
        }

        let pattern = Pattern::new(
            &self.query,
            CaseMatching::Smart,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        for (index, contributor) in self.contributors.iter().enumerate() {
            self.identity_buffer.clear();
            self.identity_buffer.push_str(&contributor.name);
            self.identity_buffer.push_str(" <");
            self.identity_buffer.push_str(&contributor.email);
            self.identity_buffer.push('>');

            if let Some(score) = pattern.score(
                Utf32Str::new(&self.identity_buffer, &mut self.utf32_buffer),
                &mut self.matcher,
            ) {
                self.match_scores.push((index, score));
            }
        }

        self.match_scores
            .sort_by(|(left_index, left_score), (right_index, right_score)| {
                right_score
                    .cmp(left_score)
                    .then_with(|| left_index.cmp(right_index))
            });
        self.matches
            .extend(self.match_scores.iter().map(|(index, _)| index));
    }

    fn visible_match_range(&mut self, height: usize) -> Range<usize> {
        if height == 0 {
            return 0..0;
        }

        // Keep the cursor visible without scrolling past the last full page.
        let min_offset = (self.cursor + 1).saturating_sub(height);
        let max_offset = self.cursor.min(self.matches.len().saturating_sub(height));
        self.scroll_offset = self.scroll_offset.clamp(min_offset, max_offset);

        self.scroll_offset..(self.scroll_offset + height).min(self.matches.len())
    }

    fn render(&mut self, frame: &mut Frame, target: &Target<'_>, commit: &CommitInfo) {
        match self.view {
            View::Picker => self.render_picker(frame, target, commit),
            View::Confirmation => self.render_confirmation(frame, target),
        }
    }

    fn render_picker(&mut self, frame: &mut Frame, target: &Target<'_>, commit: &CommitInfo) {
        let message_height = frame.area().height.saturating_sub(8).min(8);
        let [header_area, message_area, search_area, list_area, help_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(message_height),
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        let abbreviated_id = target.id.get(..8).unwrap_or(target.id);
        frame.render_widget(
            Paragraph::new(format!(
                "{} {abbreviated_id}  Author: {} <{}>",
                sanitize_inline(target.name),
                sanitize_inline(&commit.author_name),
                sanitize_inline(&commit.author_email)
            )),
            header_area,
        );
        let message = String::from_utf8_lossy(&commit.message);
        let message = sanitize_multiline(&message);
        frame.render_widget(
            Paragraph::new(message.as_ref())
                .block(Block::bordered().title(" Commit message "))
                .wrap(Wrap { trim: false }),
            message_area,
        );

        let search = Paragraph::new(format!("{}▏", sanitize_inline(&self.query)))
            .block(Block::bordered().title(" Search contributors "));
        frame.render_widget(search, search_area);

        let block = Block::bordered().title(format!(
            " Contributors ({}/{}) ",
            self.matches.len(),
            self.contributors.len()
        ));
        // Each sanitized contributor row takes up exactly one terminal line.
        let visible = self.visible_match_range(usize::from(block.inner(list_area).height));
        let selected_row = visible
            .contains(&self.cursor)
            .then(|| self.cursor - visible.start);
        let items = self.matches[visible].iter().map(|index| {
            let contributor = &self.contributors[*index];
            let marker = if self.selected.contains(index) {
                "[x]"
            } else {
                "[ ]"
            };
            ListItem::new(format!(
                "{marker} {} <{}>  {} commits",
                sanitize_inline(&contributor.name),
                sanitize_inline(&contributor.email),
                contributor.commits
            ))
        });
        let list = List::new(items)
            .block(block)
            .highlight_symbol("› ")
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let mut list_state = ListState::default().with_selected(selected_row);
        frame.render_stateful_widget(list, list_area, &mut list_state);

        frame.render_widget(
            Paragraph::new("↑/↓ move  Space select  Enter continue  Esc cancel"),
            help_area,
        );
    }

    fn render_confirmation(&self, frame: &mut Frame, target: &Target<'_>) {
        let [body_area, help_area] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(frame.area());

        let mut body = format!(
            "Add these co-authors to {}?\n\n",
            sanitize_inline(target.name)
        );
        for index in &self.selected {
            let contributor = &self.contributors[*index];
            writeln!(
                body,
                "Co-authored-by: {} <{}>",
                sanitize_inline(&contributor.name),
                sanitize_inline(&contributor.email)
            )
            .expect("writing to a String should not fail");
        }
        body.push('\n');
        body.push_str(&sanitize_inline(target.rewrite_warning));

        frame.render_widget(
            Paragraph::new(body).block(Block::bordered().title(" Confirm co-authors ")),
            body_area,
        );
        frame.render_widget(Paragraph::new("Enter confirm  Esc back"), help_area);
    }
}

fn sanitize_inline(text: &str) -> Cow<'_, str> {
    sanitize_text(text, false)
}

fn sanitize_multiline(text: &str) -> Cow<'_, str> {
    sanitize_text(text, true)
}

fn sanitize_text(text: &str, preserve_newlines: bool) -> Cow<'_, str> {
    if !text
        .chars()
        .any(|character| character.is_control() && !(preserve_newlines && character == '\n'))
    {
        return Cow::Borrowed(text);
    }

    Cow::Owned(
        text.chars()
            .map(|character| {
                if character.is_control() && !(preserve_newlines && character == '\n') {
                    '\u{fffd}'
                } else {
                    character
                }
            })
            .collect(),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum View {
    Picker,
    Confirmation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Continue,
    Confirm,
    Cancel,
}

#[cfg(test)]
mod tests;
