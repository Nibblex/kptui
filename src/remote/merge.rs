//! Three-way merge, for a database that changed both here and on the server.
//!
//! `base` is the last version both sides had in common. Starting from the
//! server copy, the changes made here since `base` are applied on top of it:
//! - Entries added on either side are kept.
//! - An entry changed on one side only gets that side's version.
//! - An entry changed on both sides is merged field by field. When both sides
//!   changed the same field differently, the most recently modified version
//!   wins and the other one is added as a separate entry, with " (conflict)"
//!   after its title.
//! - An entry deleted on one side is deleted, unless the other side changed
//!   it: a change wins over a deletion.
//!
//! Groups get the same treatment:
//! - Groups added here are kept, and so are their names and places changed here.
//! - A group deleted here is deleted, unless the server added something to it.
//! - A group deleted on the server comes back when something in it was added or
//!   changed here.
//! - Entries and groups moved here, like to the Recycle Bin, end up there.
//! - When both sides created a Recycle Bin, the server's one gets what's in both.
//!
//! Protecting an additional attribute counts as a change, too. Its text and its
//! protection are merged separately, so these can't conflict. For the standard
//! fields it doesn't count, as kptui sets their protection itself, and an empty
//! one is the same as a missing one.

use std::collections::{HashMap, HashSet};

use keepass::Database;
use keepass::db::{Entry, EntryId, GroupId, Times, Value, fields};

use crate::db::is_standard_field;
use crate::groups::{GroupInfo, groups_of};

/// What the merge had to resolve.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
	/// Entries changed differently on both sides, kept twice.
	pub conflicts: usize,
	/// Entries deleted on one side but kept, because they changed on the other.
	pub kept: usize,
}

