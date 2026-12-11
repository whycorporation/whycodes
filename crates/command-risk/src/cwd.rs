//! Following `cd` through a command line.
//!
//! A relative path means something only together with the directory the
//! command runs in. `cd ~ && rm -rf .` and `cd / ; rm -rf *` name nothing
//! alarming in their `rm`, and were judged against the project directory:
//! a recursive delete "inside the project", run without a prompt.
//!
//! Each segment after a `cd` is therefore rewritten before it is assessed:
//! the relative paths of the commands that take paths become absolute, so
//! every later check compares them with the project as it does any other
//! absolute path. When the target of the `cd` cannot be known (`cd $DIR`,
//! `cd -`, `popd`), they become paths under an unresolved variable, which the
//! path checks treat as outside the project.

use std::borrow::Cow;
use std::path::Path;

use crate::paths;
use crate::tokenize::{self, Segment, Word};

/// Stand-in directory after a `cd` nobody can follow. Any path under it has
/// an unresolved variable, which [`paths::classify`] reports as outside.
const UNKNOWN_DIR: &str = "$DIR_AFTER_CD";

/// Commands whose plain arguments are paths the checks look at. Arguments
/// of other commands are words (`git reset`, `kubectl delete`) and are left
/// as written.
const PATH_COMMANDS: &[&str] = &[
    "rm",
    "rmdir",
    "shred",
    "find",
    "dd",
    "truncate",
    "chmod",
    "chown",
    "mv",
    "cp",
    "install",
    "ln",
    "rsync",
    "scp",
    "tee",
    "touch",
    "sed",
    "perl",
    "curl",
    "wget",
    "tar",
    "unzip",
    "del",
    "erase",
    "rd",
    "ri",
    "remove-item",
];

/// The directory later commands of the line run in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Cwd {
    /// No `cd` yet: the directory the command line was started in.
    #[default]
    Start,
    /// After a `cd` to this directory (absolute, forward slashes).
    At(String),
    /// After a `cd` whose target is not known.
    Unknown,
}

impl Cwd {
    /// Update for the `cd` / `pushd` / `popd` in `segment`, if it is one.
    pub(crate) fn follow(&mut self, segment: &Segment, start: &Path, home: Option<&Path>) {
        // PowerShell's names for the same commands count too.
        let command = segment.command().unwrap_or_default();
        let named = |names: &[&str]| names.iter().any(|n| command.eq_ignore_ascii_case(n));
        if named(&["popd", "pop-location"]) {
            *self = Cwd::Unknown;
        }
        let enters = [
            "cd",
            "pushd",
            "chdir",
            "set-location",
            "sl",
            "push-location",
        ];
        if !named(&enters) {
            return;
        }
        // `-P` and cmd's `/d` are switches; a lone `-` is the previous directory.
        let switch = |t: &str| t != "-" && (t.starts_with('-') || t.eq_ignore_ascii_case("/d"));
        let target = segment.args().find(|w| !switch(&w.text));
        *self = match target {
            None => home.map_or(Cwd::Unknown, |h| Cwd::At(slashed(&h.to_string_lossy()))),
            Some(word) => self.entered(word, start, home),
        };
    }

    /// The directory `cd <word>` leads to from here.
    fn entered(&self, word: &Word, start: &Path, home: Option<&Path>) -> Cwd {
        let expanded = slashed(&paths::expand(&word.text, home));
        if word.dynamic || word.text == "-" || paths::has_unresolved_variable(&expanded) {
            return Cwd::Unknown;
        }
        if is_absolute(&expanded) {
            return Cwd::At(expanded);
        }
        match self {
            Cwd::Start => Cwd::At(join(&slashed(&start.to_string_lossy()), &expanded)),
            Cwd::At(dir) => Cwd::At(join(dir, &expanded)),
            Cwd::Unknown => Cwd::Unknown,
        }
    }

    /// `segment` as it reads from this directory: unchanged before any `cd`.
    pub(crate) fn relocate<'a>(&self, segment: &'a Segment) -> Cow<'a, Segment> {
        let dir = match self {
            Cwd::Start => return Cow::Borrowed(segment),
            Cwd::At(dir) => dir.as_str(),
            Cwd::Unknown => UNKNOWN_DIR,
        };
        let command = segment.command().unwrap_or_default();
        let named = |name: &str| command.eq_ignore_ascii_case(name);
        let takes_paths = PATH_COMMANDS.iter().any(|name| named(name));
        let redirects = || segment.words.iter().any(|w| tokenize::is_redirect(&w.text));
        // Most segments name no path the checks read: leave those as they are.
        if !takes_paths && !named("git") && !redirects() {
            return Cow::Borrowed(segment);
        }
        let args_from = segment.words.len() - segment.args().count();
        let mut words = segment.words.clone();
        let mut after_redirect = false;
        for word in words.iter_mut().skip(args_from) {
            let is_target =
                std::mem::replace(&mut after_redirect, tokenize::is_redirect(&word.text));
            if is_target || (takes_paths && !tokenize::is_redirect(&word.text)) {
                word.text = moved(&word.text, dir);
            }
        }
        // `find` without a search root searches the current directory.
        let rootless = words.get(args_from).is_none_or(|w| w.text.starts_with('-'));
        if named("find") && rootless {
            words.insert(args_from, Word::new(dir.to_string(), false));
        }
        // `git` works on the repository it is run in: say which one.
        if named("git") {
            let flag = Word::new("-C".to_string(), false);
            words.splice(
                args_from..args_from,
                [flag, Word::new(dir.to_string(), false)],
            );
        }
        Cow::Owned(Segment { words })
    }
}

/// `text` as a path under `dir`, when it is a relative path. Flags, absolute
/// paths and paths that start with a variable or `~` are left as written;
/// `dd`'s `of=<path>` keeps its key.
fn moved(text: &str, dir: &str) -> String {
    if let Some(path) = text.strip_prefix("of=") {
        return format!("of={}", moved(path, dir));
    }
    let fixed =
        text.is_empty() || text.starts_with(['-', '~', '$', '%']) || is_absolute(&slashed(text));
    if fixed {
        return text.to_string();
    }
    join(dir, &slashed(text))
}

fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

/// `/x`, or a drive path such as `C:/x` or `C:`.
fn is_absolute(path: &str) -> bool {
    let mut chars = path.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':');
    path.starts_with('/') || drive
}

fn join(dir: &str, relative: &str) -> String {
    format!("{}/{relative}", dir.trim_end_matches('/'))
}
