//! What makes an update ours: the release key and the check against it, for
//! every platform's updater.

/// The minisign public key releases are signed with (the Tauri app's).
pub const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDM1NEM0QUJGNTNGQjdENTMKUldSVGZmdFR2MHBNTmZ4aUZYOFNxOXZKT0pTS0ZUbTdmUElvZkNGOFZuNzI1SFRjYTBWTzFqTnYK";

/// Verify `data` against a signature in the updater's form (base64-wrapped
/// minisign), with a public key in the same form.
pub fn verify(data: &[u8], signature: &str, pubkey: &str) -> Result<(), String> {
    use base64::Engine;
    let text = |b64: &str| -> Result<String, String> {
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|e| e.to_string())
    };
    let key = minisign_verify::PublicKey::decode(&text(pubkey)?).map_err(|e| format!("public key: {e}"))?;
    let sig = minisign_verify::Signature::decode(&text(signature)?).map_err(|e| format!("signature: {e}"))?;
    key.verify(data, &sig, true).map_err(|e| e.to_string())
}

/// Whether version `found` is above `current` ("2.1.5" over "2.1.4", and
/// over its own test build "2.1.5-3").
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn newer(found: &str, current: &str) -> bool {
    /// The numbers, then the test build's; none sorts above any.
    fn key(version: &str) -> Option<([u64; 3], u64)> {
        let (base, build) = match version.trim_start_matches('v').split_once('-') {
            Some((base, build)) => (base, build.parse().ok()?),
            None => (version.trim_start_matches('v'), u64::MAX),
        };
        let numbers: Vec<u64> = base.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        Some((numbers.try_into().ok()?, build))
    }
    matches!((key(found), key(current)), (Some(found), Some(current)) if found > current)
}

#[cfg(test)]
mod tests {
    use super::newer;

    #[test]
    fn only_a_higher_version_is_an_update() {
        assert!(newer("2.1.5", "2.1.4"));
        assert!(newer("v2.2.0", "2.1.10"));
        assert!(newer("2.1.10", "2.1.9"));
        assert!(newer("2.1.5", "2.1.5-3"), "a release over its test build");
        assert!(!newer("2.1.5", "2.1.5"));
        assert!(!newer("2.1.4", "2.1.5"));
        assert!(!newer("2.1.5-3", "2.1.5"));
        assert!(!newer("nonsense", "2.1.5"));
        assert!(!newer("", "2.1.5"));
    }
}
