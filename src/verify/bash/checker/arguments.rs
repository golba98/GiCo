//! What the arguments of each program mean.

use std::path::PathBuf;

use super::{Checker, Origin, Stdin};
use crate::verify::bash::lexer::{is_env_assignment, unknown, Word};
use crate::verify::bash::programs::{
    code_source, find_starts, has, home, is_remote, is_same_place, options, place_key, url_name,
    usage, Code, Operands,
};

/// `-i`, also after other options as in `-Ei`, with nothing behind it.
pub(super) fn in_place_word(text: &str) -> bool {
    text.len() > 1 && !text.starts_with("--") && text.starts_with('-') && text.ends_with('i')
}

impl Checker<'_> {
    fn change_dir(&mut self, args: &[Word]) {
        let (_, operands) = options(args);
        let Some(word) = operands.first() else {
            self.scope.cwd = home();
            return;
        };
        let text = word.text();
        let path = self.path(word).filter(|_| text != "-");
        self.scope.cwd = None;
        let Some(path) = path else { return };
        if path.is_dir() {
            let same = crate::platform::canonicalize(&path).ok()
                == crate::platform::canonicalize(&self.start).ok();
            if same && self.steps == 1 {
                self.warn(
                    format!("'cd {text}' has no effect: already in that directory (and a subprocess cannot change your shell's directory)"),
                    None,
                );
            }
        } else if self.created_at(&path).is_none() {
            if path.exists() {
                self.block(format!("not a directory: '{text}'"), None);
                return;
            }
            let start = self.scope.cwd.replace(self.start.clone());
            self.require(&Word::lit(&path.to_string_lossy()), true);
            self.scope.cwd = start;
            if self.may_create.is_none() {
                return;
            }
        }
        self.scope.cwd = Some(path);
    }

    pub(super) fn may_create(&mut self, origin: Origin) {
        self.may_create = self.may_create.max(Some(origin));
    }

    /// Check the files a command reads, and remember those it creates.
    pub(super) fn arguments(&mut self, name: &str, args: &[Word], stdin: &Stdin) {
        let origin = if *stdin == Stdin::Download {
            Origin::Downloaded
        } else {
            Origin::Written
        };
        match name {
            "cd" | "pushd" => return self.change_dir(args),
            "popd" => self.scope.cwd = None,
            "export" | "local" | "declare" | "typeset" | "readonly" => {
                for (name, value) in args.iter().filter_map(Word::assignment) {
                    self.scope.vars.insert(name, value);
                }
                return;
            }
            "read" | "mapfile" | "readarray" | "getopts" => {
                for word in args.iter().filter(|w| !w.is_flag()) {
                    let name = word.text();
                    let value = unknown(&format!("${name}"));
                    self.scope.vars.insert(name, value);
                }
                return;
            }
            "unset" => {
                for word in args.iter().filter(|w| !w.is_flag()) {
                    let empty = Word {
                        guess: true,
                        ..Word::default()
                    };
                    self.scope.vars.insert(word.text(), empty);
                }
                return;
            }
            "find" => {
                for start in find_starts(args).0 {
                    self.require(&start, true);
                }
                return;
            }
            "tar" | "bsdtar" => return self.tar(args),
            "zip" => return self.zip(args),
            "unzip" => return self.unzip(args),
            "curl" | "wget" => return self.download(name, args),
            _ => {}
        }

        let usage = usage(name);
        let mut operands: Vec<&Word> = Vec::new();
        let mut flags: Vec<String> = Vec::new();
        let mut text_given = false;
        let mut target_dir = None;
        let mut after_flag = false;
        let mut only_operands = false;
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            if only_operands || !word.is_flag() {
                if usage.operands != Operands::Unknown || !after_flag {
                    operands.push(word);
                }
                after_flag = false;
                continue;
            }
            if text == "--" {
                only_operands = true;
                continue;
            }
            after_flag = true;
            if name == "jq" && matches!(text.as_str(), "--arg" | "--argjson") {
                i += 2; // A name and its value.
                continue;
            }
            if name == "jq" && matches!(text.as_str(), "--slurpfile" | "--rawfile") {
                if let Some(file) = args.get(i + 1) {
                    self.require(file, true);
                }
                i += 2;
                continue;
            }
            if name == "sed" && in_place_word(&text) && self.sed_is_from_macos() {
                i += 1; // The ending of the backup file.
                continue;
            }
            let (flag, attached) = match text.split_once('=') {
                Some((flag, _)) if text.starts_with("--") => {
                    (flag.to_owned(), word.strip_prefix(&format!("{flag}=")))
                }
                _ if text.len() > 2 && text.starts_with("-o") && usage.output.contains(&"-o") => {
                    ("-o".to_owned(), word.strip_prefix("-o"))
                }
                _ => (text.clone(), None),
            };
            let given = flag.as_str();
            text_given |= matches!(
                given,
                "-e" | "--regexp" | "--expression" | "-f" | "--file" | "--reference"
            ) || name == "chmod" && given[1..].chars().all(|c| "rwxXst".contains(c));
            flags.push(flag.clone());
            let copies_into =
                usage.operands == Operands::Copy && matches!(given, "-t" | "--target-directory");
            let role = [usage.text, usage.input, usage.output]
                .iter()
                .position(|list| list.contains(&given));
            if role.is_none() && !copies_into {
                continue;
            }
            let value = attached.or_else(|| {
                i += 1;
                args.get(i - 1).cloned()
            });
            let Some(value) = value else { continue };
            match role {
                _ if copies_into => target_dir = Some(value),
                Some(1) => self.require(&value, true),
                Some(2) if name == "sort" => self.write(&value, true, origin),
                Some(2) if matches!(given, "-B" | "-d" | "--out-dir" | "--target-dir") => {
                    if let Some(path) = self.path(&value) {
                        self.create_dirs(&path, Origin::Built, true);
                    }
                }
                Some(2) => self.write(&value, false, Origin::Built),
                _ => {}
            }
        }

        match usage.operands {
            Operands::Inputs => {
                let optional = name == "rm" && has(&flags, 'f', "--force");
                if name == "uniq" && operands.len() == 2 {
                    let output = operands.remove(1);
                    self.write(output, true, origin);
                }
                for word in operands.iter().filter(|w| w.text() != "-") {
                    self.require(word, !optional);
                }
            }
            Operands::TextThenInputs => {
                let skip = usize::from(!text_given);
                for word in operands.iter().skip(skip) {
                    let text = word.text();
                    if text != "-" && !is_env_assignment(&text) {
                        self.require(word, true);
                    }
                }
                if name == "chmod" {
                    for path in self.paths(&operands) {
                        self.executable.insert(place_key(&path));
                    }
                }
            }
            Operands::Script => {
                if let Code::File(file) = code_source(name, args) {
                    self.require(file, true);
                }
                let module = args.iter().position(|w| w.text() == "-m");
                let venv = module
                    .and_then(|i| args.get(i + 1))
                    .is_some_and(|w| matches!(w.text().as_str(), "venv" | "virtualenv"));
                if venv {
                    if let Some(path) = operands.last().and_then(|w| self.path(w)) {
                        self.create_dirs(&path, Origin::Built, true);
                    }
                }
                self.may_create(Origin::Built);
            }
            Operands::Outputs => {
                let parents = name == "mkdir" && has(&flags, 'p', "--parents");
                for word in &operands {
                    match self.path(word) {
                        Some(path) if parents => self.create_dirs(&path, Origin::Built, false),
                        _ => self.write(word, false, Origin::Built),
                    }
                }
            }
            Operands::Copy => self.copy(name, &flags, operands.clone(), target_dir),
            Operands::Listed => {
                for word in &operands {
                    self.require(word, false);
                }
            }
            Operands::Unknown => {
                let known_extension = |text: &str| {
                    let ends = |name: &str| {
                        let name = name.to_lowercase();
                        name.rsplit_once('.').map(|(_, ext)| ext.to_owned())
                    };
                    ends(text).is_some_and(|ext| {
                        self.known
                            .iter()
                            .any(|entry| ends(&entry.name).as_ref() == Some(&ext))
                    })
                };
                let paths: Vec<_> = operands
                    .iter()
                    .filter(|word| {
                        let text = word.text();
                        !is_remote(&text)
                            && !text.contains("...")
                            && (text.contains('/') || known_extension(&text))
                    })
                    .collect();
                for word in paths {
                    self.require(word, false);
                }
            }
            Operands::Text => {}
        }

        let first = operands.first().map(|w| w.text()).unwrap_or_default();
        if name == "git" && matches!(first.as_str(), "clone" | "init") {
            let from = operands.get(1).map(|w| w.text()).unwrap_or_default();
            let folder = operands
                .get(if first == "clone" { 2 } else { 1 })
                .and_then(|w| self.path(w))
                .or_else(|| {
                    let name = url_name(&from);
                    self.path(&Word::lit(name.strip_suffix(".git").unwrap_or(&name)))
                });
            if let Some(folder) = folder {
                let origin = if first == "clone" {
                    Origin::Downloaded
                } else {
                    Origin::Built
                };
                self.create_dirs(&folder, origin, true);
            }
        } else if name == "cargo" && first == "new" {
            if let Some(folder) = operands.get(1).and_then(|w| self.path(w)) {
                self.create_dirs(&folder, Origin::Built, true);
            }
        } else if usage.creates {
            self.may_create(Origin::Built);
        }
    }

    fn copy(
        &mut self,
        name: &str,
        flags: &[String],
        mut operands: Vec<&Word>,
        target_dir: Option<Word>,
    ) {
        if name == "install" && has(flags, 'd', "--directory") {
            for path in self.paths(&operands) {
                self.create_dirs(&path, Origin::Built, false);
            }
            return;
        }
        let into = match target_dir {
            Some(dir) => dir,
            None if operands.len() > 1 => operands.pop().cloned().unwrap_or_default(),
            None => {
                operands.iter().for_each(|word| self.require(word, true));
                return;
            }
        };
        let network = matches!(name, "scp" | "rsync");
        let symbolic = name == "ln" && has(flags, 's', "--symbolic");
        for source in &operands {
            if !symbolic && !(network && is_remote(&source.text())) {
                self.require(source, true);
            }
        }
        if network && is_remote(&into.text()) {
            return;
        }
        let keeps = matches!(name, "ln" | "rsync")
            || has(flags, 'n', "--no-clobber")
            || has(flags, 'i', "--interactive")
            || has(flags, 'b', "--backup");
        let origin = operands
            .iter()
            .map(|source| {
                if network && is_remote(&source.text()) {
                    Origin::Downloaded
                } else {
                    self.path(source)
                        .and_then(|path| self.created_at(&path))
                        .map_or(Origin::Built, |made| made.origin)
                }
            })
            .max()
            .unwrap_or(Origin::Built);
        let destination = self.path(&into);
        let Some(folder) = destination
            .as_ref()
            .filter(|path| path.is_dir() || self.created_at(path).is_some_and(|c| c.tree))
        else {
            let copies_folder = operands
                .iter()
                .any(|source| self.path(source).is_some_and(|path| path.is_dir()));
            // `mv a.txt A.txt` only changes the name if the disk ignores case.
            let renames = name == "mv"
                && operands.iter().any(|source| {
                    self.path(source)
                        .zip(destination.as_ref())
                        .is_some_and(|(from, to)| from != *to && is_same_place(&from, to))
                });
            self.write(&into, !keeps && !renames, origin);
            if let Some(path) = destination.filter(|_| copies_folder || network) {
                self.create(&path, origin, true);
            }
            return;
        };
        for source in &operands {
            let Some(path) = self.path(source) else {
                continue;
            };
            let Some(name) = path.file_name() else {
                continue;
            };
            let copy = folder.join(name);
            if !keeps {
                self.overwrite(&copy, &copy.to_string_lossy());
            }
            self.create(&copy, origin, path.is_dir());
        }
    }

    fn tar(&mut self, args: &[Word]) {
        let mut mode = None;
        let mut archive = None;
        let mut folder = None;
        let mut operands = Vec::new();
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            if text.starts_with("--") {
                match text.as_str() {
                    "--create" => mode = Some('c'),
                    "--extract" | "--get" => mode = Some('x'),
                    "--list" => mode = Some('t'),
                    "--append" | "--update" => mode = Some('r'),
                    "--file" | "--directory" => {
                        let value = args.get(i).cloned();
                        if text == "--file" {
                            archive = value;
                        } else {
                            folder = value;
                        }
                        i += 1;
                    }
                    "--exclude" => i += 1,
                    _ => {
                        archive = word.strip_prefix("--file=").or(archive);
                        folder = word.strip_prefix("--directory=").or(folder);
                    }
                }
            } else if word.is_flag() || i == 1 {
                for letter in text.trim_start_matches('-').chars() {
                    match letter {
                        'c' | 'x' | 't' | 'r' | 'u' => mode = Some(letter),
                        'f' => {
                            archive = args.get(i).cloned();
                            i += 1;
                        }
                        'C' => {
                            folder = args.get(i).cloned();
                            i += 1;
                        }
                        'T' | 'X' | 'I' => i += 1,
                        _ => {}
                    }
                }
            } else {
                operands.push(word);
            }
        }
        let archive = archive.filter(|w| w.text() != "-");
        if let Some(folder) = &folder {
            self.require(folder, true);
        }
        if mode == Some('c') {
            if folder.is_none() {
                operands.iter().for_each(|word| self.require(word, true));
            }
            if let Some(archive) = archive {
                self.write(&archive, true, Origin::Written);
            }
            return;
        }
        if let Some(archive) = archive {
            self.require(&archive, true);
        }
        if mode == Some('x') {
            if let Some(folder) = folder.and_then(|w| self.path(&w)) {
                self.create(&folder, Origin::Written, true);
            }
            self.may_create(Origin::Written);
        }
    }

    pub(super) fn zip(&mut self, args: &[Word]) {
        let files: Vec<_> = args
            .iter()
            .take_while(|w| !matches!(w.text().as_str(), "-x" | "-i" | "--exclude" | "--include"))
            .filter(|w| !w.is_flag() && w.text() != "-")
            .collect();
        if let Some((archive, inputs)) = files.split_first() {
            inputs.iter().for_each(|word| self.require(word, true));
            self.write(archive, false, Origin::Written);
        }
    }

    fn unzip(&mut self, args: &[Word]) {
        let into = args.iter().position(|w| w.text() == "-d");
        let archive = args
            .iter()
            .enumerate()
            .find(|(i, w)| !w.is_flag() && into.is_none_or(|at| *i != at + 1));
        if let Some((_, archive)) = archive {
            let named = self
                .path(archive)
                .is_some_and(|p| PathBuf::from(format!("{}.zip", p.display())).exists());
            if !named {
                self.require(archive, true);
            }
        }
        if let Some(folder) = into
            .and_then(|at| args.get(at + 1))
            .and_then(|w| self.path(w))
        {
            self.create_dirs(&folder, Origin::Written, true);
        }
        self.may_create(Origin::Written);
    }

    fn download(&mut self, name: &str, args: &[Word]) {
        const VALUES: &str = "HduAeXbcFTmxwKCErUP";
        let mut urls = Vec::new();
        let mut output = None;
        let mut named_by_url = name == "wget";
        let mut i = 0;
        while let Some(word) = args.get(i) {
            let text = word.text();
            i += 1;
            let long = if name == "curl" {
                "--output"
            } else {
                "--output-document"
            };
            let letter = if name == "curl" { 'o' } else { 'O' };
            if !word.is_flag() {
                urls.push(text);
            } else if text == long {
                output = args.get(i).cloned();
                i += 1;
            } else if text.starts_with("--") {
                output = word.strip_prefix(&format!("{long}=")).or(output);
                named_by_url |= text == "--remote-name";
            } else if let Some((_, value)) = text.split_once(letter) {
                output = if value.is_empty() {
                    i += 1;
                    args.get(i - 1).cloned()
                } else {
                    Some(Word::lit(value))
                };
            } else {
                named_by_url |= name == "curl" && text.contains('O');
                i += usize::from(text.len() == 2 && VALUES.contains(&text[1..]));
            }
        }
        match output {
            Some(output) if output.text() == "-" => {}
            Some(output) => self.write(&output, true, Origin::Downloaded),
            None if named_by_url => {
                for url in urls {
                    if let Some(path) = self.path(&Word::lit(&url_name(&url))) {
                        self.create(&path, Origin::Downloaded, false);
                    }
                }
            }
            None => {}
        }
    }
}
