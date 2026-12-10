use ratatui::{
	Frame,
	layout::{Constraint, Direction, Layout},
	style::Style,
	text::{Line, Span},
	widgets::{Cell, Padding, Paragraph, Row, Table, TableState},
};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::db::Entry;
use crate::groups::GroupInfo;
use crate::theme::Theme;
use crate::util::wrap_help_items;
use keepass::db::GroupId;

pub(crate) const SEARCH_HEIGHT: u16 = 2;

pub(crate) fn header_height(slim_mode: bool) -> u16 {
	u16::from(!slim_mode)
}

fn help_items(app: &App) -> Vec<&'static str> {
	let items = if let Some(naming) = &app.group_naming {
		vec![if naming.renaming.is_some() { "[Enter] Rename" } else { "[Enter] Create" }, "[Esc] Cancel"]
	} else {
		let on_group = app.selected_group().is_some();
		let esc = match esc_action(app) {
			"Clear" => "[Esc] Clear",
			"Up" => "[Esc] Up",
			_ => "[Esc] Quit",
		};
		let mut items = vec!["[^f] Filter", if on_group { "[Enter] Open" } else { "[Enter] View" }, esc, "[^n] New", "[^g] New group"];
		if on_group {
			items.push("[^r] Rename");
		}
		items.extend(["[^d] Delete", "[^c] Config"]);
		items
	};
	if app.slim_mode { items.into_iter().map(|item| item.split(' ').next().unwrap_or(item)).collect() } else { items }
}

/// What Esc does on the Index (see `input::index`).
fn esc_action(app: &App) -> &'static str {
	if !app.groups.is_empty() && !app.query.is_empty() {
		"Clear"
	} else if app.group.is_some() {
		"Up"
	} else {
		"Quit"
	}
}

/// What a group holds directly, like "2 groups, 5 entries".
fn group_contents(groups: &[GroupInfo], entries: &[Entry], id: GroupId) -> String {
	let groups = groups.iter().filter(|group| group.parent == Some(id)).count();
	let entries = entries.iter().filter(|entry| entry.group == Some(id)).count();
	crate::groups::describe(groups, entries)
}

/// The status, wrapped at spaces to fit the width, as it can be long.
fn wrap_status(status: &str, width: u16) -> Vec<String> {
	let width = usize::from(width).max(1);
	let mut lines = Vec::new();
	let mut current = String::new();
	for (index, word) in status.split(' ').enumerate() {
		if index > 0 && !current.is_empty() {
			if current.width() + 1 + word.width() > width {
				lines.push(std::mem::take(&mut current).trim_end().to_string());
			} else {
				current.push(' ');
			}
		}
		current.push_str(word);
	}
	lines.push(current);
	lines
}

fn masked_user<'a>(entry: &'a Entry, theme: &Theme) -> Line<'a> {
	let normal = Style::new().fg(theme.text);
	let spans = vec![Span::styled(entry.user.as_str(), normal)];
	Line::from(spans)
}

fn slim_row<'a>(entry: &'a Entry, theme: &Theme) -> Line<'a> {
	let normal = Style::new().fg(theme.text);
	let spans = vec![Span::styled(entry.name.as_str(), normal)];
	Line::from(spans)
}

