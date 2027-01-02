//! Writes the reference images of `tests/golden/`. Only a person runs this: the
//! tests never do. See `docs/REFERENCE_IMAGES.md`.

#[path = "../../../tests/support/golden.rs"]
#[allow(dead_code)]
mod golden;

use std::process::ExitCode;

use golden::{cases, difference, references, Versions};

const HELP: &str = "\
Nothing was written. To write reference images:
    update_golden NAME...            those pages, with the official version
    update_golden --apart NAME...    those pages, only for the version of this computer
    update_golden --official         all, and this computer becomes the official version
Look at each image before committing it.";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(mut again) = golden::with_own_fonts(&arguments) {
        return match again.status() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            _ => ExitCode::FAILURE,
        };
    }
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String]) -> Result<(), String> {
    let (options, names): (Vec<&str>, Vec<&str>) =
        arguments.iter().map(String::as_str).partition(|argument| argument.starts_with('-'));
    let here = Versions::here();
    println!("This computer has {here}");
    // A page that shares the image of another one must look like it.
    let cases: Vec<_> = cases().into_iter().filter(|case| case.name == case.reference).collect();
    if let Some(name) = names.iter().find(|name| !cases.iter().any(|case| case.name == **name)) {
        let known: Vec<&str> = cases.iter().map(|case| case.name).collect();
        return Err(format!("There is no page called {name}. They are: {}", known.join(", ")));
    }
    let official = references();
    let apart = match options[..] {
        ["--official"] if names.is_empty() => {
            for path in golden::left_over(&official) {
                std::fs::remove_file(&path).map_err(|error| error.to_string())?;
                println!("deleted {}", path.display());
            }
            for case in &cases {
                golden::write(&official.join(format!("{}.png", case.name)), &case.draw());
                println!("wrote {}", case.name);
            }
            return std::fs::write(official.join("versions.txt"), here.described(&system()))
                .map_err(|error| error.to_string());
        }
        [] if names.is_empty() => {
            println!("The references are of {}", Versions::official());
            for case in &cases {
                let expected = golden::read(&official.join(format!("{}.png", case.name)));
                let said = match expected {
                    None => "has no reference".to_owned(),
                    Some(expected) => difference(&expected, &case.draw()).map_or("the same".into(), |found| found.said),
                };
                println!("{}: {said}", case.name);
            }
            println!("{HELP}");
            return Ok(());
        }
        [] => false,
        ["--apart"] if !names.is_empty() => true,
        _ => return Err(HELP.into()),
    };
    if apart == (here == Versions::official()) {
        return Err(match apart {
            true => "This is the official version: its images are not kept apart.".into(),
            false => format!("The references are of {}: use that version, or --apart.", Versions::official()),
        });
    }
    let folder = if apart { here.folder() } else { official.clone() };
    for case in cases.iter().filter(|case| names.contains(&case.name)) {
        let file = format!("{}.png", case.name);
        let obtained = case.draw();
        let same = golden::read(&official.join(&file)).is_some_and(|old| difference(&old, &obtained).is_none());
        if apart && same {
            println!("{}: not written, it looks like the official one", case.name);
            continue;
        }
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        golden::write(&folder.join(&file), &obtained);
        println!("wrote {}", folder.join(&file).display());
    }
    Ok(())
}

/// The name of the system, as in "Fedora release 45 (Forty Five)".
fn system() -> String {
    // Where there is one, it is more to be trusted after an upgrade.
    if let Ok(name) = std::fs::read_to_string("/etc/system-release") {
        return name.trim().to_owned();
    }
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let value = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)).map(|value| value.trim_matches('"'));
    match (value("NAME="), value("VERSION_ID=")) {
        (Some(name), Some(version)) => format!("{name} {version}"),
        _ => std::env::consts::OS.to_owned(),
    }
}