pub fn merge(base: Option<&Database>, local: &Database, server: &Database) -> (Database, Report) {
	let mut merged = server.clone();
	let mut report = Report::default();
	let local_parents = parents(local);
	let server_parents = parents(server);
	let local_tree = Tree::of(local);
	let base_tree = base.map(Tree::of);
	merge_groups(&mut merged, base_tree.as_ref(), &local_tree);
	// The group of an entry here, in the merged database.
	let place = |merged: &mut Database, id: &EntryId| {
		let group = local_parents.get(id).copied().filter(|&group| group != local.root().id());
		local_tree.ensure(merged, group)
	};

	let mut ids: Vec<EntryId> = local.iter_all_entries().map(|entry| entry.id()).collect();
	ids.extend(server.iter_all_entries().map(|entry| entry.id()));
	if let Some(base) = base {
		ids.extend(base.iter_all_entries().map(|entry| entry.id()));
	}
	let mut seen = HashSet::new();
	ids.retain(|id| seen.insert(*id));
	// A stable order, so conflict copies always end up the same way.
	ids.sort_by_key(EntryId::uuid);

	for id in ids {
		let base_entry = base.and_then(|base| base.entry(id));
		let local_entry = local.entry(id);
		let server_entry = server.entry(id);
		match (base_entry.as_deref(), local_entry.as_deref(), server_entry.as_deref()) {
			(_, None, None) | (None, None, Some(_)) => {}
			// Added here.
			(None, Some(local), None) => {
				let group = place(&mut merged, &id);
				add(&mut merged, Some(id), local.fields.clone(), local.times.clone(), Some(&group));
			}
			// Deleted here: only when the server didn't change it.
			(Some(base), None, Some(server)) => {
				if same_entry(base, server) {
					remove(&mut merged, id);
				} else {
					report.kept += 1;
				}
			}
			// Deleted on the server: kept when it was changed here.
			(Some(base), Some(local), None) => {
				if !same_entry(base, local) {
					let group = place(&mut merged, &id);
					add(&mut merged, Some(id), local.fields.clone(), local.times.clone(), Some(&group));
					report.kept += 1;
				}
			}
			(base, Some(local), Some(server)) => {
				if same_entry(local, server) || base.is_some_and(|base| same_entry(base, local)) {
					// Unchanged here: the server version is already in place.
				} else if base.is_some_and(|base| same_entry(base, server)) {
					replace(&mut merged, id, local.fields.clone(), local.times.clone());
				} else if merge_fields(&mut merged, id, base, local, server, server_parents.get(&id)) {
					report.conflicts += 1;
				}
			}
		}
	}

	if let Some(base) = base {
		// Entries moved here.
		let base_parents = parents(base);
		for (id, &group) in &local_parents {
			if base_parents.get(id).is_some_and(|&was| was != group) && merged.entry(*id).is_some() {
				let group = place(&mut merged, id);
				merged.move_entry(*id, group);
			}
		}
	}
	if let Some(base_tree) = &base_tree {
		// Groups deleted here, when nothing is left in them. Subgroups go first.
		for &id in base_tree.order.iter().rev() {
			if !local_tree.nodes.contains_key(&id)
				&& merged.group(id).is_some_and(|group| group.entry_ids().next().is_none() && group.group_ids().next().is_none())
			{
				merged.remove_group(id);
			}
		}
	}

	// The Recycle Bin, as chosen here.
	let bin = |db: &Database| (db.recycle_bin, db.recycle_bin_enabled);
	if base.map_or(merged.recycle_bin.is_none(), |base| bin(base) != bin(local)) {
		merged.recycle_bin = local.recycle_bin.filter(|&id| merged.group(id).is_some());
		merged.recycle_bin_enabled = local.recycle_bin_enabled;
	}
	// When both sides created a Recycle Bin, the server's one gets what's in both.
	let created_here = local.recycle_bin.filter(|&id| server.group(id).is_none() && base.is_none_or(|base| base.group(id).is_none()));
	let server_bin = server.recycle_bin.filter(|&id| id != server.root().id() && server.group(id).is_some());
	if let (Some(ours), Some(theirs)) = (created_here, server_bin)
		&& ours != theirs
		&& let Some(group) = merged.group(ours)
		&& merged.group(theirs).is_some()
	{
		let (groups, entries): (Vec<GroupId>, Vec<EntryId>) = (group.group_ids().collect(), group.entry_ids().collect());
		groups.into_iter().for_each(|id| _ = merged.move_group(id, theirs));
		entries.into_iter().for_each(|id| _ = merged.move_entry(id, theirs));
		merged.remove_group(ours);
		merged.recycle_bin = Some(theirs);
		merged.recycle_bin_enabled = true;
	}
	if base.is_none_or(|base| base.config.kdf_config != local.config.kdf_config) {
		merged.config.kdf_config = local.config.kdf_config.clone();
	}
	(merged, report)
}

/// The groups below the root group of a database.
struct Tree {
	/// Parents before their children.
	order: Vec<GroupId>,
	nodes: HashMap<GroupId, GroupInfo>,
}

impl Tree {
	fn of(db: &Database) -> Self {
		let groups = groups_of(db);
		Self { order: groups.iter().map(|group| group.id).collect(), nodes: groups.into_iter().map(|group| (group.id, group)).collect() }
	}

	/// Makes sure a group from this tree (`None`: the root group) is in another
	/// database, adding it where it is here if it isn't, and also the groups it's
	/// in. Returns the group, or the root group if it couldn't be added.
	fn ensure(&self, db: &mut Database, id: Option<GroupId>) -> GroupId {
		let root = db.root().id();
		let Some(id) = id else {
			return root;
		};
		if db.group(id).is_some() {
			return id;
		}
		let Some(node) = self.nodes.get(&id) else {
			return root;
		};
		let parent = self.ensure(db, node.parent);
		if let Some(mut parent) = db.group_mut(parent)
			&& let Ok(mut group) = parent.add_group_with_id(id)
		{
			group.name = node.name.clone();
			return id;
		}
		root
	}
}

