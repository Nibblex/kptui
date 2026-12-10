//! The groups (folders) of a database, to browse the Index like a folder tree.
//!
//! The root group is represented by `None` throughout, so a database without
//! groups works exactly as before: everything is in the root.
//!
//! Like in KeePassXC, deleting moves a group or an entry to the Recycle Bin,
//! and deleting what's in the Recycle Bin (or the bin itself) is permanent.

use std::collections::{HashMap, HashSet};

use anyhow::Context;
use keepass::Database;
use keepass::db::{EntryId, GroupId};

/// The name of a new Recycle Bin, as KeePassXC calls it.
pub const RECYCLE_BIN: &str = "Recycle Bin";

/// A group below the root group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupInfo {
	pub id: GroupId,
	/// `None` for a group directly in the root group.
	pub parent: Option<GroupId>,
	pub name: String,
}

/// All groups below the root group, parents before their children.
pub fn groups_of(db: &Database) -> Vec<GroupInfo> {
	let root = db.root().id();
	let mut groups = Vec::new();
	let mut queue = vec![root];
	let mut next = 0;
	while let Some(&id) = queue.get(next) {
		next += 1;
		let Some(group) = db.group(id) else {
			continue;
		};
		for child in group.group_ids() {
			if let Some(child_group) = db.group(child) {
				groups.push(GroupInfo { id: child, parent: (id != root).then_some(id), name: child_group.name.clone() });
				queue.push(child);
			}
		}
	}
	groups
}

/// The group of every entry that isn't in the root group.
pub fn entry_groups(db: &Database) -> HashMap<EntryId, GroupId> {
	groups_of(db)
		.into_iter()
		.filter_map(|group| db.group(group.id).map(|found| found.entry_ids().map(move |entry| (entry, group.id)).collect::<Vec<_>>()))
		.flatten()
		.collect()
}

/// The path of a group, like `/Internet/Email`, or `/` for the root group.
pub fn path(groups: &[GroupInfo], id: Option<GroupId>) -> String {
	let mut names = Vec::new();
	let mut current = id;
	// The depth can't exceed the number of groups, which also stops a loop.
	while let Some(group) = current.and_then(|id| groups.iter().find(|group| group.id == id))
		&& names.len() < groups.len()
	{
		names.push(group.name.as_str());
		current = group.parent;
	}
	names.reverse();
	format!("/{}", names.join("/"))
}

/// The subgroups of a group (`None`: the root), as indices into `groups`, sorted by name.
pub fn children(groups: &[GroupInfo], parent: Option<GroupId>) -> Vec<usize> {
	let mut children: Vec<usize> = (0..groups.len()).filter(|&index| groups[index].parent == parent).collect();
	children.sort_by_cached_key(|&index| groups[index].name.to_lowercase());
	children
}

/// A group and all the groups below it.
pub fn subtree(groups: &[GroupInfo], id: GroupId) -> HashSet<GroupId> {
	let mut found = HashSet::from([id]);
	loop {
		let more: Vec<GroupId> = groups
			.iter()
			.filter(|group| !found.contains(&group.id) && group.parent.is_some_and(|parent| found.contains(&parent)))
			.map(|group| group.id)
			.collect();
		if more.is_empty() {
			return found;
		}
		found.extend(more);
	}
}

/// How many groups and entries a group holds, at any depth.
pub fn contents(groups: &[GroupInfo], entries: &[crate::db::Entry], id: GroupId) -> (usize, usize) {
	let inside = subtree(groups, id);
	let entries = entries.iter().filter(|entry| entry.group.is_some_and(|group| inside.contains(&group))).count();
	(inside.len() - 1, entries)
}

/// Like "2 groups, 5 entries", or "empty".
pub fn describe(groups: usize, entries: usize) -> String {
	let count = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
	match (groups, entries) {
		(0, 0) => "empty".to_string(),
		(0, entries) => count(entries, "entry", "entries"),
		(groups, 0) => count(groups, "group", "groups"),
		(groups, entries) => format!("{}, {}", count(groups, "group", "groups"), count(entries, "entry", "entries")),
	}
}

