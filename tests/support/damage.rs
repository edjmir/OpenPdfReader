//! Opening damaged files without risk for the rest of the tests.
//!
//! Shared by the `robustness.rs` of pdf-write and pdf-render. The files are
//! opened in another process (this same program, asked for one test), so that
//! a crash, a full stack or a hang is told of one file and stops nothing else.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Tells the other process what to open: a file, or `first-last` mutations.
const WORK: &str = "OPENPDFREADER_DAMAGED";
/// How many mutations to try.
const MUTATIONS: &str = "OPENPDFREADER_MUTATIONS";
/// The first of them: another number tries other files.
const FIRST: &str = "OPENPDFREADER_FIRST_MUTATION";
/// Far more than any of them needs, also in a busy computer.
const PATIENCE: Duration = Duration::from_secs(60);
const PER_PROCESS: u64 = 50;

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus")
}

/// The PDFs in `folder`, by name. Those of each developer (`local-*`) are left
/// out: what fails must fail for everybody.
fn documents(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "pdf"))
        .filter(|path| !path.file_name().unwrap().to_string_lossy().starts_with("local-"))
        .collect();
    found.sort();
    found
}

/// Opens with `open` every file of `broken/`. `test` is the name of the test
/// that calls this.
pub fn every_broken_file(test: &str, open: impl Fn(&Path) -> bool) {
    if let Some(file) = std::env::var_os(WORK) {
        open(Path::new(&file));
        return;
    }
    let files = documents(&corpus().join("broken"));
    assert!(files.len() >= 30, "only {} damaged files", files.len());
    let work = files.iter().map(|file| file.to_string_lossy().into_owned()).collect();
    in_other_processes(test, work);
}

/// Opens with `open` many files of the corpus with something changed at random.
/// The number of each mutation is its seed, and they are always the same ones:
/// trying new ones is for the fuzz targets. At least half must open: if not, the damage would be
/// too crude to get past the first check, and this would try nothing.
pub fn mutations(test: &str, default: u64, open: impl Fn(&Path) -> bool) {
    if let Ok(range) = std::env::var(WORK) {
        let (first, last) = range.split_once('-').unwrap();
        let (first, last): (u64, u64) = (first.parse().unwrap(), last.parse().unwrap());
        let files = documents(&corpus());
        let copy = std::env::temp_dir().join(format!("openpdfreader-damaged-{}.pdf", std::process::id()));
        let mut opened = 0;
        for number in first..last {
            let mut random = Random::new(number);
            let file = &files[random.below(files.len())];
            println!("mutation {number} of {}", file.file_name().unwrap().to_string_lossy());
            std::fs::write(&copy, mutated(std::fs::read(file).unwrap(), &mut random)).unwrap();
            opened += u64::from(open(&copy));
        }
        let _ = std::fs::remove_file(&copy);
        println!("opened {opened}");
        return;
    }
    let number = |name| std::env::var(name).ok().map(|value| value.parse::<u64>().unwrap());
    let (first, count) = (number(FIRST).unwrap_or(0), number(MUTATIONS).unwrap_or(default));
    let work = (first..first + count)
        .step_by(PER_PROCESS as usize)
        .map(|from| format!("{from}-{}", (from + PER_PROCESS).min(first + count)))
        .collect();
    let opened: u64 = in_other_processes(test, work)
        .iter()
        .filter_map(|said| said.lines().find_map(|line| line.strip_prefix("opened ")?.parse::<u64>().ok()))
        .sum();
    println!("{opened} of {count} opened");
    assert!(opened * 2 >= count, "only {opened} of {count} opened");
}

/// Runs `test` again once for each piece of work, a few at a time, and returns
/// what they said. Fails if any of them fails or takes too long.
fn in_other_processes(test: &str, work: Vec<String>) -> Vec<String> {
    let at_once = std::thread::available_parallelism().map_or(2, |cores| (cores.get() / 2).clamp(1, 4));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..at_once {
            scope.spawn(|| loop {
                let Some(piece) = work.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else { return };
                let result = in_another_process(test, piece);
                done.lock().unwrap().push(result);
            });
        }
    });
    let (said, failed): (Vec<_>, Vec<_>) = done.into_inner().unwrap().into_iter().partition(Result::is_ok);
    let failed: Vec<String> = failed.into_iter().filter_map(Result::err).collect();
    assert!(failed.is_empty(), "{} failed:\n{}", failed.len(), failed.join("\n"));
    said.into_iter().filter_map(Result::ok).collect()
}

