//! Files arranged in folders.

use gpui::SharedString;
use verso_core::RepoPath;

/// A folder and everything in it. The root has no name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    /// Several names if each folder holds nothing but the next.
    name: SharedString,
    /// The full path, ending in a slash.
    path: SharedString,
    folders: Vec<Folder>,
    files: Vec<File>,
    /// How many files inside have changed.
    changed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct File {
    name: SharedString,
    path: RepoPath,
    change: Option<usize>,
}

/// One visible line of a tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Folder {
        depth: usize,
        name: SharedString,
        path: SharedString,
        changed: usize,
        open: bool,
    },
    File {
        depth: usize,
        name: SharedString,
        path: RepoPath,
        /// The file's place in the list of changes, if it has changed.
        change: Option<usize>,
    },
    /// Where the reader types the name of something new.
    Name { depth: usize },
}

impl Folder {
    /// Arranges files, each with its place in the list of changes.
    pub fn new(files: impl IntoIterator<Item = (RepoPath, Option<usize>)>) -> Self {
        Self::with_empty(files, Vec::new())
    }

    /// The same with folders that hold no files, each ending in a slash.
    pub fn with_empty(
        files: impl IntoIterator<Item = (RepoPath, Option<usize>)>,
        empty: Vec<String>,
    ) -> Self {
        let named = files.into_iter().map(|(path, change)| {
            let name = path.to_string();
            (name, path, change)
        });
        let empty = empty.into_iter();
        let empty = empty.map(|path| (path.clone(), RepoPath::new(path), None));
        let mut files: Vec<_> = named.chain(empty).collect();
        files.sort_unstable();
        files.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                kept.2 = kept.2.or(next.2);
            }
            same
        });
        Self::from_sorted("", &files)
    }

    /// The same tree with more files, and folders that end in a slash.
    pub fn with_more(
        &self,
        files: impl IntoIterator<Item = RepoPath>,
        mut folders: Vec<String>,
    ) -> Self {
        let mut all = Vec::new();
        self.add_files(&mut all);
        self.for_each_empty(&mut |folder| folders.push(folder.to_owned()));
        all.extend(files.into_iter().map(|path| (path, None)));
        Self::with_empty(all, folders)
    }

    fn add_files(&self, files: &mut Vec<(RepoPath, Option<usize>)>) {
        for folder in &self.folders {
            folder.add_files(files);
        }
        let own = self.files.iter();
        files.extend(own.map(|file| (file.path.clone(), file.change)));
    }

    /// Builds the folder whose full path is `path` from the files inside it.
    fn from_sorted(path: &str, mut files: &[(String, RepoPath, Option<usize>)]) -> Self {
        let mut folder = Self {
            path: path.to_owned().into(),
            ..Self::default()
        };
        while let Some((full, repo_path, change)) = files.first() {
            let rest = &full[path.len()..];
            if rest.is_empty() {
                // This folder itself, as there is nothing in it.
                files = &files[1..];
                continue;
            }
            let Some(slash) = rest.find('/') else {
                folder.changed += usize::from(change.is_some());
                folder.files.push(File {
                    name: rest.to_owned().into(),
                    path: repo_path.clone(),
                    change: *change,
                });
                files = &files[1..];
                continue;
            };
            let child_path = &full[..=path.len() + slash];
            let end = files.partition_point(|(file, ..)| file.starts_with(child_path));
            // One that is listed itself keeps its own line.
            let listed = full == child_path;
            let mut child = Self::from_sorted(child_path, &files[..end]);
            files = &files[end..];
            let name = &rest[..slash];
            if !listed && child.files.is_empty() && child.folders.len() == 1 {
                child = child.folders.remove(0);
                child.name = format!("{name}/{}", child.name).into();
            } else {
                child.name = name.to_owned().into();
            }
            folder.changed += child.changed;
            folder.folders.push(child);
        }
        folder.folders.sort_by_cached_key(|f| f.name.to_lowercase());
        folder.files.sort_by_cached_key(|f| f.name.to_lowercase());
        folder
    }

    pub fn contains(&self, path: &RepoPath) -> bool {
        self.contains_named(path, &path.to_string())
    }

    fn contains_named(&self, path: &RepoPath, name: &str) -> bool {
        let inside = |folder: &&Self| name.starts_with(folder.path.as_ref());
        match self.folders.iter().find(inside) {
            Some(folder) => folder.contains_named(path, name),
            None => self.files.iter().any(|file| file.path == *path),
        }
    }

    /// Visits the path of every folder without anything in it.
    pub fn for_each_empty<'a>(&'a self, visit: &mut impl FnMut(&'a str)) {
        for folder in &self.folders {
            if folder.folders.is_empty() && folder.files.is_empty() {
                visit(&folder.path);
            }
            folder.for_each_empty(visit);
        }
    }

    /// Visits every file, and whether it has changed.
    pub fn for_each<'a>(&'a self, visit: &mut impl FnMut(&'a RepoPath, bool)) {
        for folder in &self.folders {
            folder.for_each(visit);
        }
        for file in &self.files {
            visit(&file.path, file.change.is_some());
        }
    }

    /// The visible lines, given which folders are open.
    pub fn rows(&self, is_open: &impl Fn(&str) -> bool) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        self.add_rows(0, is_open, &mut rows);
        rows
    }

    fn add_rows(&self, depth: usize, is_open: &impl Fn(&str) -> bool, rows: &mut Vec<TreeRow>) {
        for folder in &self.folders {
            let open = is_open(&folder.path);
            rows.push(TreeRow::Folder {
                depth,
                name: folder.name.clone(),
                path: folder.path.clone(),
                changed: folder.changed,
                open,
            });
            if open {
                folder.add_rows(depth + 1, is_open, rows);
            }
        }
        rows.extend(self.files.iter().map(|file| TreeRow::File {
            depth,
            name: file.name.clone(),
            path: file.path.clone(),
            change: file.change,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(tree: &Folder, is_open: impl Fn(&str) -> bool) -> Vec<String> {
        let rows = tree.rows(&is_open).into_iter().map(|row| match row {
            TreeRow::Folder {
                depth,
                name,
                changed,
                ..
            } => format!("{}{name}/ {changed}", "  ".repeat(depth)),
            TreeRow::File { depth, name, .. } => format!("{}{name}", "  ".repeat(depth)),
            TreeRow::Name { .. } => unreachable!(),
        });
        rows.collect()
    }

    fn tree() -> Folder {
        let paths = [
            "a/b/c/one",
            "a/b/c/Two",
            "a-b/x",
            "a/b/d/three",
            "Zed",
            "main",
        ];
        let files = paths.into_iter().enumerate();
        Folder::new(files.map(|(index, path)| (RepoPath::new(path), (index < 3).then_some(index))))
    }

    #[test]
    fn folders_come_first_and_lone_ones_are_merged() {
        assert_eq!(
            draw(&tree(), |_| true),
            [
                "a-b/ 1",
                "  x",
                "a/b/ 2",
                "  c/ 2",
                "    one",
                "    Two",
                "  d/ 0",
                "    three",
                "main",
                "Zed",
            ]
        );
        assert_eq!(
            draw(&tree(), |path| path == "a/b/"),
            ["a-b/ 1", "a/b/ 2", "  c/ 2", "  d/ 0", "main", "Zed"]
        );
    }

    #[test]
    fn more_files_join_the_others() {
        let more = ["a/b/d/more", "main", "out/x"].map(RepoPath::new);
        let folders = ["out/", "out/sub/", "sole/", "sole/deep/"];
        let tree = tree().with_more(more, folders.map(String::from).to_vec());
        assert_eq!(
            draw(&tree, |path| path != "a-b/"),
            [
                "a-b/ 1",
                "a/b/ 2",
                "  c/ 2",
                "    one",
                "    Two",
                "  d/ 0",
                "    more",
                "    three",
                "out/ 0",
                "  sub/ 0",
                "  x",
                // It is not merged, as it was opened on its own.
                "sole/ 0",
                "  deep/ 0",
                "main",
                "Zed",
            ]
        );
    }

    #[test]
    fn empty_folders_have_their_place() {
        let files = [(RepoPath::new("a/one"), None)];
        let empty = ["a/new/", "b/c/", "b/d/"].map(String::from);
        let tree = Folder::with_empty(files, empty.to_vec());
        assert_eq!(
            draw(&tree, |_| true),
            ["a/ 0", "  new/ 0", "  one", "b/ 0", "  c/ 0", "  d/ 0"]
        );
        let mut found = Vec::new();
        tree.for_each_empty(&mut |path| found.push(path));
        assert_eq!(found, ["a/new/", "b/c/", "b/d/"]);
    }

    #[test]
    fn finds_files_in_merged_folders() {
        let contains = |path| tree().contains(&RepoPath::new(path));
        assert!(contains("a/b/d/three") && contains("a-b/x") && contains("Zed"));
        assert!(!contains("a/b") && !contains("a/b/d/four") && !contains("x"));
    }
}