/// Checks the name for a new group in `parent`, or for the group `renaming`.
/// Returns the name to use, or what's wrong with it.
pub fn check_name<'a>(groups: &[GroupInfo], parent: Option<GroupId>, renaming: Option<GroupId>, name: &'a str) -> Result<&'a str, String> {
	let name = name.trim();
	if name.is_empty() {
		return Err("A group needs a name".to_string());
	}
	if name.contains('/') {
		return Err("A group name can't contain /".to_string());
	}
	let lower = name.to_lowercase();
	if groups.iter().any(|group| group.parent == parent && Some(group.id) != renaming && group.name.to_lowercase() == lower) {
		return Err(format!("There's already a group called {name} here"));
	}
	Ok(name)
}

/// The Recycle Bin, if there is one. Before kplib 0.28, saving didn't keep it
/// marked as the Recycle Bin, so a group called that in the root group counts, too.
pub fn recycle_bin(db: &Database) -> Option<GroupId> {
	let root = db.root().id();
	db.recycle_bin
		.filter(|&id| id != root && db.group(id).is_some())
		.or_else(|| db.root().groups().find(|group| group.name == RECYCLE_BIN).map(|group| group.id()))
}

/// The Recycle Bin, created in the root group if there's none.
fn ensure_recycle_bin(db: &mut Database) -> GroupId {
	match recycle_bin(db) {
		Some(bin) => {
			db.recycle_bin = Some(bin);
			db.recycle_bin_enabled = true;
			bin
		}
		None => db.ensure_recycle_bin(),
	}
}

/// Adds a group to `parent` (`None`: the root group).
pub fn add_group(db: &mut Database, parent: Option<GroupId>, name: &str) -> anyhow::Result<GroupId> {
	let parent = parent.unwrap_or_else(|| db.root().id());
	let mut parent = db.group_mut(parent).context("the group it goes into no longer exists")?;
	let mut group = parent.add_group();
	group.name = name.to_string();
	Ok(group.id())
}

pub fn rename_group(db: &mut Database, id: GroupId, name: &str) -> anyhow::Result<()> {
	db.group_mut(id).context("the group no longer exists")?.name = name.to_string();
	Ok(())
}

/// What deleting did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deleted {
	ToRecycleBin,
	Permanently,
}

/// Whether deleting a group, or an entry in it, is permanent: it's the Recycle Bin or in it.
pub fn deletes_permanently(db: &Database, group: Option<GroupId>) -> bool {
	group.is_some_and(|group| recycle_bin(db).is_some_and(|bin| db.group_is_within(group, bin)))
}

/// Moves a group to the Recycle Bin, or deletes it with all it holds when it's in there.
pub fn delete_group(db: &mut Database, id: GroupId) -> anyhow::Result<Deleted> {
	anyhow::ensure!(id != db.root().id() && db.group(id).is_some(), "the group no longer exists");
	if deletes_permanently(db, Some(id)) {
		db.remove_group(id);
		return Ok(Deleted::Permanently);
	}
	let bin = ensure_recycle_bin(db);
	anyhow::ensure!(db.move_group(id, bin), "the group couldn't be moved to the Recycle Bin");
	Ok(Deleted::ToRecycleBin)
}

/// Moves an entry to the Recycle Bin, or deletes it when it's in there.
pub fn delete_entry(db: &mut Database, id: EntryId) -> anyhow::Result<Deleted> {
	let group = group_of_entry(db, id).context("the entry no longer exists")?;
	if deletes_permanently(db, (group != db.root().id()).then_some(group)) {
		db.entry_mut(id).context("the entry no longer exists")?.remove();
		return Ok(Deleted::Permanently);
	}
	let bin = ensure_recycle_bin(db);
	anyhow::ensure!(db.move_entry(id, bin), "the entry couldn't be moved to the Recycle Bin");
	Ok(Deleted::ToRecycleBin)
}

