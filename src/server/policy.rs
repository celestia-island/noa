//! Push policy (slice 5 of the seven-slice series): a repo-carried,
//! machine-readable `.noa/policy.toml` enforced by the SERVER at the
//! import wave — the layer that guards the actual invariants ("nothing
//! violating policy enters noa's authority or back-flows to the origin").
//!
//! Why the wave and not a pre-receive hook: the git transport accepts the
//! push into the scratch first (protocol-level acceptance), and the
//! immediate post-receive wave (slice 3) is the first point where noa
//! interprets the content. A violation there fails the wave LOUDLY and
//! reverts the offending scratch head to the origin tip — the pushed
//! content never enters noa's ref/snapshot system and never back-flows;
//! the pusher's next fetch shows the ref back at origin. This is
//! "eventual rejection" and it is documented as such.
//!
//! The policy file travels with the repository (committed at
//! `.noa/policy.toml`), so clones and mirrors carry the same rules —
//! AGENTS.md carries the human rules; policy.toml carries the enforced
//! ones.

use std::path::Path;

use serde::Deserialize;

/// The repo-carried policy. Absent file = everything disabled (a repo
/// that opts into nothing is checked for nothing) — the family repos
/// commit an explicit policy.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PushPolicy {
    #[serde(default)]
    pub push: Option<PushRules>,
    #[serde(default)]
    pub merge: Option<MergeRules>,
}

/// Merge-time rules (slice 7): the strong form of "declare on merge" —
/// the merge is BLOCKED until a verification claim exists server-side for
/// the PR head (a run record with kind "verify" and the head sha).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MergeRules {
    #[serde(default)]
    pub require_verify_claim: bool,
    /// The review gate (slice 3c): how many OTHER identities must have
    /// approved the PR (their latest verdict on the head being merged)
    /// before it may merge. `0` — the default, so every existing policy file
    /// parses unchanged — is no gate; while the gate is on, a latest
    /// `changes_requested` from another identity still blocks.
    #[serde(default)]
    pub required_approvals: u32,
}