/// Applies the groups added, renamed and moved here.
fn merge_groups(merged: &mut Database, base: Option<&Tree>, local: &Tree) {
	for id in &local.order {
		let here = &local.nodes[id];
		let was = base.and_then(|base| base.nodes.get(id));
		if merged.group(*id).is_none() {
			// Added here. When deleted on the server, it only comes back for what
			// was added or changed in it here.
			if was.is_none() {
				local.ensure(merged, Some(*id));
			}
			continue;
		}
		// Without a base, nothing counts as changed here.
		let Some(was) = was else {
			continue;
		};
		if here.name != was.name
			&& let Some(mut group) = merged.group_mut(*id)
		{
			group.name = here.name.clone();
		}
		if here.parent != was.parent {
			let parent = local.ensure(merged, here.parent);
			merged.move_group(*id, parent);
		}
	}
}

/// Merges an entry changed on both sides. Returns whether a field conflicted.
fn merge_fields(merged: &mut Database, id: EntryId, base: Option<&Entry>, local: &Entry, server: &Entry, parent: Option<&GroupId>) -> bool {
	let local_wins = local.times.last_modification >= server.times.last_modification;
	let mut keys: HashSet<&String> = local.fields.keys().chain(server.fields.keys()).collect();
	if let Some(base) = base {
		keys.extend(base.fields.keys());
	}

	let mut conflict = false;
	let mut result = HashMap::new();
	for key in keys {
		let base_value = base.and_then(|base| base.fields.get(key));
		let (value, conflicts) = merge_value(key, base_value, local.fields.get(key), server.fields.get(key), local_wins);
		conflict |= conflicts;
		if let Some(value) = value {
			result.insert(key.clone(), value);
		}
	}
	replace(merged, id, result, Times::new());

	if conflict {
		let loser = if local_wins { server } else { local };
		let mut copy = loser.fields.clone();
		let title = format!("{} (conflict)", loser.get_title().unwrap_or_default());
		copy.insert(fields::TITLE.to_string(), Value::unprotected(title));
		add(merged, None, copy, loser.times.clone(), parent);
	}
	conflict
}

/// Merges a field. Also returns whether it conflicted.
fn merge_value(
	key: &str, base: Option<&Value<String>>, local: Option<&Value<String>>, server: Option<&Value<String>>, local_wins: bool,
) -> (Option<Value<String>>, bool) {
	let (was, here, there) = (contents(key, base), contents(key, local), contents(key, server));
	if here == there || here == was {
		return (server.cloned(), false);
	}
	if there == was {
		return (local.cloned(), false);
	}

	let winner = if local_wins { local } else { server };
	let (Some((here_text, here_protected)), Some((there_text, there_protected))) = (here, there) else {
		return (winner.cloned(), true);
	};
	let (text, conflict) = if here_text == there_text || was.is_some_and(|(text, _)| text == here_text) {
		(there_text, false)
	} else if was.is_some_and(|(text, _)| text == there_text) {
		(here_text, false)
	} else {
		(if local_wins { here_text } else { there_text }, true)
	};
	if is_standard_field(key) {
		return (winner.cloned(), conflict);
	}
	let protected = match was {
		_ if here_protected == there_protected => here_protected,
		// They differ, so one of them changed it.
		Some((_, protected)) => !protected,
		None => true,
	};
	(Some(if protected { Value::protected(text) } else { Value::unprotected(text) }), conflict)
}

/// What counts as the contents of a field: its text, and whether it's protected.
fn contents<'a>(key: &str, value: Option<&'a Value<String>>) -> Option<(&'a str, bool)> {
	let value = value?;
	let text = value.get().as_str();
	if is_standard_field(key) { (!text.is_empty()).then_some((text, false)) } else { Some((text, value.is_protected())) }
}

fn same_entry(a: &Entry, b: &Entry) -> bool {
	a.fields.keys().chain(b.fields.keys()).all(|key| contents(key, a.fields.get(key)) == contents(key, b.fields.get(key)))
}

/// The group of every entry.
fn parents(db: &Database) -> HashMap<EntryId, GroupId> {
	let mut parents = HashMap::new();
	let mut groups = vec![db.root().id()];
	while let Some(id) = groups.pop() {
		let Some(group) = db.group(id) else {
			continue;
		};
		parents.extend(group.entry_ids().map(|entry| (entry, id)));
		groups.extend(group.group_ids());
	}
	parents
}