/// The group an entry is in, the root group included.
fn group_of_entry(db: &Database, id: EntryId) -> Option<GroupId> {
	let mut pending = vec![db.root().id()];
	while let Some(group) = pending.pop() {
		let Some(group) = db.group(group) else {
			continue;
		};
		if group.entry_ids().any(|entry| entry == id) {
			return Some(group.id());
		}
		pending.extend(group.group_ids());
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;
	use keepass::db::fields;

	/// Root with entry "Router" and groups "internet" (with "Email", holding
	/// "Gmail") and "Bank".
	fn database() -> Database {
		let mut db = Database::new();
		let mut root = db.root_mut();
		root.add_entry().set_unprotected(fields::TITLE, "Router");
		let internet = {
			let mut group = root.add_group();
			group.name = "internet".to_string();
			group.id()
		};
		root.add_group().name = "Bank".to_string();
		let mut internet = db.group_mut(internet).expect("group should exist");
		let mut email = internet.add_group();
		email.name = "Email".to_string();
		email.add_entry().set_unprotected(fields::TITLE, "Gmail");
		db
	}

	#[test]
	fn lists_groups_with_their_parents() {
		let db = database();
		let groups = groups_of(&db);
		let names: Vec<&str> = groups.iter().map(|group| group.name.as_str()).collect();
		assert_eq!(names, ["internet", "Bank", "Email"]);
		assert_eq!(groups[0].parent, None);
		assert_eq!(groups[2].parent, Some(groups[0].id));
	}

	#[test]
	fn builds_paths() {
		let groups = groups_of(&database());
		assert_eq!(path(&groups, None), "/");
		assert_eq!(path(&groups, Some(groups[0].id)), "/internet");
		assert_eq!(path(&groups, Some(groups[2].id)), "/internet/Email");
	}

	#[test]
	fn sorts_subgroups_by_name() {
		let groups = groups_of(&database());
		let names = |parent| children(&groups, parent).into_iter().map(|index| groups[index].name.clone()).collect::<Vec<_>>();
		assert_eq!(names(None), ["Bank", "internet"]);
		assert_eq!(names(Some(groups[0].id)), ["Email"]);
		assert!(names(Some(groups[2].id)).is_empty());
	}

	fn group(db: &Database, name: &str) -> GroupId {
		groups_of(db).into_iter().find(|group| group.name == name).expect("group should exist").id
	}

	fn entry(db: &Database, title: &str) -> EntryId {
		db.iter_all_entries().find(|entry| entry.get_title() == Some(title)).expect("entry should exist").id()
	}

	#[test]
	fn creates_and_renames_groups_with_valid_names() {
		let mut db = database();
		let (internet, email) = (group(&db, "internet"), group(&db, "Email"));
		let groups = groups_of(&db);
		assert_eq!(check_name(&groups, Some(internet), None, "  Work "), Ok("Work"));
		assert!(check_name(&groups, Some(internet), None, " ").is_err());
		assert!(check_name(&groups, Some(internet), None, "Work/Home").is_err());
		assert!(check_name(&groups, Some(internet), None, "email").is_err(), "another group in it has that name");
		assert_eq!(check_name(&groups, Some(internet), Some(email), "EMAIL"), Ok("EMAIL"), "its own name");
		assert_eq!(check_name(&groups, None, None, "Email"), Ok("Email"), "in another group");

		let work = add_group(&mut db, Some(internet), "Work").expect("group should be added");
		rename_group(&mut db, work, "Job").expect("group should be renamed");
		let top = add_group(&mut db, None, "Top").expect("group should be added");
		let groups = groups_of(&db);
		assert_eq!(path(&groups, Some(work)), "/internet/Job");
		assert_eq!(path(&groups, Some(top)), "/Top");
		assert!(add_group(&mut db, Some(GroupId::new()), "Lost").is_err());
	}

	#[test]
	fn deleting_moves_to_the_recycle_bin_and_deletes_permanently_there() {
		let mut db = database();
		let (internet, email) = (group(&db, "internet"), group(&db, "Email"));
		let (gmail, router) = (entry(&db, "Gmail"), entry(&db, "Router"));
		assert_eq!(recycle_bin(&db), None);

		assert_eq!(delete_group(&mut db, email).expect("group should be deleted"), Deleted::ToRecycleBin);
		let bin = recycle_bin(&db).expect("the Recycle Bin should be created");
		assert_eq!((db.recycle_bin, db.recycle_bin_enabled), (Some(bin), true));
		let groups = groups_of(&db);
		assert_eq!(path(&groups, Some(email)), "/Recycle Bin/Email");
		assert_eq!(contents(&groups, &crate::db::entries_of(&db), bin), (1, 1));
		assert_eq!(describe(1, 1), "1 group, 1 entry");

		assert_eq!(delete_entry(&mut db, gmail).expect("entry should be deleted"), Deleted::Permanently);
		assert!(db.entry(gmail).is_none());
		assert_eq!(delete_group(&mut db, email).expect("group should be deleted"), Deleted::Permanently);
		assert!(db.group(email).is_none());

		// An entry in the root group goes to the Recycle Bin, too.
		assert_eq!(delete_entry(&mut db, router).expect("entry should be deleted"), Deleted::ToRecycleBin);
		assert!(db.group(bin).expect("bin should exist").entry(router).is_some());

		// Deleting the Recycle Bin itself is permanent, with all it holds.
		assert_eq!(delete_group(&mut db, bin).expect("bin should be deleted"), Deleted::Permanently);
		assert!(db.entry(router).is_none() && recycle_bin(&db).is_none());
		assert!(db.group(internet).is_some());
		let root = db.root().id();
		assert!(delete_group(&mut db, root).is_err());
	}

	#[test]
	fn a_recycle_bin_that_lost_its_mark_is_still_used() {
		let mut db = database();
		let old_bin = add_group(&mut db, None, RECYCLE_BIN).expect("group should be added");
		assert_eq!((db.recycle_bin, recycle_bin(&db)), (None, Some(old_bin)));
		let bank = group(&db, "Bank");
		delete_group(&mut db, bank).expect("group should be deleted");
		assert_eq!(db.recycle_bin, Some(old_bin));
		assert_eq!(groups_of(&db).iter().filter(|group| group.name == RECYCLE_BIN).count(), 1);
	}

	#[test]
	fn the_recycle_bin_stays_marked_when_saved() {
		use zeroize::Zeroizing;
		let path = std::env::temp_dir().join(format!("kptui-recycle-bin-{}.kdbx", std::process::id()));
		let password = Zeroizing::new("bin".to_string());
		let (mut db, key, _) = crate::db::create_database(&path, 1, &password, None, crate::config::MIB).expect("database should be created");
		let group = add_group(&mut db, None, "Old").expect("group should be added");
		delete_group(&mut db, group).expect("group should be deleted");
		crate::db::save_database(&path, &key, &mut db, &mut []).expect("database should be saved");
		let (reopened, _, _) = crate::db::unlock_database(&path, &password, None).expect("database should open");
		std::fs::remove_file(&path).expect("database should be removed");
		assert_eq!((reopened.recycle_bin, reopened.recycle_bin_enabled), (db.recycle_bin, true));
	}

	#[test]
	fn finds_the_group_of_each_entry() {
		let db = database();
		let groups = groups_of(&db);
		let owners = entry_groups(&db);
		for entry in db.iter_all_entries() {
			let expected = if entry.get_title() == Some("Gmail") { Some(groups[2].id) } else { None };
			assert_eq!(owners.get(&entry.id()).copied(), expected, "{:?}", entry.get_title());
		}
	}
}