pub fn draw_index(frame: &mut Frame, app: &mut App) {
	let full_area = frame.area();
	let help_width = full_area.width;
	let help_lines = match &app.status {
		Some(status) => wrap_status(status, help_width),
		None => wrap_help_items(&help_items(app), help_width),
	};
	let help_height = help_lines.len() as u16;
	let vertical = Layout::default()
		.direction(Direction::Vertical)
		.constraints([Constraint::Length(SEARCH_HEIGHT), Constraint::Fill(1), Constraint::Length(help_height)])
		.split(full_area);
	let help_text = help_lines.join("\n");
	// The latest status message replaces the help text.
	let color = if app.status.is_some() { app.theme.warning } else { app.theme.accent };
	let help = Paragraph::new(help_text).style(Style::new().fg(color));
	frame.render_widget(help, vertical[2]);

	let index_area = vertical[1];
	let visible_rows = usize::from(index_area.height.saturating_sub(header_height(app.slim_mode)));
	app.index_page_size = visible_rows.max(1);

	// Search results come from all groups, so they show their group instead of the date.
	let show_groups = !app.groups.is_empty() && !app.query.is_empty();
	let group_style = Style::new().fg(app.theme.accent).bold();

	// Keep the app's selection and scroll offset relative to the combined list (groups, then entries).
	let count = app.group_rows.len() + app.filtered.len();
	let selected = app.index_state.selected().filter(|&row| row < count);
	let mut offset = app.index_state.offset().min(count.saturating_sub(visible_rows.max(1)));
	if visible_rows > 0
		&& let Some(selected) = selected
	{
		offset = offset.clamp(selected.saturating_sub(visible_rows - 1), selected);
	}
	*app.index_state.offset_mut() = offset;
	let end = offset.saturating_add(visible_rows).min(count);

	let groups = &app.groups;
	let entries = &app.entries;
	let group_len = app.group_rows.len();
	let rows = (offset..end).map(|row| {
		if row < group_len {
			let group = &groups[app.group_rows[row]];
			let name = Span::styled(format!("{}/", group.name), group_style);
			if app.slim_mode {
				Row::new([Cell::from(name)])
			} else {
				Row::new([Cell::from(name), Cell::from(group_contents(groups, entries, group.id)), Cell::from("")])
			}
		} else {
			let entry = &entries[app.filtered[row - group_len]];
			if app.slim_mode {
				Row::new([Cell::from(slim_row(entry, &app.theme))])
			} else if show_groups {
				Row::new([
					Cell::from(entry.name.as_str()),
					Cell::from(masked_user(entry, &app.theme)),
					Cell::from(crate::groups::path(groups, entry.group)),
				])
			} else {
				Row::new([Cell::from(entry.name.as_str()), Cell::from(masked_user(entry, &app.theme)), Cell::from(entry.date_last_modify.as_str())])
			}
		}
	});

	let column_widths = if app.slim_mode {
		vec![Constraint::Percentage(100)]
	} else {
		vec![Constraint::Percentage(30), Constraint::Percentage(40), Constraint::Fill(1)]
	};
	let mut table_index = Table::new(rows, column_widths)
		.column_spacing(1)
		.style(Style::new().fg(app.theme.text))
		.row_highlight_style(Style::new().fg(app.theme.selection_fg).bg(app.theme.selection_bg).bold());
	if !app.slim_mode {
		let last = if show_groups { "Group" } else { "Modified" };
		table_index = table_index.header(Row::new(["Name", "User", last]).style(Style::new().bold().fg(app.theme.header)));
	}
	let mut visible_state = TableState::default().with_selected(selected.filter(|&row| (offset..end).contains(&row)).map(|row| row - offset));
	frame.render_stateful_widget(table_index, index_area, &mut visible_state);

	let query_area = vertical[0];
	if let Some(naming) = &app.group_naming {
		// The name of a group gets typed where the search usually goes.
		let title = match naming.renaming {
			Some(id) => format!("Rename group {} ", app.group_path(Some(id))),
			None => format!("New group in {} ", app.group_path(naming.parent)),
		};
		let section = super::section(&title, &app.theme, 0).padding(Padding::ZERO);
		let field = section.inner(query_area);
		let (visible, cursor_column) = naming.editor.single_line_view(usize::from(field.width));
		let cursor_x = field.x.saturating_add(u16::try_from(cursor_column).unwrap_or(u16::MAX).min(field.width.saturating_sub(1)));
		frame.set_cursor_position((cursor_x, field.y));
		super::draw_input(frame, query_area, section, Paragraph::new(visible.as_str()), &app.theme);
		return;
	}
	let fields = if app.search_notes { "[Name/User/Notes]" } else { "[Name/User]" };
	let title = if app.groups.is_empty() {
		format!("Index {fields} ")
	} else if app.query.is_empty() {
		format!("Index {} {fields} ", app.group_path(app.group))
	} else {
		format!("Index {fields} in all groups ")
	};
	let title = if app.remote.unsynced { format!("{title}(not uploaded) ") } else { title };
	let section = super::section(&title, &app.theme, 0).padding(Padding::ZERO);
	let field = section.inner(query_area);
	app.max_len = usize::from(field.width).min(crate::input::SECRET_CAP);
	let input_text = app.query.clone();
	let input = Paragraph::new(input_text.as_str());
	let cursor_column = UnicodeWidthStr::width(input_text.as_str());
	let cursor_x = field.x.saturating_add(u16::try_from(cursor_column).unwrap_or(u16::MAX).min(field.width.saturating_sub(1)));
	frame.set_cursor_position((cursor_x, field.y));
	super::draw_input(frame, query_area, section, input, &app.theme);
}

