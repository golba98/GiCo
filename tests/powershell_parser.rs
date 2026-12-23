//! PowerShell's own parser, asked through a helper process.
//!
//! On Windows this uses both versions. Elsewhere it runs with `GICO_PWSH` set
//! to the program of PowerShell 7, and does nothing without it.

mod support;

use std::time::{Duration, Instant};

use gico::verify::powershell::parser::Parser;

/// The very first start on a new machine can take longer than GiCo waits. GiCo
/// then asks for a typed `yes` and starts the next one.
fn start(host: &std::path::Path) -> Parser {
    let parser = Parser::new(host);
    for _ in 0..5 {
        if parser.version().is_ok() {
            break;
        }
    }
    parser
}

#[test]
fn it_reads_commands_without_running_them() {
    for host in support::powershells() {
        let parser = start(&host);
        let version = parser.version().unwrap();
        let old = version.starts_with("5.1");
        assert!(old || version.starts_with('7'), "{version}");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ran.txt");
        let text = format!("New-Item '{}'", file.display());
        let parsed = parser.parse(&text).unwrap();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert!(parsed.nodes.iter().any(|node| node.4 == "New-Item"));
        assert!(!file.exists());
    }
}

#[test]
fn text_arrives_unchanged() {
    for host in support::powershells() {
        let parser = start(&host);
        for text in [
            "a b  c",
            "quote \" here",
            "dollar $x `tick`",
            "é ü",
            "日本",
            "🦀 crab",
            "back\\slash",
            "line\nbreak\ttab",
            "\u{1}\u{7f}\u{2028}",
        ] {
            let parsed = parser.parse(&format!("'{text}'")).unwrap();
            let values: Vec<_> = parsed
                .nodes
                .iter()
                .filter(|node| node.1 == "StringConstantExpressionAst")
                .map(|node| node.4.as_str())
                .collect();
            assert_eq!(values, [text], "{}", host.display());
        }
    }
}

#[test]
fn a_mistake_is_reported() {
    for host in support::powershells() {
        let parser = start(&host);
        for text in ["if (", "'open", "| ls", "a b)"] {
            assert!(!parser.parse(text).unwrap().errors.is_empty(), "{text}");
        }
        assert!(parser.parse("").unwrap().errors.is_empty());
    }
}

/// Prints how long it takes. `cargo test --test powershell_parser -- --nocapture`
#[test]
fn it_is_fast_enough() {
    for host in support::powershells() {
        let mut starts = Vec::new();
        let mut parses = Vec::new();
        for _ in 0..5 {
            let parser = start(&host);
            let version = parser.version().unwrap();
            starts.push(parser.started_in());
            for i in 0..20 {
                let began = Instant::now();
                let text = format!("Get-ChildItem -Recurse *.log | Where-Object {{ $_.Length -gt {i} }} | Remove-Item -Force");
                parser.parse(&text).unwrap();
                parses.push(began.elapsed());
            }
            if starts.len() == 5 {
                println!("PowerShell {version}: starts {starts:?}");
            }
        }
        parses.sort();
        println!(
            "one command: first {:?}, usually {:?}",
            parses[parses.len() - 1],
            parses[parses.len() / 2]
        );
        assert!(starts.iter().min().unwrap() < &Duration::from_secs(5));
    }
}
