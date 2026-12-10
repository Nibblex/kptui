use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use keepass::Database;

use crate::app::{App, IndexDelete};
use crate::groups::Deleted;
use crate::input::command::{handle_shortcut, preview_entry};
use crate::input::group_edit;
use crate::input::{secret_pop, secret_push};
use zeroize::Zeroize;

/// Changes the database and saves it. If saving fails, nothing changes.
pub(crate) fn persist_change<T>(app: &mut App, change: impl FnOnce(&mut Database) -> anyhow::Result<T>) -> anyhow::Result<T> {
	let (Some(db), Some(key), Some(path)) = (app.kdbx.as_ref(), app.db_key.as_ref(), app.config.default_database.as_ref()) else {
		anyhow::bail!("the database is locked");
	};
	let mut changed = db.clone();
	let result = change(&mut changed)?;
	crate::db::save_database(path, key, &mut changed, &mut [])?;
	app.entries = crate::db::entries_of(&changed);
	app.kdbx = Some(changed);
	app.refresh_filter();
	Ok(result)
}

/// Asks to confirm deleting the selected entry or group (Control-D).
fn start_delete_confirmation(app: &mut App) {
	let (target, question) = if let Some(index) = app.selected_entry() {
		let in_bin = app.entries[index].group.is_some_and(|group| app.in_recycle_bin.contains(&group));
		let question = if in_bin { "Permanently delete this entry?" } else { "Move this entry to the Recycle Bin?" };
		(IndexDelete::Entry(index), question.to_string())
	} else if let Some(index) = app.selected_group() {
		let group = &app.groups[index];
		let (groups, entries) = crate::groups::contents(&app.groups, &app.entries, group.id);
		let contents = crate::groups::describe(groups, entries);
		let question = if !app.in_recycle_bin.contains(&group.id) {
			format!("Move group {} ({contents}) to the Recycle Bin?", group.name)
		} else if group.parent.is_none_or(|parent| !app.in_recycle_bin.contains(&parent)) {
			format!("Permanently delete the Recycle Bin and all it holds ({contents})?")
		} else {
			format!("Permanently delete group {} ({contents})?", group.name)
		};
		(IndexDelete::Group(group.id), question)
	} else {
		return;
	};
	app.confirm_index_delete = Some(target);
	app.status = Some(format!("{question} [y] Confirm and save  [Esc] Cancel"));
}

fn handle_delete_confirmation(app: &mut App, key: KeyCode) {
	let target = app.confirm_index_delete.take();
	app.status = None;

	if let Some(target) = target
		&& let KeyCode::Char('y') = crate::input::normalize_shortcut(key)
	{
		delete(app, target);
	}
}

fn delete(app: &mut App, target: IndexDelete) {
	let row = app.index_state.selected().unwrap_or(0);
	let (what, result) = match target {
		IndexDelete::Entry(index) => match app.entries.get(index).and_then(|entry| entry.id) {
			Some(id) => ("Entry", persist_change(app, |db| crate::groups::delete_entry(db, id))),
			None => ("Entry", Err(anyhow::anyhow!("the entry hasn't been saved"))),
		},
		IndexDelete::Group(id) => ("Group", persist_change(app, |db| crate::groups::delete_group(db, id))),
	};
	match result {
		Ok(deleted) => {
			// Stay at the same place in the list.
			if app.row_count() > 0 {
				app.index_state.select(Some(row.min(app.row_count() - 1)));
			}
			app.status = Some(match deleted {
				Deleted::ToRecycleBin => format!("{what} moved to the Recycle Bin"),
				Deleted::Permanently => format!("{what} deleted"),
			});
		}
		Err(err) => app.status = Some(format!("Failed to delete: {err:#}")),
	}
}

fn move_selection_to(app: &mut App, selected: usize) {
	let row_count = app.row_count();
	if row_count == 0 {
		return;
	}

	app.status = None;
	app.index_state.select(Some(selected.min(row_count - 1)));
}

pub fn handle_index_input(app: &mut App, key: KeyEvent) {
	if app.group_naming.is_some() {
		group_edit::handle_naming_input(app, key);
		return;
	}
	if app.confirm_index_delete.is_some() {
		handle_delete_confirmation(app, key.code);
		return;
	}

	if key.modifiers.contains(KeyModifiers::CONTROL) {
		if let KeyCode::Char(c) = key.code {
			app.status = None;
			match c.to_ascii_lowercase() {
				'd' => start_delete_confirmation(app),
				'f' => {
					app.search_notes = !app.search_notes;
					app.refresh_filter();
				}
				'g' => group_edit::start_new(app),
				'r' => group_edit::start_rename(app),
				c => handle_shortcut(app, c),
			}
		}
		return;
	}

	match key.code {
		KeyCode::Char(c) => {
			app.status = None;

			if app.query.len() < app.max_len {
				secret_push(&mut app.query, c);
				app.refresh_filter();
			}
		}

		KeyCode::Backspace => {
			app.status = None;
			secret_pop(&mut app.query);
			app.refresh_filter();
		}

		KeyCode::Enter => {
			app.status = None;
			match app.selected_group() {
				Some(group) => app.enter_group(group),
				None => preview_entry(app),
			}
		}

		KeyCode::Right => {
			if let Some(group) = app.selected_group() {
				app.status = None;
				app.enter_group(group);
			}
		}

		// With groups, Esc first clears the search, then goes up a level, then quits.
		KeyCode::Esc if !app.groups.is_empty() && !app.query.is_empty() => {
			app.status = None;
			app.query.zeroize();
			app.refresh_filter();
		}

		KeyCode::Esc if app.group.is_some() => {
			app.status = None;
			app.leave_group();
		}

		KeyCode::Left if app.query.is_empty() => {
			app.status = None;
			app.leave_group();
		}

		KeyCode::Esc => {
			app.should_quit = true;
		}

		KeyCode::Down => {
			let row_count = app.row_count();

			if row_count == 0 {
				return;
			}

			app.status = None;

			let selected = app.index_state.selected().unwrap_or(0);

			let next = if selected >= row_count - 1 { 0 } else { selected + 1 };

			app.index_state.select(Some(next));
		}

		KeyCode::Up => {
			let row_count = app.row_count();

			if row_count == 0 {
				return;
			}

			app.status = None;

			let selected = app.index_state.selected().unwrap_or(0);

			let prev = if selected == 0 { row_count - 1 } else { selected - 1 };

			app.index_state.select(Some(prev));
		}

		KeyCode::PageDown => {
			let row_count = app.row_count();
			if row_count == 0 {
				return;
			}

			app.status = None;
			let selected = app.index_state.selected().unwrap_or(0);
			let next = selected.saturating_add(app.index_page_size).min(row_count - 1);
			app.index_state.select(Some(next));
		}

		KeyCode::PageUp => {
			let row_count = app.row_count();
			if row_count == 0 {
				return;
			}

			app.status = None;
			let selected = app.index_state.selected().unwrap_or(0);
			let prev = selected.saturating_sub(app.index_page_size);
			app.index_state.select(Some(prev));
		}

		KeyCode::Home => {
			move_selection_to(app, 0);
		}

		KeyCode::End if app.row_count() > 0 => {
			move_selection_to(app, app.row_count() - 1);
		}

		_ => {}
	}
}
