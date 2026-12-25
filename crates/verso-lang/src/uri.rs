use std::path::{Path, PathBuf};
use url::Url;

pub(crate) fn from_path(path: &Path) -> Option<lsp_types::Uri> {
    Url::from_file_path(path).ok()?.as_str().parse().ok()
}

/// The path of a `file:` URI, or `None` for anything else.
///
/// Servers may spell a URI differently from the client, so compare paths
/// rather than URIs.
pub(crate) fn to_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    (url.scheme() == "file").then_some(())?;
    url.to_file_path().ok().map(normalize)
}

/// Gives Windows drive letters one spelling, since servers disagree on case.
pub(crate) fn normalize(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && text.as_bytes().get(1) == Some(&b':')
    {
        let (drive, rest) = text.split_at(1);
        return PathBuf::from(drive.to_ascii_uppercase() + rest);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_survive_a_round_trip() {
        #[cfg(windows)]
        let path = Path::new(r"C:\a b\ñ#%.rs");
        #[cfg(not(windows))]
        let path = Path::new("/a b/ñ#%.rs");
        let uri = from_path(path).unwrap();
        assert_eq!(to_path(uri.as_str()).as_deref(), Some(path));
    }

    #[cfg(windows)]
    #[test]
    fn drive_letters_have_one_spelling() {
        let expected = Some(PathBuf::from(r"C:\a.rs"));
        assert_eq!(to_path("file:///c%3A/a.rs"), expected);
        assert_eq!(to_path("file:///C:/a.rs"), expected);
    }

    #[test]
    fn rejects_other_schemes_and_relative_paths() {
        assert_eq!(to_path("untitled:x"), None);
        assert!(from_path(Path::new("relative.rs")).is_none());
    }
}
