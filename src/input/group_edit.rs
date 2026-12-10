//! Creating and renaming groups on the Index. The name gets typed in the
//! field at the top, where the search usually goes.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use keepass::db::GroupId;
use zeroize::Zeroize;

use crate::app::App;
use crate::input::fieldedit::{EditAction, FieldEditor};
use crate::input::index::persist_change;

/// A group name being typed on the Index.
pub struct GroupNaming {
	/// The group it's in, or goes into (`None`: the root group).
	pub parent: Option<GroupId>,
	/// The group being renamed, or `None` for a new group.
	pub renaming: Option<GroupId>,
	pub editor: FieldEditor,
}

/// Starts typing the name of a new group, in the group being browsed (Control-G).
pub fn start_new(app: &mut App) {
	if app.group.is_some_and(|group| app.in_recycle_bin.contains(&group)) {
		app.status = Some("Groups can't be created in the Recycle Bin".to_string());
		return;
	}
	app.group_naming = Some(GroupNaming { parent: app.group, renaming: None, editor: FieldEditor::with_text("") });
}

/// Starts renaming the selected group (Control-R).
pub fn start_rename(app: &mut App) {
	let Some(index) = app.selected_group() else {
		app.status = Some("Select a group to rename it".to_string());
		return;
	};
	let group = &app.groups[index];
	let mut editor = FieldEditor::with_text(group.name.as_str());
	editor.end();
	app.group_naming = Some(GroupNaming { parent: group.parent, renaming: Some(group.id), editor });
}

pub fn handle_naming_input(app: &mut App, key: KeyEvent) {
	let Some(naming) = app.group_naming.as_mut() else {
		return;
	};
	let action = match key.code {
		KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
			if !c.eq_ignore_ascii_case(&'s') {
				// Other shortcuts don't type their letter.
				return;
			}
			EditAction::Accept
		}
		_ => naming.editor.handle_key(key),
	};
	app.status = None;
	match action {
		EditAction::Continue => {}
		EditAction::Cancel => app.group_naming = None,
		EditAction::Accept => finish(app),
	}
}