impl MergeRules {
    pub fn weakening_of(&self, landed: &MergeRules) -> Vec<String> {
        let MergeRules {
            require_verify_claim,
            required_approvals,
        } = *self;
        let mut reasons = Vec::new();
        if landed.required_approvals < required_approvals {
            reasons.push(format!(
                "required_approvals {} -> {}",
                required_approvals, landed.required_approvals
            ));
        }
        if require_verify_claim && !landed.require_verify_claim {
            reasons.push("require_verify_claim true -> false".to_string());
        }
        reasons
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PushRules {
    /// Scan added/changed blob contents for credential shapes (PEM
    /// blocks, known token prefixes) and reject the push.
    #[serde(default)]
    pub block_credentials: bool,
    /// Require every new commit subject to match the family format:
    /// `<gitmoji> Capitalized summary.` (emoji first, space, capital).
    #[serde(default)]
    pub commit_message_format: Option<String>, // "gitmoji" | others later
}

/// Reads the policy from a git tree (`git show <rev>:.noa/policy.toml`).
/// Missing file → default (empty) policy.
pub fn load_policy(scratch: &Path, rev: &str) -> PushPolicy {
    let out = std::process::Command::new("git")
        .args([
            "-C",
            scratch.to_str().unwrap_or_default(),
            "show",
            &format!("{rev}:.noa/policy.toml"),
        ])
        .output();
    let Ok(out) = out else {
        return PushPolicy::default();
    };
    if !out.status.success() {
        return PushPolicy::default();
    }
    toml::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap_or_else(|e| {
        tracing::warn!("policy.toml malformed, treating as empty: {e}");
        PushPolicy::default()
    })
}

/// One policy violation.
#[derive(Debug)]
pub struct Violation {
    pub check: &'static str,
    pub detail: String,
}

/// Checks one branch update (`old..new`) against the policy read from the
/// NEW tree. Returns the violations (empty = clean).
pub fn check_update(scratch: &Path, old: &str, new: &str, policy: &PushPolicy) -> Vec<Violation> {
    let mut violations = Vec::new();
    let Some(rules) = &policy.push else {
        return violations;
    };
    let range = format!("{old}..{new}");

    // Credential scan: changed files' contents at the NEW tree.
    if rules.block_credentials {
        if let Ok(out) = std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap_or_default(),
                "diff",
                "--name-only",
                "--diff-filter=ACMRT",
                &range,
            ])
            .output()
        {
            if out.status.success() {
                for path in String::from_utf8_lossy(&out.stdout).lines() {
                    if path.trim().is_empty() {
                        continue;
                    }
                    if let Ok(blob) = std::process::Command::new("git")
                        .args([
                            "-C",
                            scratch.to_str().unwrap_or_default(),
                            "show",
                            &format!("{new}:{path}"),
                        ])
                        .output()
                    {
                        if blob.status.success() {
                            if let Some(hit) = credential_shape(&blob.stdout) {
                                violations.push(Violation {
                                    check: "block_credentials",
                                    detail: format!("{path}: {hit}"),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Commit-message format.
    if rules.commit_message_format.as_deref() == Some("gitmoji") {
        if let Ok(out) = std::process::Command::new("git")
            .args([
                "-C",
                scratch.to_str().unwrap_or_default(),
                "log",
                "--format=%s",
                &range,
            ])
            .output()
        {
            if out.status.success() {
                for subject in String::from_utf8_lossy(&out.stdout).lines() {
                    if !subject_is_gitmoji(subject) {
                        violations.push(Violation {
                            check: "commit_message_format",
                            detail: format!(
                                "{subject:?} does not match `<gitmoji> Capitalized summary.`"
                            ),
                        });
                    }
                }
            }
        }
    }

    violations
}

/// `<gitmoji> Capitalized…`: starts with a non-ASCII char (the emoji),
/// then a space, then an ASCII uppercase letter.
fn subject_is_gitmoji(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii() {
        return false;
    }
    let Some(second) = chars.next() else {
        return false;
    };
    second == ' ' && chars.next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Conservative credential shapes — high precision over recall (a false
/// rejection blocks legitimate work; a miss is caught by the family's
/// human lane).
fn credential_shape(content: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(content);
    const PATTERNS: [(&str, &str); 5] = [
        ("-----BEGIN RSA PRIVATE KEY-----", "PEM private key"),
        ("-----BEGIN OPENSSH PRIVATE KEY-----", "OpenSSH private key"),
        ("-----BEGIN EC PRIVATE KEY-----", "EC private key"),
        ("-----BEGIN PRIVATE KEY-----", "PEM private key"),
        ("ghp_", "GitHub PAT (ghp_…)"),
    ];
    for (needle, label) in PATTERNS {
        if text.contains(needle) {
            return Some(label);
        }
    }
    None
}

/// What a NOA snapshot tree says about its policy.
///
/// An ABSENT file is not an error: it is the empty policy (a repo that opts
/// into nothing is checked for nothing). A file that does not PARSE is
/// reported rather than defaulted -- the merge gate fails CLOSED on it
/// ([`crate::server::pr_handlers::merge_pr`]) instead of silently reading
/// a weakened or missing gate, which is exactly what a broken `[merge]`
/// section would otherwise buy its author.
#[derive(Debug, Clone)]
pub enum PolicyRead {
    Parsed(PushPolicy),
    /// The TOML failed to parse; the parser's own message.
    Malformed(String),
}

impl PolicyRead {
    /// The rules, or `None` when the file is unreadable.
    pub fn rules(self) -> Option<PushPolicy> {
        match self {
            PolicyRead::Parsed(policy) => Some(policy),
            PolicyRead::Malformed(_) => None,
        }
    }

    /// The parser's message when the policy is malformed.
    pub fn malformed_message(&self) -> Option<&str> {
        match self {
            PolicyRead::Parsed(_) => None,
            PolicyRead::Malformed(message) => Some(message),
        }
    }
}

/// The one path the policy lives at, committed in the repository.
pub const POLICY_PATH: &str = ".noa/policy.toml";

/// The reason a merge is blocked on a malformed policy, for the merge's 422
/// body and the summary's `blocking` list alike: the parser's where-and-what
/// on one line (its first line is the location, its last the finding; the
/// source snippet in between is dropped), naming the file to fix.
pub fn unreadable_reason(message: &str) -> String {
    format!(
        "base policy is unreadable: {} ({POLICY_PATH})",
        toml_diagnostic(message)
    )
}

/// The parser's where-and-what on one line for a policy the MERGE would
/// land: the base is readable here, the merged tree is what is broken, and a
/// message that says "base" sends the author to fix the wrong tree.
pub fn merged_unreadable_reason(message: &str) -> String {
    format!(
        "the merged policy is unreadable: {} ({POLICY_PATH} on the merged tree)",
        toml_diagnostic(message)
    )
}

fn toml_diagnostic(message: &str) -> String {
    let lines = message
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    match (lines.first(), lines.last()) {
        (Some(first), Some(last)) if first != last => format!("{first}: {last}"),
        (Some(only), _) => only.to_string(),
        (None, _) => "unreadable".to_string(),
    }
}

/// Reads the policy from a NOA snapshot tree -- the merge-time source (the
/// BASE workspace's content governs the merge). Only the exact
/// [`POLICY_PATH`] is accepted, in either of the two storage shapes the tree
/// can carry: a flat root entry named `.noa/policy.toml` (the importer's
/// form) or a root `.noa` tree holding a `policy.toml` blob (the snapshot
/// engine's nested form). A `policy.toml` at any OTHER depth -- a stray
/// `docs/…` or a planted `zzz/…` -- is just another file: it never shadows
/// the real one.
///
/// A store read that fails is an error (the caller maps a missing snapshot
/// to its typed 404); it is never read as "no policy".
///
/// What the tree lookup found. `NotAFile`/`Conflicting` are ambiguities the
/// gate must REFUSE rather than resolve by picking one — a policy the author
/// can dodge by adding a second file is not a policy.
enum Lookup {
    Found(Vec<u8>),
    Absent,
    NotAFile(&'static str),
    Conflicting,
}

pub async fn load_policy_from_noa_tree<O>(store: &O, tree_hash: &str) -> anyhow::Result<PolicyRead>
where
    O: crate::object::ObjectStore + Clone + 'static,
{
    use crate::object::{BlobId, EntryKind, TreeId};
    let store = store.clone();
    let root = TreeId(tree_hash.to_string());
    let found = tokio::task::spawn(async move {
        let tree = store.get_tree(&root).await?;
        // A file's KIND is the git mode it was imported with: a policy.toml
        // committed as executable (100755) arrives as `Executable`, and a
        // loader that only took `Blob` would silently parse a DEFAULT policy
        // — fail-OPEN on exactly the file the merge gate exists to read. Both
        // regular-file kinds are content; anything else at that path is NOT a
        // policy and is reported (`Malformed`), never defaulted.
        let is_file = |e: &crate::object::TreeEntry| {
            matches!(e.kind, EntryKind::Blob | EntryKind::Executable)
        };
        // BOTH legitimate shapes are collected. Reading only the first found
        // let one landed PR pin a flat `.noa/policy.toml` next to a nested
        // one with a stricter rule: the gate read the flat file and the
        // stricter policy never governed anything. TWO SHAPES AT ALL are the
        // ambiguity a gate must refuse -- even agreeing content: the next
        // single-shape edit would leave a disagreement the gate reports on
        // every merge afterwards, with no obvious cause.
        let mut flat: Option<String> = None;
        let mut nested: Option<String> = None;
        for entry in tree.0.iter() {
            if entry.name == POLICY_PATH {
                if !is_file(entry) {
                    return Ok::<Lookup, anyhow::Error>(Lookup::NotAFile(POLICY_PATH));
                }
                flat = Some(entry.id.clone());
            } else if entry.name == ".noa" {
                // A `.noa` entry that is NOT a tree (a symlink, a submodule
                // gitlink, or a plain blob) is not a policy directory. The
                // old `kind == Tree` guard skipped it and the read fell
                // through to `Absent` -- fail OPEN on exactly the entry a
                // push can convert from the real directory.
                if entry.kind != EntryKind::Tree {
                    return Ok::<Lookup, anyhow::Error>(Lookup::NotAFile(".noa"));
                }
                let children = store.get_tree(&TreeId(entry.id.clone())).await?;
                for child in children.0.iter() {
                    if child.name == "policy.toml" {
                        if !is_file(child) {
                            return Ok::<Lookup, anyhow::Error>(Lookup::NotAFile(
                                ".noa/policy.toml",
                            ));
                        }
                        nested = Some(child.id.clone());
                    }
                }
            }
        }
        match (flat, nested) {
            (Some(_), Some(_)) => Ok::<Lookup, anyhow::Error>(Lookup::Conflicting),
            (Some(id), None) | (None, Some(id)) => {
                Ok(Lookup::Found(store.get_blob(&BlobId(id)).await?))
            }
            (None, None) => Ok(Lookup::Absent),
        }
    })
    .await
    .map_err(|e| anyhow::anyhow!("policy read task panicked: {e}"))??;
    Ok(match found {
        Lookup::Found(bytes) => match toml::from_str(&String::from_utf8_lossy(&bytes)) {
            Ok(policy) => PolicyRead::Parsed(policy),
            Err(error) => {
                tracing::warn!("{POLICY_PATH} malformed on the base tree: {error}");
                PolicyRead::Malformed(error.to_string())
            }
        },
        Lookup::Absent => PolicyRead::Parsed(PushPolicy::default()),
        Lookup::NotAFile(path) => {
            let detail = if path == ".noa" {
                ".noa is not a directory tree".to_string()
            } else {
                format!("{path} is not a regular file")
            };
            tracing::warn!("{detail} — refusing to default the policy");
            PolicyRead::Malformed(detail)
        }
        Lookup::Conflicting => {
            tracing::warn!(
                "both policy shapes are present (root {POLICY_PATH} entry and a nested .noa tree) — refusing to pick one"
            );
            PolicyRead::Malformed(format!(
                "both policy shapes are present: root {POLICY_PATH} (a single root entry) and nested {POLICY_PATH} (inside the .noa tree); keep exactly one"
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::object::{EntryKind, ObjectStore, RedbObjectStore, TreeEntries, TreeEntry};

    async fn store() -> (tempfile::TempDir, RedbObjectStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let db = Arc::new(
            redb::Database::builder()
                .create(tmp.path().join("policy.redb"))
                .unwrap(),
        );
        let store = RedbObjectStore::new(db).unwrap();
        (tmp, store)
    }

    fn entry(name: &str, kind: EntryKind, id: &str) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            kind,
            id: id.to_string(),
        }
    }

    async fn blob(store: &RedbObjectStore, content: &[u8]) -> String {
        store.put_blob(content).await.unwrap().0
    }

    async fn tree(store: &RedbObjectStore, entries: Vec<TreeEntry>) -> String {
        store.put_tree(&TreeEntries(entries)).await.unwrap().0
    }

    async fn read(store: &RedbObjectStore, tree_hash: &str) -> PolicyRead {
        load_policy_from_noa_tree(store, tree_hash).await.unwrap()
    }

    #[tokio::test]
    async fn an_executable_policy_still_reads_as_a_policy() {
        // A policy.toml committed with mode 100755 imports as `Executable`.
        // Reading only `Blob` would parse a DEFAULT policy (required 0) and
        // fail OPEN on exactly the file the merge gate depends on.
        let (_tmp, store) = store().await;
        let policy = blob(&store, b"[merge]\nrequired_approvals = 3\n").await;
        let flat = tree(
            &store,
            vec![entry(POLICY_PATH, EntryKind::Executable, &policy)],
        )
        .await;
        let PolicyRead::Parsed(parsed) = read(&store, &flat).await else {
            panic!("an executable policy must parse, not default");
        };
        assert_eq!(parsed.merge.unwrap().required_approvals, 3);

        let dir = tree(
            &store,
            vec![entry("policy.toml", EntryKind::Executable, &policy)],
        )
        .await;
        let nested = tree(&store, vec![entry(".noa", EntryKind::Tree, &dir)]).await;
        let PolicyRead::Parsed(parsed) = read(&store, &nested).await else {
            panic!("an executable policy must parse, not default");
        };
        assert_eq!(parsed.merge.unwrap().required_approvals, 3);
    }

    #[tokio::test]
    async fn a_symlinked_policy_is_not_followed_and_never_defaults_the_gate() {
        // A symlink is not a policy file. The read must report Malformed (the
        // callers fail CLOSED) instead of falling back to the default policy,
        // which would silently switch both gates off.
        let (_tmp, store) = store().await;
        let target = blob(&store, b"/etc/policy.toml").await;
        let flat = tree(
            &store,
            vec![entry(POLICY_PATH, EntryKind::Symlink, &target)],
        )
        .await;
        match read(&store, &flat).await {
            PolicyRead::Malformed(reason) => assert!(
                reason.contains("not a regular file"),
                "unexpected reason: {reason}"
            ),
            PolicyRead::Parsed(_) => {
                panic!("a policy symlink must be reported, never defaulted")
            }
        }
    }

    #[tokio::test]
    async fn two_disagreeing_policy_shapes_are_refused() {
        // The flat and the nested form can coexist in one tree (an importer
        // writes whichever it saw). Picking the flat one first let a landed PR
        // pin `required_approvals = 0` beside a stricter nested policy, and
        // the stricter rule then governed nothing — silently, forever.
        let (_tmp, store) = store().await;
        let lax = blob(&store, b"[merge]\nrequired_approvals = 0\n").await;
        let strict = blob(&store, b"[merge]\nrequired_approvals = 4\n").await;
        let dir = tree(&store, vec![entry("policy.toml", EntryKind::Blob, &strict)]).await;
        let both = tree(
            &store,
            vec![
                entry(POLICY_PATH, EntryKind::Blob, &lax),
                entry(".noa", EntryKind::Tree, &dir),
            ],
        )
        .await;
        match read(&store, &both).await {
            PolicyRead::Malformed(reason) => {
                // The two shapes are NAMED, not the same path printed twice:
                // "root .noa/policy.toml" vs "nested .noa/policy.toml".
                assert!(reason.contains("root .noa/policy.toml"), "{reason}");
                assert!(reason.contains("nested .noa/policy.toml"), "{reason}");
                assert!(reason.contains("keep exactly one"), "{reason}");
            }
            PolicyRead::Parsed(_) => panic!("two policy shapes must not be resolved silently"),
        }

        // TWO SHAPES AT ALL are refused, even with identical content: the
        // next single-shape edit would otherwise leave a disagreement the
        // gate reports on every merge afterwards, with no obvious cause.
        let same_dir = tree(&store, vec![entry("policy.toml", EntryKind::Blob, &lax)]).await;
        let both_same = tree(
            &store,
            vec![
                entry(POLICY_PATH, EntryKind::Blob, &lax),
                entry(".noa", EntryKind::Tree, &same_dir),
            ],
        )
        .await;
        match read(&store, &both_same).await {
            PolicyRead::Malformed(reason) => {
                assert!(
                    reason.contains("both policy shapes are present"),
                    "{reason}"
                )
            }
            PolicyRead::Parsed(_) => {
                panic!("two shapes with identical content must still be refused")
            }
        }

        // The refusal is a GATE-CLOSED read: the callers 422 on it.
        assert!(read(&store, &both_same).await.rules().is_none());
    }

    /// A `.noa` entry that is not a tree (a symlink, a gitlink submodule, or
    /// a plain blob) is not a policy directory. The old `kind == Tree` guard
    /// skipped it and the read fell through to `Absent` — the DEFAULT policy,
    /// gate off — on exactly the entry a push can convert from the real
    /// policy directory.
    #[tokio::test]
    async fn a_dot_noa_that_is_not_a_tree_fails_closed() {
        let (_tmp, store) = store().await;
        let target = blob(&store, b"/etc").await;
        let content = blob(&store, b"[merge]\nrequired_approvals = 0\n").await;
        for (kind, id) in [
            (EntryKind::Symlink, target.as_str()),
            (
                EntryKind::Gitlink,
                "0123456789abcdef0123456789abcdef01234567",
            ),
            (EntryKind::Blob, content.as_str()),
        ] {
            let root = tree(
                &store,
                vec![
                    entry(".noa", kind, id),
                    entry("a.txt", EntryKind::Blob, &content),
                ],
            )
            .await;
            match read(&store, &root).await {
                PolicyRead::Malformed(reason) => assert!(
                    reason.contains(".noa") && reason.contains("not a directory tree"),
                    "unexpected reason: {reason}"
                ),
                PolicyRead::Parsed(_) => {
                    panic!("a non-tree .noa entry must be reported, never read as no policy")
                }
            }
        }
    }

    #[tokio::test]
    async fn the_exact_path_is_read_in_both_storage_shapes() {
        let (_tmp, store) = store().await;
        let policy = blob(&store, b"[merge]\nrequired_approvals = 2\n").await;
        let a = blob(&store, b"a").await;

        // Flat: the importer's form, one root entry with a slash in its name.
        let flat = tree(
            &store,
            vec![
                entry("a.txt", EntryKind::Blob, &a),
                entry(POLICY_PATH, EntryKind::Blob, &policy),
            ],
        )
        .await;
        let PolicyRead::Parsed(parsed) = read(&store, &flat).await else {
            panic!("a well-formed policy must parse");
        };
        assert_eq!(parsed.merge.unwrap().required_approvals, 2);

        // Nested: the snapshot engine's form, a `.noa` tree holding the file.
        let dir = tree(&store, vec![entry("policy.toml", EntryKind::Blob, &policy)]).await;
        let nested = tree(&store, vec![entry(".noa", EntryKind::Tree, &dir)]).await;
        let PolicyRead::Parsed(parsed) = read(&store, &nested).await else {
            panic!("a well-formed policy must parse");
        };
        assert_eq!(parsed.merge.unwrap().required_approvals, 2);
    }

    /// A `policy.toml` anywhere else is just a file: the old depth-first
    /// "first found wins" search let a stray or planted copy shadow the
    /// real policy -- and with it the approval gate.
    #[tokio::test]
    async fn a_policy_file_at_any_other_path_never_shadows_the_real_one() {
        let (_tmp, store) = store().await;
        let weak = blob(&store, b"[merge]\nrequired_approvals = 0\n").await;
        let a = blob(&store, b"a").await;
        let stray_dir = tree(&store, vec![entry("policy.toml", EntryKind::Blob, &weak)]).await;

        // No real policy: a bare `policy.toml` at the root and copies under
        // `docs/` and `zzz/` are ignored -- the empty policy, not a gate of 0.
        let stray = tree(
            &store,
            vec![
                entry("a.txt", EntryKind::Blob, &a),
                entry("policy.toml", EntryKind::Blob, &weak),
                entry("docs", EntryKind::Tree, &stray_dir),
                entry("zzz", EntryKind::Tree, &stray_dir),
            ],
        )
        .await;
        let PolicyRead::Parsed(parsed) = read(&store, &stray).await else {
            panic!("no real policy is the empty policy, not an error");
        };
        assert!(parsed.merge.is_none());

        // The real one wins over a planted one, wherever a walk would have
        // found the planted one first.
        let real = blob(&store, b"[merge]\nrequired_approvals = 3\n").await;
        let both = tree(
            &store,
            vec![
                entry("zzz", EntryKind::Tree, &stray_dir),
                entry(POLICY_PATH, EntryKind::Blob, &real),
            ],
        )
        .await;
        let PolicyRead::Parsed(parsed) = read(&store, &both).await else {
            panic!("a well-formed policy must parse");
        };
        assert_eq!(parsed.merge.unwrap().required_approvals, 3);
    }

    /// Malformed is REPORTED, never defaulted: a broken `[merge]` section
    /// must not read as "no gate". A wrong type is malformed too.
    #[tokio::test]
    async fn a_malformed_policy_is_reported_not_defaulted() {
        let (_tmp, store) = store().await;
        for broken in [
            "[merge\nrequired_approvals = 1\n",
            "[merge]\nrequired_approvals = \"one\"\n",
            "merge = 7\n",
        ] {
            let id = blob(&store, broken.as_bytes()).await;
            let root = tree(&store, vec![entry(POLICY_PATH, EntryKind::Blob, &id)]).await;
            let loaded = read(&store, &root).await;
            assert!(matches!(loaded, PolicyRead::Malformed(_)), "{broken:?}");
            assert!(loaded.malformed_message().is_some(), "{broken:?}");
        }
    }

    /// A tree the store does not have is an error, never "no policy".
    #[tokio::test]
    async fn a_missing_tree_is_an_error_not_an_empty_policy() {
        let (_tmp, store) = store().await;
        let err = load_policy_from_noa_tree(&store, "noa_missing_tree")
            .await
            .unwrap_err();
        assert!(crate::error::is_object_not_found(&err), "{err}");
    }
}
