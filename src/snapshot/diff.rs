use serde::{Deserialize, Serialize};

use crate::object::{EntryKind, ObjectStore, TreeId};

/// How one path changed between two trees.
///
/// This serializes with its Rust variant names (`Added` / `Modified` /
/// `Deleted`): libnoa's serde wire is published API. The console contract is
/// the lowercase spelling, and that mapping lives in the RPC layer
/// (`FileDiffKindWire` in `src/server/rpc.rs`) -- never in this library enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffKind {
    Added,
    Modified,
    Deleted,
}

/// One changed path between two snapshots' trees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Full path from the tree root (`"src/lib.rs"`).
    pub path: String,
    /// Whether the path appeared, changed, or disappeared.
    pub kind: DiffKind,
}

pub fn diff_snapshots(
    old_entries: &[crate::object::TreeEntry],
    new_entries: &[crate::object::TreeEntry],
) -> Vec<FileDiff> {
    let mut diffs = Vec::new();

    let mut old_map: std::collections::HashMap<&str, &crate::object::TreeEntry> =
        std::collections::HashMap::new();
    for e in old_entries {
        if old_map.insert(e.name.as_str(), e).is_some() {
            tracing::warn!("duplicate entry in old tree: {}", e.name);
        }
    }

    let mut new_map: std::collections::HashMap<&str, &crate::object::TreeEntry> =
        std::collections::HashMap::new();
    for e in new_entries {
        if new_map.insert(e.name.as_str(), e).is_some() {
            tracing::warn!("duplicate entry in new tree: {}", e.name);
        }
    }

    for entry in new_entries {
        match old_map.get(entry.name.as_str()) {
            None => diffs.push(FileDiff {
                path: entry.name.clone(),
                kind: DiffKind::Added,
            }),
            Some(old) if old.id != entry.id => diffs.push(FileDiff {
                path: entry.name.clone(),
                kind: DiffKind::Modified,
            }),
            _ => {}
        }
    }

    for entry in old_entries {
        if !new_map.contains_key(entry.name.as_str()) {
            diffs.push(FileDiff {
                path: entry.name.clone(),
                kind: DiffKind::Deleted,
            });
        }
    }

    diffs
}

