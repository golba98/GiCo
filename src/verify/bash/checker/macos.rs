//! Programs that only macOS has.

use std::path::Path;

use super::arguments::in_place_word;
use super::{Checker, Target};
use crate::platform::{self, System};
use crate::verify::bash::lexer::Word;
use crate::verify::bash::programs::{has, options};

/// Actions of `diskutil` that destroy what is on a disk.
const ERASES: &[&str] = &[
    "deletecontainer",
    "deletevolume",
    "deletevolumegroup",
    "delete",
    "erasedisk",
    "eraseoptical",
    "erasevolume",
    "mergepartitions",
    "partitiondisk",
    "randomdisk",
    "reformat",
    "secureerase",
    "splitpartition",
    "zerodisk",
];

/// Actions of `diskutil` that change nothing on a disk.
const HARMLESS: &[&str] = &[
    "activity",
    "eject",
    "info",
    "information",
    "list",
    "listcryptousers",
    "listfilesystems",
    "listsnapshots",
    "listusers",
    "listvolumegroups",
    "mount",
    "mountdisk",
    "unmount",
    "unmountdisk",
    "umount",
    "umountdisk",
    "verifydisk",
    "verifyvolume",
];

impl Checker<'_> {
    pub(super) fn danger_on_macos(&mut self, name: &str, args: &[Word]) {
        let (flags, operands) = options(args);
        // These programs do not care about case.
        let words: Vec<String> = args.iter().map(|w| w.text().to_lowercase()).collect();
        let first = operands
            .first()
            .map(|w| w.text().to_lowercase())
            .unwrap_or_default();
        let starts = |list: &[&str]| list.iter().any(|word| first.starts_with(word));
        let given = |list: &[&str]| words.iter().any(|word| list.contains(&word.as_str()));
        let problem = match name {
            "diskutil" => return self.diskutil(&words),
            "sed" if self.sed_is_from_macos() => return self.sed_in_place(args),
            _ if name.starts_with("newfs_") => return self.erase(name, &operands),
            "asr" if given(&["--erase", "-erase"]) => {
                self.block("'asr' erases the disk it restores to", None);
                return;
            }
            "asr" if given(&["restore", "--restore", "-restore"]) => {
                "replaces the contents of a disk"
            }
            "trash" => {
                for word in operands {
                    if self.target(word) == Target::Protected {
                        self.block(
                            format!("moves a system or home folder: '{}'", word.text()),
                            None,
                        );
                    } else {
                        self.warn(format!("moves '{}' to the Trash", word.text()), None);
                    }
                }
                return;
            }
            "open" => {
                for word in operands {
                    self.opens_new_file(word);
                }
                return;
            }
            "tmutil" if starts(&["delete", "disable"]) => "deletes backups or stops making them",
            "csrutil" if !starts(&["status"]) => "changes how macOS protects its own files",
            "spctl" if given(&["--master-disable", "--global-disable", "--disable"]) => {
                "lets programs run that macOS has not checked"
            }
            "launchctl" if starts(&["bootout", "remove", "unload", "disable"]) => {
                "stops a service of the system or of a program"
            }
            "launchctl" if starts(&["submit", "asuser", "bsexec"]) => {
                "runs a command that GiCo does not check"
            }
            "defaults" if given(&["delete", "delete-all"]) => "deletes saved settings",
            "dscl" if given(&["-delete", "delete", "-passwd", "passwd"]) => {
                "changes the accounts on this Mac"
            }
            "sysadminctl" if given(&["-deleteuser", "-resetpasswordfor"]) => {
                "changes the accounts on this Mac"
            }
            "softwareupdate" => "can change the system and restart the Mac",
            "osascript" => "runs a script that can control other programs",
            "security" if starts(&["delete-"]) => "deletes from the Keychain",
            "nvram" if has(&flags, 'c', "") || has(&flags, 'd', "") => "deletes startup settings",
            "fdesetup" if starts(&["disable", "remove"]) => "changes the encryption of the disk",
            _ => return,
        };
        self.confirm(format!("'{name}' {problem}"), None);
    }

    /// The `sed` of macOS and the one of GNU disagree about `-i`.
    pub(super) fn sed_is_from_macos(&self) -> bool {
        platform::SYSTEM == System::MacOs
            && platform::find_program(&self.start, "sed")
                .and_then(|path| crate::platform::canonicalize(&path).ok())
                .is_none_or(|path| path == Path::new("/usr/bin/sed"))
    }

    fn sed_in_place(&mut self, args: &[Word]) {
        let ending = args
            .iter()
            .position(|word| in_place_word(&word.text()))
            .and_then(|i| args.get(i + 1))
            .map(Word::text);
        if ending.is_some_and(|ending| !ending.is_empty() && !ending.starts_with('.')) {
            self.warn(
                "'sed -i' of macOS takes the next word as the ending of a backup file",
                Some("use sed -i '' to change the file without a backup"),
            );
        }
    }

    /// `open` starts programs, scripts and installers.
    fn opens_new_file(&mut self, word: &Word) {
        const RUNS: &[&str] = &[
            "app", "command", "dmg", "jar", "mpkg", "pkg", "scpt", "terminal", "tool", "workflow",
        ];
        let path = self.path(word);
        let runs = path.as_ref().is_some_and(|path| {
            path.extension()
                .is_none_or(|ext| RUNS.iter().any(|known| ext.eq_ignore_ascii_case(known)))
        });
        let new = path.and_then(|path| self.created_at(&path)).is_some();
        if runs && new {
            self.runs_new_file(word);
        }
    }

    fn diskutil(&mut self, words: &[String]) {
        let mut verbs = words.iter().map(String::as_str).filter(|w| *w != "quiet");
        let mut verb = verbs.next().unwrap_or("list");
        if matches!(
            verb,
            "apfs" | "ap" | "corestorage" | "cs" | "appleraid" | "ar"
        ) {
            verb = verbs.next().unwrap_or("list");
        }
        if ERASES.contains(&verb) {
            self.block("'diskutil' destroys what is on a disk", None);
        } else if !HARMLESS.contains(&verb) {
            self.confirm("'diskutil' changes a disk", None);
        }
    }
}
