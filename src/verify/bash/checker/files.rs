//! Files a command needs, creates or overwrites.

use std::path::Path;

use super::{Checker, Created, Origin};
use crate::verify::bash::lexer::Word;
use crate::verify::bash::programs::{is_device, normalize, place_key};
use crate::verify::Severity;

impl Checker<'_> {
    pub(super) fn created_at(&self, path: &Path) -> Option<Created> {
        if self.created.is_empty() {
            return None;
        }
        let path = place_key(path);
        self.created.get(&path).copied().or_else(|| {
            path.ancestors()
                .skip(1)
                .find_map(|dir| self.created.get(dir).filter(|c| c.tree).copied())
        })
    }

    pub(super) fn create(&mut self, path: &Path, origin: Origin, tree: bool) {
        self.created
            .insert(place_key(path), Created { origin, tree });
    }

    /// Create a folder and every missing folder above it.
    pub(super) fn create_dirs(&mut self, path: &Path, origin: Origin, tree: bool) {
        let path = normalize(path);
        for dir in path.ancestors().skip(1).filter(|dir| !dir.exists()) {
            self.created.entry(place_key(dir)).or_insert(Created {
                origin,
                tree: false,
            });
        }
        self.create(&path, origin, tree);
    }

    /// Report a file that must exist but does not. `strict` is false when the
    /// program is allowed to be given a missing path.
    pub(super) fn require(&mut self, word: &Word, strict: bool) {
        let Some(path) = self.path(word) else {
            return;
        };
        if self.danger_only || path.exists() || self.created_at(&path).is_some() {
            return;
        }
        let text = word.text();
        if self.may_create.is_some() {
            self.warn(
                format!("'{text}' does not exist yet; an earlier step must create it"),
                None,
            );
            return;
        }
        let severity = if strict && !self.optional {
            Severity::Error
        } else {
            Severity::Warning
        };
        let name = path
            .file_name()
            .map_or_else(|| text.clone(), |n| n.to_string_lossy().into_owned());
        if let Some((message, suggestion)) = self.near_miss(&path, &name) {
            self.report(severity, message, Some(&suggestion));
        } else if text.contains('/') {
            self.report(severity, format!("path does not exist: '{text}'"), None);
        } else {
            self.report(severity, format!("file not found: '{text}'"), None);
        }
    }

    /// The real file a missing name was probably meant to be.
    fn near_miss(&self, path: &Path, name: &str) -> Option<(String, String)> {
        let dir = normalize(path.parent()?);
        let start = normalize(&self.start);
        let mut best: Option<(usize, &str)> = None;
        for entry in self.known {
            if normalize(&start.join(&entry.path)).parent() != Some(&dir) {
                continue;
            }
            if entry.name.to_lowercase() == name.to_lowercase() {
                let real = &entry.name;
                return Some((
                    format!("file exists but with different capitalization: '{name}' -> actual file is '{real}'"),
                    format!("use '{real}'"),
                ));
            }
            let distance = strsim::osa_distance(&name.to_lowercase(), &entry.name.to_lowercase());
            if distance <= 2
                && distance * 3 <= name.chars().count()
                && best.is_none_or(|(d, _)| distance < d)
            {
                best = Some((distance, &entry.name));
            }
        }
        if let Some((_, real)) = best {
            return Some((
                format!("referenced name '{name}' does not exist; closest real file is '{real}' (possible invented filename)"),
                format!("use '{real}'"),
            ));
        }
        let elsewhere = self.known.iter().find(|entry| entry.name == name)?;
        (self.scope.cwd.as_deref() == Some(&self.start)).then(|| {
            (
                format!(
                    "file not found: '{name}'; a file with that name is at '{}'",
                    elsewhere.path
                ),
                format!("use '{}'", elsewhere.path),
            )
        })
    }

    fn require_parent(&mut self, path: &Path) {
        let Some(parent) = path.parent() else { return };
        if !self.danger_only
            && !parent.exists()
            && self.created_at(parent).is_none()
            && self.may_create.is_none()
        {
            let severity = if self.optional {
                Severity::Warning
            } else {
                Severity::Error
            };
            self.report(
                severity,
                format!("target directory does not exist: '{}'", parent.display()),
                None,
            );
        }
    }

    /// Check writing to a file: hardware, lost contents, missing folder.
    pub(super) fn write(&mut self, word: &Word, truncates: bool, origin: Origin) {
        let text = word.text();
        let Some(path) = self.path(word) else {
            if text.starts_with("/dev/") {
                self.block(format!("writes directly to a device: '{text}'"), None);
            } else if truncates && !word.has_literal() {
                self.confirm(
                    format!("may overwrite a file: '{text}' is only known when it runs"),
                    None,
                );
            }
            return;
        };
        if is_device(&path) {
            self.block(format!("writes directly to a device: '{text}'"), None);
            return;
        }
        if truncates {
            self.overwrite(&path, &text);
        }
        self.require_parent(&path);
        self.create(&path, origin, false);
    }

    pub(super) fn overwrite(&mut self, path: &Path, text: &str) {
        if self.created_at(path).is_none()
            && path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            self.confirm(
                format!("replaces the contents of '{text}'"),
                Some("use >> to add to the file, or choose a new name"),
            );
        }
    }
}