pub async fn diff_snapshots_recursive<O: ObjectStore>(
    old_entries: &[crate::object::TreeEntry],
    new_entries: &[crate::object::TreeEntry],
    prefix: &str,
    object_store: &O,
) -> Vec<FileDiff> {
    let mut diffs = Vec::new();

    let mut old_map: std::collections::HashMap<&str, &crate::object::TreeEntry> =
        std::collections::HashMap::new();
    for e in old_entries {
        old_map.insert(e.name.as_str(), e);
    }

    let mut new_map: std::collections::HashMap<&str, &crate::object::TreeEntry> =
        std::collections::HashMap::new();
    for e in new_entries {
        new_map.insert(e.name.as_str(), e);
    }

    for entry in new_entries {
        let path = if prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{}/{}", prefix, entry.name)
        };

        match old_map.get(entry.name.as_str()) {
            None => {
                if entry.kind == EntryKind::Tree {
                    let mut added =
                        diff_tree_entries_inner(&entry.id, &path, DiffKind::Added, object_store)
                            .await;
                    diffs.append(&mut added);
                } else {
                    diffs.push(FileDiff {
                        path,
                        kind: DiffKind::Added,
                    });
                }
            }
            Some(old) if old.id != entry.id || old.kind != entry.kind => {
                match (old.kind == EntryKind::Tree, entry.kind == EntryKind::Tree) {
                    // Directory to directory: recurse so every changed child is
                    // reported, not just the directory path.
                    (true, true) => {
                        if let (Ok(old_sub), Ok(new_sub)) = (
                            object_store.get_tree(&TreeId(old.id.clone())).await,
                            object_store.get_tree(&TreeId(entry.id.clone())).await,
                        ) {
                            let mut sub = Box::pin(diff_snapshots_recursive(
                                &old_sub.0,
                                &new_sub.0,
                                &path,
                                object_store,
                            ))
                            .await;
                            diffs.append(&mut sub);
                        } else {
                            diffs.push(FileDiff {
                                path,
                                kind: DiffKind::Modified,
                            });
                        }
                    }
                    // A file replaced by a directory: the file is gone and
                    // every leaf of the new tree is an addition. Reporting one
                    // `Modified` for the directory would hide the whole subtree.
                    (false, true) => {
                        diffs.push(FileDiff {
                            path: path.clone(),
                            kind: DiffKind::Deleted,
                        });
                        let mut added = diff_tree_entries_inner(
                            &entry.id,
                            &path,
                            DiffKind::Added,
                            object_store,
                        )
                        .await;
                        diffs.append(&mut added);
                    }
                    // A directory replaced by a file: every leaf of the old
                    // tree is gone and the file itself is an addition.
                    (true, false) => {
                        let mut deleted = diff_tree_entries_inner(
                            &old.id,
                            &path,
                            DiffKind::Deleted,
                            object_store,
                        )
                        .await;
                        diffs.append(&mut deleted);
                        diffs.push(FileDiff {
                            path,
                            kind: DiffKind::Added,
                        });
                    }
                    // Two file-like leaves at the same path (a mode change, a
                    // symlink now a file): one modified path.
                    (false, false) => {
                        diffs.push(FileDiff {
                            path,
                            kind: DiffKind::Modified,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    for entry in old_entries {
        if !new_map.contains_key(entry.name.as_str()) {
            let path = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{}/{}", prefix, entry.name)
            };
            if entry.kind == EntryKind::Tree {
                let mut deleted =
                    diff_tree_entries_inner(&entry.id, &path, DiffKind::Deleted, object_store)
                        .await;
                diffs.append(&mut deleted);
            } else {
                diffs.push(FileDiff {
                    path,
                    kind: DiffKind::Deleted,
                });
            }
        }
    }

    diffs
}

async fn diff_tree_entries_inner<O: ObjectStore>(
    entry_id: &str,
    prefix: &str,
    kind: DiffKind,
    store: &O,
) -> Vec<FileDiff> {
    let mut diffs = Vec::new();
    let mut stack: Vec<(String, String)> = Vec::new();
    stack.push((entry_id.to_string(), prefix.to_string()));

    while let Some((id, path)) = stack.pop() {
        if let Ok(sub) = store.get_tree(&TreeId(id)).await {
            for child in &sub.0 {
                let child_path = format!("{}/{}", path, child.name);
                if child.kind == EntryKind::Tree {
                    stack.push((child.id.clone(), child_path));
                } else {
                    diffs.push(FileDiff {
                        path: child_path,
                        kind,
                    });
                }
            }
        }
    }
    diffs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{EntryKind, RedbObjectStore, TreeEntries, TreeEntry};
    use std::sync::Arc;

    /// The PUBLISHED serde wire of `DiffKind` is part of libnoa's public API:
    /// a consumer reading `\"Added\"` must keep reading `\"Added\"`. The RPC
    /// lane's lowercase spelling lives in its own wire enum, so this pin is
    /// what keeps a future `rename_all` on the domain type from shipping
    /// silently (a review found exactly that change unguarded).
    #[test]
    fn diff_kind_serde_wire_is_stable() {
        assert_eq!(serde_json::to_value(DiffKind::Added).unwrap(), "Added");
        assert_eq!(
            serde_json::to_value(DiffKind::Modified).unwrap(),
            "Modified"
        );
        assert_eq!(serde_json::to_value(DiffKind::Deleted).unwrap(), "Deleted");
    }

    fn entry(name: &str, id: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Blob,
            id: id.to_string(),
        }
    }

    fn dir_entry(name: &str, id: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind: EntryKind::Tree,
            id: id.to_string(),
        }
    }

    fn make_store() -> (tempfile::TempDir, RedbObjectStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = redb::Database::builder()
            .create(tmp.path().join("diff.redb"))
            .unwrap();
        (tmp, RedbObjectStore::new(Arc::new(db)).unwrap())
    }

    async fn put_tree(store: &RedbObjectStore, entries: Vec<TreeEntry>) -> String {
        store.put_tree(&TreeEntries(entries)).await.unwrap().0
    }

    /// Paths and kinds of a diff, sorted by path so assertions do not depend
    /// on the walk order.
    fn sorted(diffs: Vec<FileDiff>) -> Vec<(String, DiffKind)> {
        let mut pairs: Vec<(String, DiffKind)> = diffs
            .into_iter()
            .map(|diff| (diff.path, diff.kind))
            .collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        pairs
    }

    #[test]
    fn test_added() {
        let old = vec![];
        let new = vec![entry("a.rs", "hash1")];
        let diffs = diff_snapshots(&old, &new);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].kind, DiffKind::Added);
    }

    #[test]
    fn test_modified() {
        let old = vec![entry("a.rs", "hash1")];
        let new = vec![entry("a.rs", "hash2")];
        let diffs = diff_snapshots(&old, &new);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].kind, DiffKind::Modified);
    }

    #[test]
    fn test_deleted() {
        let old = vec![entry("a.rs", "hash1")];
        let new = vec![];
        let diffs = diff_snapshots(&old, &new);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].kind, DiffKind::Deleted);
    }

    #[test]
    fn test_unchanged() {
        let old = vec![entry("a.rs", "hash1")];
        let new = vec![entry("a.rs", "hash1")];
        let diffs = diff_snapshots(&old, &new);
        assert!(diffs.is_empty());
    }

    #[test]
    fn test_mixed() {
        let old = vec![
            entry("a.rs", "h1"),
            entry("b.rs", "h2"),
            entry("c.rs", "h3"),
        ];
        let new = vec![
            entry("a.rs", "h1"),
            entry("b.rs", "h2_changed"),
            entry("d.rs", "h4"),
        ];
        let diffs = diff_snapshots(&old, &new);
        assert_eq!(diffs.len(), 3);
        assert!(diffs
            .iter()
            .any(|d| d.path == "b.rs" && matches!(d.kind, DiffKind::Modified)));
        assert!(diffs
            .iter()
            .any(|d| d.path == "c.rs" && matches!(d.kind, DiffKind::Deleted)));
        assert!(diffs
            .iter()
            .any(|d| d.path == "d.rs" && matches!(d.kind, DiffKind::Added)));
    }

    // --- recursive diff: trees are walked, not reported as one path ---

    /// A file replaced by a directory: the file is deleted and every leaf of
    /// the new subtree (nested levels included) is added.
    #[tokio::test]
    async fn a_file_replaced_by_a_directory_is_a_delete_plus_its_children() {
        let (_tmp, store) = make_store();
        let leaf = put_tree(&store, vec![entry("b.txt", "b")]).await;
        let new_dir = put_tree(
            &store,
            vec![dir_entry("deeper", &leaf), entry("c.txt", "c")],
        )
        .await;

        let diffs = diff_snapshots_recursive(
            &[entry("a", "old-file")],
            &[dir_entry("a", &new_dir)],
            "",
            &store,
        )
        .await;

        assert_eq!(
            sorted(diffs),
            vec![
                ("a".to_string(), DiffKind::Deleted),
                ("a/c.txt".to_string(), DiffKind::Added),
                ("a/deeper/b.txt".to_string(), DiffKind::Added),
            ]
        );
    }

    /// A directory replaced by a file: every leaf of the old subtree is
    /// deleted and the replacement file is added.
    #[tokio::test]
    async fn a_directory_replaced_by_a_file_is_its_children_plus_an_add() {
        let (_tmp, store) = make_store();
        let leaf = put_tree(&store, vec![entry("b.txt", "b")]).await;
        let old_dir = put_tree(
            &store,
            vec![dir_entry("deeper", &leaf), entry("c.txt", "c")],
        )
        .await;

        let diffs = diff_snapshots_recursive(
            &[dir_entry("a", &old_dir)],
            &[entry("a", "new-file")],
            "",
            &store,
        )
        .await;

        assert_eq!(
            sorted(diffs),
            vec![
                ("a".to_string(), DiffKind::Added),
                ("a/c.txt".to_string(), DiffKind::Deleted),
                ("a/deeper/b.txt".to_string(), DiffKind::Deleted),
            ]
        );
    }

    /// Renaming a directory is a delete of its old path set plus an add of the
    /// new one; the directory path itself is never reported.
    #[tokio::test]
    async fn a_directory_rename_moves_every_child() {
        let (_tmp, store) = make_store();
        let leaf = put_tree(&store, vec![entry("x.txt", "x")]).await;
        // Same content, new name at the parent level.
        let old_dir = leaf.clone();
        let new_dir = leaf;

        let diffs = diff_snapshots_recursive(
            &[dir_entry("old", &old_dir)],
            &[dir_entry("new", &new_dir)],
            "",
            &store,
        )
        .await;

        assert_eq!(
            sorted(diffs),
            vec![
                ("new/x.txt".to_string(), DiffKind::Added),
                ("old/x.txt".to_string(), DiffKind::Deleted),
            ]
        );
    }

    /// A changed child inside a same-named directory is reported as that
    /// child, never as the directory.
    #[tokio::test]
    async fn a_nested_directory_change_reports_the_changed_child() {
        let (_tmp, store) = make_store();
        let old_leaf = put_tree(&store, vec![entry("x.txt", "old-x")]).await;
        let new_leaf = put_tree(&store, vec![entry("x.txt", "new-x")]).await;
        let old_dir = put_tree(&store, vec![dir_entry("sub", &old_leaf)]).await;
        let new_dir = put_tree(&store, vec![dir_entry("sub", &new_leaf)]).await;

        let diffs = diff_snapshots_recursive(
            &[dir_entry("d", &old_dir)],
            &[dir_entry("d", &new_dir)],
            "",
            &store,
        )
        .await;

        assert_eq!(
            sorted(diffs),
            vec![("d/sub/x.txt".to_string(), DiffKind::Modified)]
        );
    }

    /// Two file-like leaves at one path (blob -> executable) stay ONE modified
    /// path: the three-state contract of the flat diff is not narrowed.
    #[tokio::test]
    async fn a_file_like_kind_change_stays_one_modified_path() {
        let (_tmp, store) = make_store();
        let old = TreeEntry {
            name: "run.sh".to_string(),
            kind: EntryKind::Executable,
            id: "same-id".to_string(),
        };
        let new = TreeEntry {
            name: "run.sh".to_string(),
            kind: EntryKind::Blob,
            id: "same-id".to_string(),
        };

        let diffs = diff_snapshots_recursive(&[old], &[new], "", &store).await;

        assert_eq!(
            sorted(diffs),
            vec![("run.sh".to_string(), DiffKind::Modified)]
        );
    }
}