/// Adds an entry to `parent`, or to the root group if that doesn't exist.
fn add(db: &mut Database, id: Option<EntryId>, fields: HashMap<String, Value<String>>, times: Times, parent: Option<&GroupId>) {
	let group = parent.copied().filter(|&group| db.group(group).is_some()).unwrap_or_else(|| db.root().id());
	let Some(mut group) = db.group_mut(group) else {
		return;
	};
	let entry = match id {
		Some(id) => group.add_entry_with_id(id).ok(),
		None => Some(group.add_entry()),
	};
	if let Some(mut entry) = entry {
		entry.fields = fields;
		entry.times = times;
	}
}

fn replace(db: &mut Database, id: EntryId, fields: HashMap<String, Value<String>>, times: Times) {
	if let Some(mut entry) = db.entry_mut(id) {
		entry.fields = fields;
		entry.times = times;
	}
}

fn remove(db: &mut Database, id: EntryId) {
	if let Some(entry) = db.entry_mut(id) {
		entry.remove();
	}
}

#[cfg(test)]
mod tests {
	use super::{Report, merge};
	use keepass::Database;
	use keepass::db::{EntryId, GroupId, Times, fields};

	fn add(db: &mut Database, title: &str, password: &str) -> EntryId {
		let mut root = db.root_mut();
		let mut entry = root.add_entry();
		entry.set_unprotected(fields::TITLE, title);
		entry.set_protected(fields::PASSWORD, password);
		entry.id()
	}

	fn set(db: &mut Database, id: EntryId, field: &str, value: &str) {
		let mut entry = db.entry_mut(id).expect("entry should exist");
		entry.set_protected(field, value);
		entry.times.last_modification = Some(Times::now());
	}

	fn get(db: &Database, id: EntryId, field: &str) -> Option<String> {
		db.entry(id).and_then(|entry| entry.get(field).map(str::to_string))
	}

	fn titles(db: &Database) -> Vec<String> {
		let mut titles: Vec<String> = db.iter_all_entries().map(|entry| entry.get_title().unwrap_or_default().to_string()).collect();
		titles.sort();
		titles
	}

	/// A base with one entry, and two copies of it for here and the server.
	fn setup() -> (Database, Database, Database, EntryId) {
		let mut base = Database::new();
		let id = add(&mut base, "Mail", "old");
		(base.clone(), base.clone(), base, id)
	}

	#[test]
	fn takes_the_changes_of_either_side() {
		let (base, mut local, mut server, id) = setup();
		set(&mut local, id, fields::PASSWORD, "new here");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("new here"));
		assert_eq!(report, Report::default());

