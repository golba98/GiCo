//! Sorts the command line before clap reads it.
//!
//! clap gives everything after the first word of a request to the request, and
//! takes a first word such as `status` for a subcommand. People write
//! `gico "list files" --dry-run` and `gico status of my repo`.

use std::ffi::{OsStr, OsString};

use clap::{error::ErrorKind, Command, Error};

/// The same arguments, with GiCo's options first and the request after `--`.
pub fn arrange(command: &Command, args: Vec<OsString>) -> Result<Vec<OsString>, Error> {
    let mut args = args.into_iter();
    // Without `.exe`, which nobody types.
    let program = args.next().map_or_else(
        || "gico".into(),
        |name| match name.to_str().and_then(|n| n.strip_suffix(".exe")) {
            Some(name) => name.into(),
            None => name,
        },
    );
    let args: Vec<OsString> = args.collect();
    let mut options = vec![program];
    let mut at = 0;
    // Options before the first word.
    while let Some(arg) = args.get(at) {
        if arg == "--" {
            // Everything that follows is the request, whatever it looks like.
            options.extend_from_slice(&args[at..]);
            return Ok(options);
        }
        let text = arg.to_string_lossy();
        if !text.starts_with('-') || text.contains(char::is_whitespace) {
            break;
        }
        if matches!(text.as_ref(), "-h" | "--help" | "-V" | "--version") {
            options.push(arg.clone());
            at += 1;
        } else if let Some(count) = option_length(command, arg) {
            options.extend(args[at..].iter().take(count).cloned());
            at += count;
        } else {
            let hint = "Put -- before a request that starts with a dash.";
            return Err(command.clone().error(
                ErrorKind::UnknownArgument,
                format!("unexpected option '{text}' found\n\n{hint}"),
            ));
        }
    }
    let Some(first) = args.get(at) else {
        return Ok(options);
    };
    if let Some(found) = subcommand(command, &options, first, &args[at + 1..]) {
        return Ok(found);
    }
    let (found, words) = extract_options(command, &args[at..]);
    options.extend(found);
    options.push("--".into());
    options.extend(words);
    Ok(options)
}

/// How many arguments an option of GiCo takes up, or None if it is not one.
fn option_length(command: &Command, arg: &OsStr) -> Option<usize> {
    let text = arg.to_str()?.strip_prefix("--")?;
    let (name, value) = match text.split_once('=') {
        Some((name, _)) => (name, true),
        None => (text, false),
    };
    let option = command
        .get_arguments()
        .find(|option| option.get_long() == Some(name))?;
    Some(if option.get_action().takes_values() && !value {
        2
    } else {
        1
    })
}

/// Separate GiCo's options from the words of a request. A `--` ends the options
/// and stays in the request, where it separates arguments for a program.
fn extract_options(command: &Command, args: &[OsString]) -> (Vec<OsString>, Vec<OsString>) {
    let mut options = Vec::new();
    let mut words = Vec::new();
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "--" {
            words.extend_from_slice(&args[at..]);
            break;
        }
        match option_length(command, arg) {
            Some(count) => {
                options.extend(args[at..].iter().take(count).cloned());
                at += count;
            }
            None => {
                words.push(arg.clone());
                at += 1;
            }
        }
    }
    (options, words)
}

/// The arguments for clap if this is a subcommand, and None if it is a request
/// that starts with the same word.
fn subcommand(
    command: &Command,
    options: &[OsString],
    first: &OsStr,
    rest: &[OsString],
) -> Option<Vec<OsString>> {
    let name = first.to_str()?;
    let known = command
        .get_subcommands()
        .find(|known| known.get_name() == name);
    if known.is_none() && name != "help" {
        return None;
    }
    let mut args = options.to_vec();
    if name == "verify" {
        args.push(first.into());
        args.extend_from_slice(rest);
        return Some(args);
    }
    let (mut found, mut words) = extract_options(command, rest);
    // An option such as `context --json` exists in both places.
    if let Some(known) = known {
        found.retain(|option| {
            let both = option_length(known, option).is_some();
            if both {
                words.push(option.clone());
            }
            !both
        });
    }
    args.extend(found);
    args.push(first.into());
    let count = words
        .iter()
        .filter(|word| !word.to_string_lossy().starts_with('-'))
        .count();
    args.extend(words);
    let Err(error) = command.clone().try_get_matches_from(&args) else {
        return Some(args);
    };
    let more_words = match error.kind() {
        ErrorKind::UnknownArgument => count > 0,
        // `gico auth logni` is a mistake. `gico help me find it` is not.
        ErrorKind::InvalidSubcommand => count > 1 || name == "help",
        _ => false,
    };
    (!more_words).then_some(args)
}
