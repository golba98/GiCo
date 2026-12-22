//! No request may crash GiCo, whatever characters it contains.

use gico::{
    constraints, context,
    context::{registry, ContextEngine},
    intent, launch, plan, verify,
};

/// Words the parsers look for, so that random text reaches past their first check.
const FRAGMENTS: &[&str] = &[
    "port",
    "port ",
    "PORT:",
    " 3000",
    "99999",
    "install ",
    "how do i install ",
    "package ",
    "and ",
    ", ",
    "run ",
    "build and run ",
    "the tests",
    "clean the build",
    "open ",
    "launch ",
    "find ",
    " files",
    "*.rs",
    "show me ",
    "the last ",
    " commits",
    "git ",
    "go to ",
    "cd ",
    "~/",
    "../",
    "switch to ",
    "where does ",
    " start",
    "what is the purpose of ",
    "count ",
    " lines in ",
    "sort ",
    " to ",
    "copy ",
    "a.txt",
    "'",
    "\"",
    "\\",
    " -- ",
    "\nClarification: ",
    "with profile ",
    "in release mode",
    "?",
    "please ",
];

/// Letters that change length in lowercase, joined marks, wide and invisible characters.
const TRICKY: &[char] = &[
    '¿',
    'é',
    'İ',
    'ẞ',
    'ß',
    'ﬁ',
    'Ω',
    'Ǆ',
    '\u{301}',
    '\u{200d}',
    '\u{202e}',
    '\u{feff}',
    '文',
    '한',
    '３',
    '٣',
    '🙂',
    '🏳',
    '\0',
    '\t',
    '\n',
    '\u{1b}',
    '\u{a0}',
    '\u{2028}',
    '\u{10ffff}',
];

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn request(&mut self) -> String {
        let mut text = String::new();
        for _ in 0..=self.below(9) {
            match self.below(4) {
                0 | 1 => text.push_str(FRAGMENTS[self.below(FRAGMENTS.len())]),
                2 => text.push(TRICKY[self.below(TRICKY.len())]),
                _ => text.extend(char::from_u32(self.below(0x11_0000) as u32)),
            }
        }
        text
    }
}

#[test]
fn no_request_can_crash_a_parser() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this is the only test in this program.
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_DATA_HOME", home.path().join("data"));
    }
    let project = home.path().join("demo");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(project.join("a.txt"), "1\n").unwrap();
    let raw = ContextEngine::new(Default::default())
        .scan(&project)
        .unwrap();

    let check = |request: String| {
        let result = std::panic::catch_unwind(|| {
            intent::classify(&request, &raw);
            intent::classify_str(&request);
            intent::port_number(&request);
            intent::package_name(&request);
            intent::search_pattern(&request);
            intent::navigation_destination(&request);
            intent::wants_gui(&request);
            intent::wants_service(&request);
            registry::previous_directory(&request);
            let _ = registry::project_for(&project, &request);
            constraints::requested_files(&request);
            constraints::preserves_files(&request, &request);
            context::informational_response(&request, &raw);
            launch::resolve(&raw, &launch::Request::parse(&request, &raw));
            plan::plan(&raw, &request);
            verify::intent_issues(&request, "ls -la");
        });
        assert!(result.is_ok(), "this request crashed a parser: {request:?}");
    };
    for request in [
        "¿qué usa el port 3000?",
        "İİİİ install é",
        "instalá install ñandú",
    ] {
        check(request.to_owned());
    }
    assert_eq!(intent::port_number("¿qué usa el port 3000?"), Some(3000));
    // Fixed seeds: a failure can be repeated.
    std::thread::scope(|scope| {
        for seed in 1..=5 {
            let check = &check;
            scope.spawn(move || {
                let mut random = Random(0x9e37_79b9_7f4a_7c15 ^ seed);
                for _ in 0..1_000 {
                    check(random.request());
                }
            });
        }
    });
}