		set(&mut server, id, fields::PASSWORD, "new there");
		let (merged, _) = merge(Some(&base), &base, &server);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("new there"));
	}

	#[test]
	fn merges_different_fields_changed_on_both_sides() {
		let (base, mut local, mut server, id) = setup();
		set(&mut local, id, fields::PASSWORD, "new password");
		set(&mut server, id, fields::NOTES, "new notes");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("new password"));
		assert_eq!(get(&merged, id, fields::NOTES).as_deref(), Some("new notes"));
		assert_eq!(report.conflicts, 0);
		assert_eq!(merged.iter_all_entries().count(), 1);
	}

	#[test]
	fn keeps_both_versions_of_a_conflicting_field() {
		let (base, mut local, mut server, id) = setup();
		set(&mut server, id, fields::PASSWORD, "older");
		set(&mut local, id, fields::PASSWORD, "newer");
		server.entry_mut(id).expect("entry should exist").times.last_modification = None;
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(report.conflicts, 1);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("newer"));
		let copy = merged.iter_all_entries().find(|entry| entry.id() != id).expect("the other version should be kept");
		assert_eq!(copy.get_title(), Some("Mail (conflict)"));
		assert_eq!(copy.get_password(), Some("older"));
	}

	#[test]
	fn a_change_wins_over_a_deletion() {
		let (base, mut local, mut server, id) = setup();
		local.entry_mut(id).expect("entry should exist").remove();
		let (merged, _) = merge(Some(&base), &local, &server);
		assert!(merged.entry(id).is_none(), "deleted here and unchanged on the server");

		set(&mut server, id, fields::PASSWORD, "changed there");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("changed there"));
		assert_eq!(report.kept, 1);

		let (base, mut local, mut server, id) = setup();
		server.entry_mut(id).expect("entry should exist").remove();
		let (merged, _) = merge(Some(&base), &local, &server);
		assert!(merged.entry(id).is_none(), "deleted on the server and unchanged here");

		set(&mut local, id, fields::PASSWORD, "changed here");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("changed here"));
		assert_eq!(report.kept, 1);
	}

	#[test]
	fn keeps_entries_added_on_both_sides() {
		let (base, mut local, mut server, _) = setup();
		add(&mut local, "Bank", "1");
		add(&mut server, "Shop", "2");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(titles(&merged), ["Bank", "Mail", "Shop"]);
		assert_eq!(report.conflicts, 0);

		let (merged, _) = merge(None, &local, &server);
		assert_eq!(titles(&merged), ["Bank", "Mail", "Shop"]);
	}

	#[test]
	fn entries_added_here_keep_their_group() {
		let (mut base, _, _, _) = setup();
		let group = base.root_mut().add_group().id();
		let (mut local, mut server) = (base.clone(), base.clone());
		let id = local.group_mut(group).expect("group should exist").add_entry().id();
		server.root_mut().add_entry().set_unprotected(fields::TITLE, "Elsewhere");
		let (merged, _) = merge(Some(&base), &local, &server);
		assert!(merged.group(group).expect("group should exist").entry(id).is_some());
	}

	fn new_group(db: &mut Database, parent: Option<GroupId>, name: &str) -> GroupId {
		let parent = parent.unwrap_or_else(|| db.root().id());
		let mut parent = db.group_mut(parent).expect("group should exist");
		let mut group = parent.add_group();
		group.name = name.to_string();
		group.id()
	}

	/// Moves a group to the Recycle Bin, as the Groups page does.
	fn recycle_group(db: &mut Database, id: GroupId) {
		let bin = db.ensure_recycle_bin();
		assert!(db.move_group(id, bin));
	}

	/// Moves an entry to the Recycle Bin, as the Index does.
	fn recycle_entry(db: &mut Database, id: EntryId) {
		let bin = db.ensure_recycle_bin();
		assert!(db.move_entry(id, bin));
	}

	/// The paths of all groups, sorted.
	fn paths(db: &Database) -> Vec<String> {
		let groups = crate::groups::groups_of(db);
		let mut paths: Vec<String> = groups.iter().map(|group| crate::groups::path(&groups, Some(group.id))).collect();
		paths.sort();
		paths
	}

	/// The path of the group an entry is in.
	fn place(db: &Database, id: EntryId) -> String {
		let groups = crate::groups::groups_of(db);
		crate::groups::path(&groups, crate::groups::entry_groups(db).get(&id).copied())
	}

	#[test]
	fn groups_added_renamed_and_moved_here_are_kept() {
		let (mut base, _, _, id) = setup();
		let a = new_group(&mut base, None, "A");
		let b = new_group(&mut base, None, "B");
		let (mut local, mut server) = (base.clone(), base.clone());
		let new = new_group(&mut local, Some(a), "New");
		let bank = local.group_mut(new).expect("group should exist").add_entry().id();
		local.group_mut(b).expect("group should exist").name = "Bee".to_string();
		assert!(local.move_group(a, b));
		set(&mut server, id, fields::PASSWORD, "new there");
		new_group(&mut server, None, "Server");

		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(paths(&merged), ["/Bee", "/Bee/A", "/Bee/A/New", "/Server"]);
		assert_eq!(place(&merged, bank), "/Bee/A/New");
		assert_eq!(get(&merged, id, fields::PASSWORD).as_deref(), Some("new there"));
		assert_eq!(report, Report::default());

		// Without a base, nothing counts as renamed or moved here, but what's new is kept.
		let (merged, _) = merge(None, &local, &server);
		assert_eq!(paths(&merged), ["/A", "/A/New", "/B", "/Server"]);
		assert_eq!(place(&merged, bank), "/A/New");
	}

	#[test]
	fn a_group_deleted_here_stays_unless_the_server_added_to_it() {
		let (mut base, _, _, id) = setup();
		let group = new_group(&mut base, None, "Old");
		let old = base.group_mut(group).expect("group should exist").add_entry().id();
		let (mut local, mut server) = (base.clone(), base.clone());
		assert!(local.remove_group(group));
		set(&mut server, id, fields::NOTES, "changed there");
		let (merged, _) = merge(Some(&base), &local, &server);
		assert!(merged.group(group).is_none() && merged.entry(old).is_none());

		let added = server.group_mut(group).expect("group should exist").add_entry().id();
		let (merged, _) = merge(Some(&base), &local, &server);
		assert_eq!(place(&merged, added), "/Old");
		assert!(merged.entry(old).is_none());
	}

	#[test]
	fn a_group_deleted_on_the_server_comes_back_for_changes_here() {
		let (mut base, _, _, _) = setup();
		let group = new_group(&mut base, None, "Old");
		let old = base.group_mut(group).expect("group should exist").add_entry().id();
		let (mut local, mut server) = (base.clone(), base.clone());
		assert!(server.remove_group(group));
		let (merged, _) = merge(Some(&base), &local, &server);
		assert!(merged.group(group).is_none(), "unchanged here");

		set(&mut local, old, fields::PASSWORD, "changed here");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!((place(&merged, old), report.kept), ("/Old".to_string(), 1));

		let mut local = base.clone();
		new_group(&mut local, Some(group), "Inner");
		let (merged, _) = merge(Some(&base), &local, &server);
		assert_eq!(paths(&merged), ["/Old", "/Old/Inner"]);
	}

	#[test]
	fn what_was_moved_to_the_recycle_bin_here_stays_there() {
		let (mut base, _, _, id) = setup();
		let group = new_group(&mut base, None, "Old");
		let (mut local, mut server) = (base.clone(), base.clone());
		recycle_group(&mut local, group);
		recycle_entry(&mut local, id);
		set(&mut server, id, fields::NOTES, "changed there");

		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(paths(&merged), ["/Recycle Bin", "/Recycle Bin/Old"]);
		assert_eq!(place(&merged, id), "/Recycle Bin");
		assert_eq!(get(&merged, id, fields::NOTES).as_deref(), Some("changed there"));
		assert_eq!((merged.recycle_bin, merged.recycle_bin_enabled), (local.recycle_bin, true));
		assert_eq!(report, Report::default());

		// The Recycle Bin of the server stays, when it wasn't changed here.
		let (merged, _) = merge(Some(&local), &local, &server);
		assert_eq!(merged.recycle_bin, None);
	}

	#[test]
	fn a_recycle_bin_created_on_both_sides_ends_up_as_one() {
		let (mut base, _, _, id) = setup();
		let group = new_group(&mut base, None, "Old");
		let (mut local, mut server) = (base.clone(), base.clone());
		recycle_entry(&mut local, id);
		recycle_group(&mut server, group);
		for base in [Some(&base), None] {
			let (merged, _) = merge(base, &local, &server);
			assert_eq!(paths(&merged), ["/Recycle Bin", "/Recycle Bin/Old"]);
			// Without a base, nothing counts as moved here.
			assert_eq!(place(&merged, id), if base.is_some() { "/Recycle Bin" } else { "/" });
			assert_eq!((merged.recycle_bin, merged.recycle_bin_enabled), (server.recycle_bin, true));
		}
	}

	#[test]
	fn an_empty_field_is_the_same_as_a_missing_one() {
		let (base, mut local, mut server, id) = setup();
		local.entry_mut(id).expect("entry should exist").set_protected(fields::OTP, "");
		set(&mut server, id, fields::NOTES, "server notes");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!(report.conflicts, 0);
		assert_eq!(get(&merged, id, fields::NOTES).as_deref(), Some("server notes"));
	}

	const PIN: &str = "PIN";

	/// Like `setup`, with an unprotected attribute.
	fn setup_pin() -> (Database, Database, Database, EntryId) {
		let (mut base, _, _, id) = setup();
		base.entry_mut(id).expect("entry should exist").set_unprotected(PIN, "1234");
		(base.clone(), base.clone(), base, id)
	}

	fn pin(db: &Database, id: EntryId) -> Option<(String, bool)> {
		db.entry(id).and_then(|entry| entry.fields.get(PIN).map(|value| (value.get().clone(), value.is_protected())))
	}

	#[test]
	fn protecting_an_attribute_is_a_change() {
		let protected = Some(("1234".to_string(), true));

		// Protected here, and another field changed on the server.
		let (base, mut local, mut server, id) = setup_pin();
		set(&mut local, id, PIN, "1234");
		set(&mut server, id, fields::NOTES, "server notes");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!((pin(&merged, id), report), (protected.clone(), Report::default()));
		assert_eq!(get(&merged, id, fields::NOTES).as_deref(), Some("server notes"));

		// The other way around.
		let (merged, report) = merge(Some(&base), &server, &local);
		assert_eq!((pin(&merged, id), report), (protected.clone(), Report::default()));

		// Nothing else changed on the server.
		let (merged, _) = merge(Some(&base), &local, &base);
		assert_eq!(pin(&merged, id), protected);

		// Deleted on the server: a change wins over a deletion.
		server.entry_mut(id).expect("entry should exist").remove();
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!((pin(&merged, id), report.kept), (protected, 1));
	}

	#[test]
	fn the_text_and_the_protection_of_an_attribute_are_merged_separately() {
		let (base, mut local, mut server, id) = setup_pin();
		set(&mut local, id, PIN, "1234");
		server.entry_mut(id).expect("entry should exist").set_unprotected(PIN, "5678");
		for (local, server) in [(&local, &server), (&server, &local)] {
			let (merged, report) = merge(Some(&base), local, server);
			assert_eq!((pin(&merged, id), report.conflicts), (Some(("5678".to_string(), true)), 0));
		}

		// Both added it, differently: protected is the safe choice.
		let (base, mut local, mut server, id) = setup();
		local.entry_mut(id).expect("entry should exist").set_unprotected(PIN, "1234");
		set(&mut server, id, PIN, "1234");
		let (merged, report) = merge(Some(&base), &local, &server);
		assert_eq!((pin(&merged, id), report.conflicts), (Some(("1234".to_string(), true)), 0));
	}

	#[test]
	fn an_empty_attribute_is_not_the_same_as_a_missing_one() {
		let (base, mut local, mut server, id) = setup();
		local.entry_mut(id).expect("entry should exist").set_unprotected(PIN, "");
		set(&mut server, id, fields::NOTES, "server notes");
		let (merged, _) = merge(Some(&base), &local, &server);
		assert_eq!(pin(&merged, id), Some((String::new(), false)));
	}

	#[test]
	fn the_protection_of_standard_fields_does_not_count() {
		// Any save by kptui protects the notes, which must not undo a deletion elsewhere.
		let (mut base, _, _, id) = setup();
		base.entry_mut(id).expect("entry should exist").set_unprotected(fields::NOTES, "notes");
		let (mut local, mut server) = (base.clone(), base.clone());
		set(&mut local, id, fields::NOTES, "notes");
		server.entry_mut(id).expect("entry should exist").remove();
		let (merged, report) = merge(Some(&base), &local, &server);
		assert!(merged.entry(id).is_none());
		assert_eq!(report, Report::default());
	}
}
