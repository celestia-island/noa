//! The single source of the server-side ref-name rules.
//!
//! Every ref the server stores or hands to a native client must satisfy
//! these rules: `handlers::push_refs` refuses writes that break them, and
//! repo create-empty composes `<repo>/<branch>` ref names that MUST pass
//! the same check before anything is stored (a ref the server lists but
//! the native read path refuses, or that `push_refs` would 400 on, is a
//! dead end for the client — the S1 finding this module closes). One
//! validator, two callers, no third variant.

/// Returns `Err(reason)` when `name` may not be stored as a server ref.
/// `Ok(())` means the name is valid everywhere the server uses ref names:
/// the `refs` table, `GET /api/v1/refs`, `POST /api/v1/refs`, and the
/// native client read path (`validate_selected_ref_name` mirrors these
/// rules on the pull side).
pub(crate) fn validate_ref_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 {
        return Err("ref name must be 1-128 characters".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("ref name contains control characters".to_string());
    }
    if name.starts_with('.') || name.starts_with('-') || name.ends_with('.') {
        return Err("ref name has invalid start/end character".to_string());
    }
    if name.contains("..") || name.contains('~') || name.contains('^') || name.contains(':') {
        return Err("ref name contains forbidden sequences".to_string());
    }
    for component in name.split('/') {
        if component.is_empty() {
            return Err("ref name contains empty component".to_string());
        }
        if component == "." || component == ".." {
            return Err("ref name contains '.' or '..' component".to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_ref_name;

    #[test]
    fn accepts_the_shapes_the_routes_and_clients_use() {
        for ok in [
            "hed-rsoc-platform/master",
            "mirror/hed-rsoc-platform/master",
            "a/b/c",
            "repo/feature/long-ish-branch-name",
        ] {
            assert_eq!(validate_ref_name(ok), Ok(()), "{ok:?} must be valid");
        }
        // A 128-byte name is the legal maximum.
        let max = "a".repeat(128);
        assert_eq!(validate_ref_name(&max), Ok(()));
    }

    #[test]
    fn refuses_length_and_control_characters() {
        assert!(validate_ref_name("").is_err());
        let over = "a".repeat(129);
        assert!(validate_ref_name(&over).is_err());
        assert!(validate_ref_name("a\0b").is_err());
        assert!(validate_ref_name("a\nb").is_err());
        assert!(validate_ref_name("a\rb").is_err());
        // Any control char, not just the three the HTTP shape listed.
        assert!(validate_ref_name("a\tb").is_err());
    }

    #[test]
    fn refuses_invalid_start_or_end() {
        for bad in [".lead", "-lead", "trail."] {
            assert!(validate_ref_name(bad).is_err(), "{bad:?}");
        }
        // The `..` substring rule fires on interior components too, exactly
        // like the legacy server validator this module mirrors.
        assert!(validate_ref_name("x/..hidden").is_err());
    }

    #[test]
    fn refuses_forbidden_sequences() {
        for bad in ["a..b", "a~b", "a^b", "a:b"] {
            assert!(validate_ref_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn refuses_empty_and_dot_components() {
        for bad in ["a//b", "a/", "/a", "a/./b", "a/../b", "/"] {
            assert!(validate_ref_name(bad).is_err(), "{bad:?}");
        }
    }
}
