//! The Steam Input layout every PC game tile gets (right trackpad as a mouse), ADR-0024.
//!
//! Steam looks a tile's layout up by a key derived from the shortcut name: the name in lower case with the colons
//! removed (`Love & Sex: First Base` -> `love & sex first base`). The layout file is a copy of a template whose
//! `usercloud://<key>/controller_neptune` URL names the new key.

pub const LAYOUT_FILE: &str = "controller_neptune";
const URL_SCHEME: &str = "usercloud://";

pub fn layout_key(shortcut_name: &str) -> String {
    shortcut_name.to_lowercase().replace(':', "")
}

/// A key is used as a folder name: it must be a single, plain path component.
pub fn is_safe_key(key: &str) -> bool {
    !key.is_empty() && key != "." && key != ".." && !key.contains('/') && !key.contains('\0') && !key.contains('\\')
}

pub fn config_url(key: &str) -> String {
    format!("{URL_SCHEME}{key}/{LAYOUT_FILE}")
}

/// The template with every `usercloud://<old key>/` replaced by the new key. Everything else stays byte for byte.
pub fn rewrite_template(template: &str, key: &str) -> String {
    let mut out = String::with_capacity(template.len() + key.len());
    let mut rest = template;
    while let Some(at) = rest.find(URL_SCHEME) {
        let (before, after) = rest.split_at(at + URL_SCHEME.len());
        out.push_str(before);
        match after.find('/') {
            Some(slash) if !after[..slash].contains('"') => {
                out.push_str(key);
                rest = &after[slash..];
            }
            _ => rest = after,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_drop_only_the_colon() {
        assert_eq!(layout_key("Love & Sex: First Base"), "love & sex first base");
        assert_eq!(layout_key("Project: Possible"), "project possible");
        assert_eq!(layout_key("Star Knightess Aura (Demo)"), "star knightess aura (demo)");
        assert_eq!(layout_key("Shawn's Story"), "shawn's story");
    }

    #[test]
    fn unsafe_keys() {
        assert!(is_safe_key("love & sex first base"));
        for bad in ["", ".", "..", "a/b", "../x", "a\\b", "a\0b"] {
            assert!(!is_safe_key(bad), "{bad:?}");
        }
        assert_eq!(config_url("a b"), "usercloud://a b/controller_neptune");
    }

    #[test]
    fn the_template_url_is_retargeted_and_the_rest_untouched() {
        let template = "\"controller_mappings\"\n{\n\t\"title\"\t\"Mouse\"\n\t\"url\"\t\"usercloud://paprika trainer/controller_neptune\"\n\t\"x\"\t\"usercloud://\"\n}\n";
        let out = rewrite_template(template, "queen trainer");
        assert!(out.contains("\"usercloud://queen trainer/controller_neptune\""));
        assert!(!out.contains("paprika"));
        assert!(out.contains("\"usercloud://\""), "a scheme without a folder is left alone");
        assert_eq!(out.len() as isize - template.len() as isize, "queen trainer".len() as isize - "paprika trainer".len() as isize);
        assert_eq!(rewrite_template("no url here", "k"), "no url here");
    }
}