#[cfg(test)]
mod tests {
	use super::*;
	use ratatui::{Terminal, backend::TestBackend};
	use zeroize::Zeroizing;

	#[test]
	fn shows_the_group_shortcuts_and_the_name_being_typed() {
		let mut app = crate::app::start(false, Zeroizing::new(String::new()));
		let mut db = keepass::Database::new();
		crate::groups::add_group(&mut db, None, "Internet").unwrap();
		db.root_mut().add_entry().set_unprotected(keepass::db::fields::TITLE, "Router");
		app.entries = crate::db::entries_of(&db);
		app.kdbx = Some(db);
		app.refresh_filter();
		let mut terminal = Terminal::new(TestBackend::new(120, 10)).unwrap();
		let mut screen = |app: &mut App| {
			let frame = terminal.draw(|frame| draw_index(frame, app)).unwrap();
			let width = usize::from(frame.area.width);
			let cells: Vec<&str> = frame.buffer.content.iter().map(|cell| cell.symbol()).collect();
			cells.chunks(width).map(|line| line.concat().trim_end().to_string()).collect::<Vec<_>>().join("\n")
		};

		let shown = screen(&mut app);
		assert!(shown.contains("[Enter] Open") && shown.contains("[^g] New group") && shown.contains("[^r] Rename"), "{shown}");
		app.index_state.select(Some(1));
		let shown = screen(&mut app);
		assert!(shown.contains("[Enter] View") && !shown.contains("[^r] Rename"), "{shown}");

		app.index_state.select(Some(0));
		crate::input::group_edit::start_rename(&mut app);
		let shown = screen(&mut app);
		assert!(shown.starts_with("Rename group /Internet\nInternet"), "{shown}");
		assert!(shown.contains("[Enter] Rename  [Esc] Cancel"), "{shown}");
		app.group_naming = None;
		crate::input::group_edit::start_new(&mut app);
		assert!(screen(&mut app).starts_with("New group in /\n"));
	}

	#[test]
	fn long_statuses_wrap_instead_of_getting_cut() {
		let status = "Move group Internet (1 group, 2 entries) to the Recycle Bin? [y] Confirm and save  [Esc] Cancel";
		assert_eq!(wrap_status(status, 200), [status]);
		assert_eq!(
			wrap_status(status, 70),
			["Move group Internet (1 group, 2 entries) to the Recycle Bin? [y]", "Confirm and save  [Esc] Cancel"]
		);
		assert_eq!(wrap_status("Confirm and save  [Esc] Cancel", 17), ["Confirm and save", "[Esc] Cancel"]);
		assert_eq!(wrap_status("", 10), [""]);

		let mut app = crate::app::start(false, Zeroizing::new(String::new()));
		app.status = Some(status.to_string());
		let mut terminal = Terminal::new(TestBackend::new(60, 8)).unwrap();
		let frame = terminal.draw(|frame| draw_index(frame, &mut app)).unwrap();
		let shown: String = frame.buffer.content.iter().map(|cell| cell.symbol()).collect();
		assert!(shown.contains("[Esc] Cancel"), "{shown}");
	}

	#[test]
	fn index_window_tracks_selection_and_preserves_global_offset() {
		let mut app = crate::app::start(false, Zeroizing::new(String::new()));
		app.entries = (0..999)
			.map(|i| {
				let mut entry = Entry::default();
				entry.name = format!("Vault {i:03}");
				entry
			})
			.collect();
		app.filtered = (0..999).collect();
		let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
		app.index_state.select(Some(998));
		let frame = terminal.draw(|frame| draw_index(frame, &mut app)).unwrap();
		assert_eq!(app.index_state.selected(), Some(998));
		assert_eq!(app.index_state.offset(), 999 - app.index_page_size);
		let rendered: String = frame.buffer.content.iter().map(|cell| cell.symbol()).collect();
		assert!(rendered.contains("Vault 998"));
		assert!(!rendered.contains("Vault 000"));

		app.index_state.select(Some(0));
		let frame = terminal.draw(|frame| draw_index(frame, &mut app)).unwrap();
		assert_eq!(app.index_state.offset(), 0);
		let rendered: String = frame.buffer.content.iter().map(|cell| cell.symbol()).collect();
		assert!(rendered.contains("Vault 000"));
		assert!(!rendered.contains("Vault 998"));
	}
}