/// Creates or renames the group, and saves. On a problem, the name can be corrected.
fn finish(app: &mut App) {
	let Some(naming) = app.group_naming.take() else {
		return;
	};
	let name = match crate::groups::check_name(&app.groups, naming.parent, naming.renaming, naming.editor.text()) {
		Ok(name) => name.to_string(),
		Err(problem) => {
			app.status = Some(problem);
			app.group_naming = Some(naming);
			return;
		}
	};
	if naming.renaming.is_some_and(|id| app.groups.iter().any(|group| group.id == id && group.name == name)) {
		return;
	}

	let result = match naming.renaming {
		Some(id) => persist_change(app, |db| crate::groups::rename_group(db, id, &name).map(|()| id)),
		None => persist_change(app, |db| crate::groups::add_group(db, naming.parent, &name)),
	};
	match result {
		Ok(id) => {
			// A new group shows up among the subgroups, which a search hides.
			app.query.zeroize();
			app.refresh_filter();
			app.select_group(id);
			app.status = Some(if naming.renaming.is_some() { "Group renamed" } else { "Group created" }.to_string());
		}
		Err(err) => {
			app.status = Some(format!("Not saved: {err:#}"));
			app.group_naming = Some(naming);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::path::{Path, PathBuf};

	use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
	use keepass::Database;
	use keepass::db::fields;
	use zeroize::Zeroizing;

	use crate::app::{App, Screen, handle_key};

	const PASSWORD: &str = "groups";

	/// Root: entry "Router", and group "Internet" with entry "GitHub" and group
	/// "Email", which holds "Gmail".
	fn vault() -> (App, PathBuf) {
		use std::sync::atomic::{AtomicU32, Ordering};
		static NEXT: AtomicU32 = AtomicU32::new(0);
		let path = std::env::temp_dir().join(format!("kptui-group-edit-{}-{}.kdbx", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
		let password = Zeroizing::new(PASSWORD.to_string());
		let (mut db, key, _) = crate::db::create_database(&path, 1, &password, None, crate::config::MIB).expect("database should be created");
		let mut root = db.root_mut();
		root.add_entry().set_unprotected(fields::TITLE, "Router");
		let mut internet = root.add_group();
		internet.name = "Internet".to_string();
		internet.add_entry().set_unprotected(fields::TITLE, "GitHub");
		let mut email = internet.add_group();
		email.name = "Email".to_string();
		email.add_entry().set_unprotected(fields::TITLE, "Gmail");
		crate::db::save_database(&path, &key, &mut db, &mut []).expect("database should be saved");

		let mut app = crate::app::start(false, Zeroizing::new(String::new()));
		app.entries = crate::db::entries_of(&db);
		app.kdbx = Some(db);
		app.db_key = Some(key);
		app.config.default_database = Some(path.clone());
		app.screen = Screen::Index;
		// Drawing the Index sets how long a search can get.
		app.max_len = crate::input::SECRET_CAP;
		app.refresh_filter();
		(app, path)
	}

	fn press(app: &mut App, code: KeyCode) {
		handle_key(app, KeyEvent::new(code, KeyModifiers::NONE));
	}

	fn ctrl(app: &mut App, c: char) {
		handle_key(app, KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
	}

	fn type_text(app: &mut App, text: &str) {
		text.chars().for_each(|c| press(app, KeyCode::Char(c)));
	}

	/// The rows of the Index: groups with a `/`, then entries.
	fn rows(app: &App) -> Vec<String> {
		let groups = app.group_rows.iter().map(|&index| format!("{}/", app.groups[index].name));
		groups.chain(app.filtered.iter().map(|&index| app.entries[index].name.clone())).collect()
	}

	fn selected(app: &App) -> String {
		rows(app)[app.index_state.selected().expect("a row should be selected")].clone()
	}

	fn select(app: &mut App, row: &str) {
		let row = rows(app).iter().position(|name| name == row).expect("row should be on the Index");
		app.index_state.select(Some(row));
	}

	/// The database as saved, and the paths of its groups.
	fn saved(path: &Path) -> (Database, Vec<String>) {
		let (db, _, _) = crate::db::unlock_database(path, &Zeroizing::new(PASSWORD.to_string()), None).expect("database should open");
		let groups = crate::groups::groups_of(&db);
		let mut paths: Vec<String> = groups.iter().map(|group| crate::groups::path(&groups, Some(group.id))).collect();
		paths.sort();
		(db, paths)
	}

	#[test]
	fn creates_groups_in_the_group_being_browsed() {
		let (mut app, path) = vault();
		assert_eq!(rows(&app), ["Internet/", "Router"]);

		ctrl(&mut app, 'g');
		type_text(&mut app, "Work");
		ctrl(&mut app, 'x');
		assert_eq!(app.group_naming.as_ref().map(|naming| naming.editor.text()), Some("Work"), "other shortcuts don't type");
		press(&mut app, KeyCode::Enter);
		assert!(app.group_naming.is_none());
		assert_eq!(app.status.as_deref(), Some("Group created"));
		assert_eq!((rows(&app), selected(&app)), (vec!["Internet/".to_string(), "Work/".into(), "Router".into()], "Work/".into()));
		assert_eq!(saved(&path).1, ["/Internet", "/Internet/Email", "/Work"]);

		// Problems with the name leave it open for correcting, and Esc cancels.
		for (name, problem) in [
			("", "A group needs a name"),
			(" work ", "There's already a group called work here"),
			("a/b", "A group name can't contain /"),
		] {
			ctrl(&mut app, 'g');
			type_text(&mut app, name);
			press(&mut app, KeyCode::Enter);
			assert_eq!(app.status.as_deref(), Some(problem));
			assert!(app.group_naming.is_some());
			press(&mut app, KeyCode::Esc);
			assert!(app.group_naming.is_none() && !app.should_quit);
		}

		// In a subgroup, and while searching: the search gets cleared to show it.
		select(&mut app, "Internet/");
		press(&mut app, KeyCode::Enter);
		type_text(&mut app, "git");
		assert_eq!(rows(&app), ["GitHub"]);
		ctrl(&mut app, 'g');
		type_text(&mut app, "Banking");
		ctrl(&mut app, 's');
		assert_eq!((app.query.as_str(), selected(&app)), ("", "Banking/".to_string()));
		assert_eq!(saved(&path).1, ["/Internet", "/Internet/Banking", "/Internet/Email", "/Work"]);
		std::fs::remove_file(path).expect("database should be removed");
	}

	#[test]
	fn renames_the_selected_group() {
		let (mut app, path) = vault();
		select(&mut app, "Router");
		ctrl(&mut app, 'r');
		assert_eq!(app.status.as_deref(), Some("Select a group to rename it"));
		assert!(app.group_naming.is_none());

		select(&mut app, "Internet/");
		ctrl(&mut app, 'r');
		assert_eq!(app.group_naming.as_ref().map(|naming| naming.editor.text()), Some("Internet"));
		press(&mut app, KeyCode::Enter);
		assert_eq!(app.status, None, "unchanged, so nothing to save");

		ctrl(&mut app, 'r');
		"Internet".chars().for_each(|_| press(&mut app, KeyCode::Backspace));
		type_text(&mut app, "Web");
		press(&mut app, KeyCode::Enter);
		assert_eq!(app.status.as_deref(), Some("Group renamed"));
		assert_eq!((rows(&app), selected(&app)), (vec!["Web/".to_string(), "Router".into()], "Web/".into()));
		assert_eq!(saved(&path).1, ["/Web", "/Web/Email"]);
		std::fs::remove_file(path).expect("database should be removed");
	}

	#[test]
	fn deleting_goes_to_the_recycle_bin_and_is_permanent_there() {
		let (mut app, path) = vault();
		select(&mut app, "Internet/");
		ctrl(&mut app, 'd');
		assert_eq!(
			app.status.as_deref(),
			Some("Move group Internet (1 group, 2 entries) to the Recycle Bin? [y] Confirm and save  [Esc] Cancel")
		);
		press(&mut app, KeyCode::Char('n'));
		assert_eq!(rows(&app), ["Internet/", "Router"]);

		ctrl(&mut app, 'd');
		press(&mut app, KeyCode::Char('y'));
		assert_eq!(app.status.as_deref(), Some("Group moved to the Recycle Bin"));
		assert_eq!(rows(&app), ["Recycle Bin/", "Router"]);
		let (db, paths) = saved(&path);
		assert_eq!(paths, ["/Recycle Bin", "/Recycle Bin/Internet", "/Recycle Bin/Internet/Email"]);
		assert_eq!(db.recycle_bin, crate::groups::recycle_bin(&db));

		// Searching leaves out the Recycle Bin.
		type_text(&mut app, "g");
		assert!(rows(&app).is_empty());
		press(&mut app, KeyCode::Esc);

		select(&mut app, "Router");
		ctrl(&mut app, 'd');
		assert_eq!(app.status.as_deref(), Some("Move this entry to the Recycle Bin? [y] Confirm and save  [Esc] Cancel"));
		press(&mut app, KeyCode::Char('y'));
		assert_eq!((app.status.as_deref(), rows(&app)), (Some("Entry moved to the Recycle Bin"), vec!["Recycle Bin/".to_string()]));

		// In the Recycle Bin, nothing new goes in, and deleting is permanent.
		press(&mut app, KeyCode::Enter);
		assert_eq!(rows(&app), ["Internet/", "Router"]);
		ctrl(&mut app, 'n');
		assert_eq!((app.status.as_deref(), app.screen == Screen::Index), (Some("New entries can't go into the Recycle Bin"), true));
		ctrl(&mut app, 'g');
		assert_eq!((app.status.as_deref(), app.group_naming.is_none()), (Some("Groups can't be created in the Recycle Bin"), true));
		select(&mut app, "Router");
		ctrl(&mut app, 'd');
		assert_eq!(app.status.as_deref(), Some("Permanently delete this entry? [y] Confirm and save  [Esc] Cancel"));
		press(&mut app, KeyCode::Char('y'));
		assert_eq!((app.status.as_deref(), selected(&app)), (Some("Entry deleted"), "Internet/".to_string()));
		ctrl(&mut app, 'd');
		assert_eq!(
			app.status.as_deref(),
			Some("Permanently delete group Internet (1 group, 2 entries)? [y] Confirm and save  [Esc] Cancel")
		);
		press(&mut app, KeyCode::Char('y'));
		assert!(rows(&app).is_empty());

		press(&mut app, KeyCode::Esc);
		ctrl(&mut app, 'd');
		assert_eq!(
			app.status.as_deref(),
			Some("Permanently delete the Recycle Bin and all it holds (empty)? [y] Confirm and save  [Esc] Cancel")
		);
		press(&mut app, KeyCode::Char('y'));
		assert_eq!(app.status.as_deref(), Some("Group deleted"));
		let (db, paths) = saved(&path);
		assert!(paths.is_empty() && db.iter_all_entries().next().is_none());
		std::fs::remove_file(path).expect("database should be removed");
	}
}