fn in_another_process(test: &str, work: &str) -> Result<String, String> {
    static NUMBER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let log = std::env::temp_dir().join(format!("openpdfreader-damaged-{}-{number}.log", std::process::id()));
    // A file and not a pipe, which would fill up and stop it.
    let output = std::fs::File::create(&log).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(WORK, work)
        .stdout(output.try_clone().unwrap())
        .stderr(output)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if started.elapsed() > PATIENCE {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let said = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
    let _ = std::fs::remove_file(&log);
    let last: Vec<&str> = said.lines().rev().take(12).collect();
    let last = last.into_iter().rev().collect::<Vec<_>>().join("\n");
    match status {
        None => Err(format!("{work} did not end in {} s:\n{last}{}", PATIENCE.as_secs(), how_to_repeat(test, &said))),
        Some(status) if !status.success() => {
            Err(format!("{work} ended with {status}:\n{last}{}", how_to_repeat(test, &said)))
        }
        Some(_) if !said.contains("1 passed") => Err(format!("{work}: there is no test called {test}")),
        Some(_) => Ok(said),
    }
}

/// The seed of the mutation that was being tried, and the command that tries
/// only that one. Nothing for the files of `broken/`, which have a name.
fn how_to_repeat(test: &str, said: &str) -> String {
    let mut tried = said.lines().rev().filter_map(|line| line.strip_prefix("mutation ")?.split_once(" of "));
    let Some((seed, file)) = tried.next() else { return String::new() };
    format!(
        "\nSeed {seed}, from {file}. To repeat only this one:\n    \
         {FIRST}={seed} {MUTATIONS}=1 cargo test -p {} --test robustness {test}\n",
        env!("CARGO_PKG_NAME"),
    )
}

/// Xorshift: the same numbers everywhere, without a dependency.
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        let mut random = Self(seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        random.next();
        random
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }
}

/// `bytes` with one to four things changed. Its length stays the same, or the
/// index of the file would point to the wrong places and nothing would open.
fn mutated(mut bytes: Vec<u8>, random: &mut Random) -> Vec<u8> {
    const NUMBERS: [&[u8]; 8] = [b"0", b"-1", b"1", b"9", b"65536", b"2147483648", b"99999999999999999999", b"1e38"];
    for _ in 0..1 + random.below(4) {
        if bytes.len() < 32 {
            break;
        }
        match random.below(10) {
            0 => {
                let at = random.below(bytes.len());
                bytes[at] = random.next() as u8;
            }
            1 => {
                let (from, to) = (random.below(bytes.len()), random.below(bytes.len()));
                let length = random.below(64).min(bytes.len() - from.max(to));
                bytes.copy_within(from..from + length, to);
            }
            2..=6 => {
                let numbers = words(&bytes, |byte| byte.is_ascii_digit(), 0);
                let Some(&(from, to)) = numbers.get(random.below(numbers.len())) else { continue };
                let (other, end) = numbers[random.below(numbers.len())];
                let new = match random.below(2) {
                    0 => NUMBERS[random.below(NUMBERS.len())].to_vec(),
                    _ => bytes[other..end].to_vec(),
                };
                put(&mut bytes[from..to], &new, b'0');
            }
            _ => {
                let names = words(&bytes, |byte| byte.is_ascii_alphanumeric(), b'/');
                let Some(&(from, to)) = names.get(random.below(names.len())) else { continue };
                let (other, end) = names[random.below(names.len())];
                let new = bytes[other..end].to_vec();
                put(&mut bytes[from..to], &new, b' ');
            }
        }
    }
    bytes
}

/// Writes `new` in `place`: cut if it is longer, and filled if it is shorter.
/// Numbers are filled from the left, which does not change what they say.
fn put(place: &mut [u8], new: &[u8], filling: u8) {
    let length = new.len().min(place.len());
    let free = place.len() - length;
    if filling == b'0' {
        place[..free].fill(filling);
        place[free..].copy_from_slice(&new[..length]);
    } else {
        place[..length].copy_from_slice(&new[..length]);
        place[length..].fill(filling);
    }
}

/// Where the runs of bytes that are `inside` are, after `start` unless it is 0.
fn words(bytes: &[u8], inside: impl Fn(u8) -> bool, start: u8) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let from = at + usize::from(start != 0);
        if start != 0 && bytes[at] != start {
            at += 1;
            continue;
        }
        let length = bytes[from.min(bytes.len())..].iter().take_while(|&&byte| inside(byte)).count();
        if length > 0 {
            found.push((from, from + length));
        }
        at = from + length.max(usize::from(start == 0));
    }
    found
}
